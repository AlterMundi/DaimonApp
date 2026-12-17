//! Replies on the conversation's Telegram home, through the loopback Bot
//! API relay (it holds the token and lets through only this chat and
//! thread). One write per chat per `telegram_pacing_ms`; a 429 holds every
//! write until it lifts. No drafts and no reactions: the projection of a
//! running turn is not part of this entry yet.
//!
//! A long answer arrives here already split: the core writes it as ordered
//! parts within Telegram's 4,096-unit limit, each a delivery with its own
//! receipt (`daimon_core::segment`), so this loop posts one part per write
//! and never a text over the limit. A file of an answer (#1555) is a delivery
//! of its own after the text, with the same receipts; the core keeps its bytes.

use std::io::Write as _;
use std::time::{Duration, Instant};

use daimon_core::host::HostHandle;
use daimon_core::model::{Delivery, Surface, TurnFile};
use serde_json::{Value, json};

use crate::http::{self, Sent};
use crate::{Config, call};

const TEXT_WAIT: Duration = Duration::from_secs(10);
/// How long an upload may take, through the relay and to Telegram.
const FILE_WAIT: Duration = Duration::from_secs(150);
/// The largest picture Telegram takes as a photo; a larger one is a document.
const MAX_PHOTO: u64 = 10_000_000;

/// What one write tells about itself.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Telegram took it (its message id, when given).
    Published(Option<String>),
    /// Known not written: nothing was sent (no connection) or Telegram
    /// refused it for its rate limit. Owed again.
    NotSent,
    /// Anything else: the write may have reached Telegram (a relay 502 after
    /// Telegram accepted, a lost answer, a refusal the relay may have
    /// produced after sending). Uncertain: never sent again by itself; the
    /// human resolves it.
    Uncertain,
}

/// The outcome of one write, from what came back.
pub(crate) fn outcome(sent: Sent) -> Outcome {
    match sent {
        Sent::Answered { status: 200, body } => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            Outcome::Published(v["result"]["message_id"].as_i64().map(|m| m.to_string()))
        }
        Sent::Answered { status: 429, .. } | Sent::Refused => Outcome::NotSent,
        Sent::Answered { .. } | Sent::Unacknowledged => Outcome::Uncertain,
    }
}

/// The send loop: woken by every core change.
pub(crate) fn run(handle: &HostHandle, config: &Config) {
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    let pacing = Duration::from_millis(config.telegram_pacing_ms);
    let mut last: Option<Instant> = None;
    let mut blocked_until: Option<Instant> = None;
    let mut seen = wake.seen();
    loop {
        let pending =
            call(handle, |core, _| core.pending_deliveries(Surface::Telegram)).unwrap_or_default();
        let mut held = false;
        for d in pending {
            let now = Instant::now();
            if blocked_until.is_some_and(|u| now < u)
                || last.is_some_and(|l| now.duration_since(l) < pacing)
            {
                held = true;
                break;
            }
            // The POST is made only once `sending` is durable: a write that
            // reached Telegram is never repeated after a restart.
            let id = d.id.clone();
            match call(handle, move |core, now| core.delivery_sending(now, &id)) {
                Some(Ok(())) => {}
                Some(Err(e)) => {
                    eprintln!("daimon-entry: delivery {} not marked sending: {e}", d.id.0);
                    held = true;
                    continue;
                }
                None => return,
            }
            let sent = if let Some(file) = &d.file {
                send_file(handle, config, &d, file)
            } else {
                let mut body = address(&d);
                body["text"] = json!(d.text);
                post(
                    config,
                    "sendMessage",
                    "application/json",
                    body.to_string().as_bytes(),
                    TEXT_WAIT,
                )
            };
            last = Some(Instant::now());
            if let Sent::Answered { status: 429, body } = &sent {
                let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                let secs = v["parameters"]["retry_after"].as_u64().unwrap_or(1).max(1);
                blocked_until = Some(Instant::now() + Duration::from_secs(secs));
            }
            let id = d.id.clone();
            let result = outcome(sent);
            let unsent = result == Outcome::NotSent;
            let _ = call(handle, move |core, now| match result {
                Outcome::Published(message) => core.delivery_published(now, &id, message),
                Outcome::NotSent => core.delivery_unsent(now, &id),
                Outcome::Uncertain => core.delivery_unacknowledged(now, &id),
            });
            if unsent {
                // Owed again, first: no later part goes out before it.
                held = true;
                break;
            }
        }
        let timeout = if held {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(1)
        };
        seen = wake.wait(seen, timeout);
    }
}

fn post(config: &Config, method: &str, kind: &str, body: &[u8], wait: Duration) -> Sent {
    http::post(&format!("{}/{method}", config.telegram), kind, body, wait)
}

/// Where a delivery goes, as the Bot API names it.
fn address(d: &Delivery) -> Value {
    let to = &d.destination;
    let (chat, thread) = to.conversation.split_once(':').unwrap_or(("0", "0"));
    let mut body = json!({
        "chat_id": chat.parse::<i64>().unwrap_or(0),
        "message_thread_id": thread.parse::<i64>().unwrap_or(0),
    });
    if let Some(m) = to.message.as_ref().and_then(|m| m.parse::<i64>().ok()) {
        body["reply_parameters"] = json!({ "message_id": m, "allow_sending_without_reply": true });
    }
    body
}

/// A picture goes as a photo. Telegram refuses some (their shape, or what it
/// cannot decode) with a 400, which proves nothing was published: that one
/// goes as a document.
fn send_file(handle: &HostHandle, config: &Config, d: &Delivery, file: &TurnFile) -> Sent {
    let digest = file.digest.clone();
    let Some(Ok(Some(bytes))) = call(handle, move |core, _| core.file(&digest)) else {
        eprintln!("daimon-entry: the bytes of {} are not here", d.id.0);
        return Sent::Unacknowledged;
    };
    let upload = |method: &str, field: &str| {
        let (kind, body) = form(&address(d), field, file, &bytes);
        post(config, method, &kind, &body, FILE_WAIT)
    };
    let photo = matches!(file.media_type.as_str(), "image/png" | "image/jpeg");
    if photo && file.bytes <= MAX_PHOTO {
        let sent = upload("sendPhoto", "photo");
        if !matches!(sent, Sent::Answered { status: 400, .. }) {
            return sent;
        }
    }
    upload("sendDocument", "document")
}

/// The form of one upload and its content type. The boundary names the file's
/// own digest, which the file cannot contain.
fn form(address: &Value, field: &str, file: &TurnFile, bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = format!("daimon-{}", file.digest.trim_start_matches("sha256:"));
    let mut body = Vec::new();
    for (name, value) in address.as_object().into_iter().flatten() {
        let name = format!("Content-Disposition: form-data; name=\"{name}\"");
        let _ = write!(body, "--{boundary}\r\n{name}\r\n\r\n{value}\r\n");
    }
    let name = format!("name=\"{field}\"; filename=\"{}\"", file.name);
    let kind = format!("Content-Type: {}", file.media_type);
    let _ = write!(
        body,
        "--{boundary}\r\nContent-Disposition: form-data; {name}\r\n{kind}\r\n\r\n"
    );
    body.extend_from_slice(bytes);
    let _ = write!(body, "\r\n--{boundary}--\r\n");
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_unsent_write_is_owed_again() {
        let answered = |status: u16, body: &str| Sent::Answered {
            status,
            body: body.into(),
        };
        assert_eq!(
            outcome(answered(200, r#"{"ok":true,"result":{"message_id":5}}"#)),
            Outcome::Published(Some("5".into()))
        );
        assert_eq!(outcome(answered(429, "{}")), Outcome::NotSent);
        assert_eq!(outcome(Sent::Refused), Outcome::NotSent);
        // A relay 502 after Telegram accepted, a lost answer: never re-posted.
        assert_eq!(outcome(answered(502, "{}")), Outcome::Uncertain);
        assert_eq!(outcome(answered(400, "{}")), Outcome::Uncertain);
        assert_eq!(outcome(Sent::Unacknowledged), Outcome::Uncertain);
    }
}
