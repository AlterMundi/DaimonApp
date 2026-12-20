//! Replies on the conversation's Telegram home, through the loopback Bot
//! API relay (it holds the token and lets through only this chat and
//! thread). One write per chat per `telegram_pacing_ms`; a 429 holds every
//! write until it lifts. No drafts and no reactions: the projection of a
//! running turn is not part of this entry yet.
//!
//! The same loop creates the topics this conversation asked for (#1778),
//! after every reply owed: `createForumTopic` in this chat, then the new
//! topic recorded as the new engine's in the flag store before the
//! conversation hears of it, so the old engine never serves it. A creation
//! is marked before it is posted; one posted without an answer is never
//! posted again. One Telegram confirmed keeps its thread even if recording
//! its owner fails: only that record is retried.
//!
//! A long answer arrives here already split: the core writes it as ordered
//! parts within Telegram's 4,096-unit limit, each a delivery with its own
//! receipt (`daimon_core::segment`), so this loop posts one part per write
//! and never a text over the limit. A file of an answer (#1555) is a delivery
//! of its own after the text, with the same receipts; the core keeps its bytes.

use std::io::Write as _;
use std::time::{Duration, Instant};

use daimon_core::host::HostHandle;
use daimon_core::model::{Delivery, Surface, TopicCreation, TopicCreationState, TurnFile};
use daimon_engine_flag::{ConversationKey, Engine};
use serde_json::{Value, json};

use crate::http::{self, Sent};
use crate::{Config, Flag, call, now};

const TEXT_WAIT: Duration = Duration::from_secs(10);
/// How long an upload may take, through the relay and to Telegram.
const FILE_WAIT: Duration = Duration::from_secs(150);
/// The largest picture Telegram takes as a photo; a larger one is a document.
const MAX_PHOTO: u64 = 10_000_000;

/// The send loop: woken by every core change.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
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
        let replies_owed = !pending.is_empty();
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
            // Known not written: no connection, or a refusal for the rate limit.
            let unsent = matches!(sent, Sent::Refused | Sent::Answered { status: 429, .. });
            let _ = call(handle, move |core, now| match sent {
                Sent::Answered { status: 200, body } => {
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let message = v["result"]["message_id"].as_i64().map(|m| m.to_string());
                    core.delivery_published(now, &id, message)
                }
                _ if unsent => core.delivery_unsent(now, &id),
                // It may have reached Telegram (a relay 502 after Telegram
                // took it, a lost answer, another refusal): never sent again
                // by itself; the human resolves it.
                _ => core.delivery_unacknowledged(now, &id),
            });
            if unsent {
                // Owed again, first: no later part goes out before it.
                held = true;
                break;
            }
        }
        // A created topic whose owner is not recorded yet: only the record
        // is retried (nothing is written to Telegram).
        for t in call(handle, |core, _| {
            core.pending_topic_assignments(Surface::Telegram)
        })
        .unwrap_or_default()
        {
            assign_owner(handle, config, flag, &t);
        }
        // Topics, only once no reply is owed and within the same pace.
        if !replies_owed && !held {
            let topics = call(handle, |core, _| {
                core.pending_topic_creations(Surface::Telegram)
            })
            .unwrap_or_default();
            if let Some(t) = topics.into_iter().next() {
                let now_i = Instant::now();
                if blocked_until.is_some_and(|u| now_i < u)
                    || last.is_some_and(|l| now_i.duration_since(l) < pacing)
                {
                    held = true;
                } else {
                    held |= create_topic(handle, config, flag, &t, &mut blocked_until);
                    last = Some(Instant::now());
                }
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

/// Creates one topic this conversation asked for. True when it waits for
/// a later pass (a rate limit, no connection).
fn create_topic(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    t: &TopicCreation,
    blocked_until: &mut Option<Instant>,
) -> bool {
    let id = t.id.clone();
    match call(handle, move |core, now| core.topic_creating(now, &id)) {
        Some(Ok(())) => {}
        Some(Err(e)) => {
            eprintln!("daimon-entry: topic {} not marked creating: {e}", t.id.0);
            return false;
        }
        None => return false,
    }
    let chat = config
        .conversation
        .id
        .split_once(':')
        .map_or("0", |(c, _)| c);
    let body = json!({ "chat_id": chat.parse::<i64>().unwrap_or(0), "name": t.name });
    let sent = post(
        config,
        "createForumTopic",
        "application/json",
        body.to_string().as_bytes(),
        TEXT_WAIT,
    );
    let id = t.id.clone();
    match sent {
        Sent::Answered { status: 200, body } => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let Some(thread) = v["result"]["message_thread_id"].as_i64() else {
                let _ = call(handle, move |core, now| core.topic_unacknowledged(now, &id));
                return false;
            };
            // It exists, with this identity, whatever happens next: durable
            // before its owner is recorded, so a failed record is retried
            // alone and the topic is never created again.
            let thread = thread.to_string();
            let posted = thread.clone();
            match call(handle, move |core, now| core.topic_posted(now, &id, posted)) {
                Some(Ok(())) => {}
                Some(Err(e)) => {
                    eprintln!("daimon-entry: topic {} not marked posted: {e}", t.id.0);
                    return false;
                }
                None => return false,
            }
            let mut posted = t.clone();
            posted.state = TopicCreationState::Posted {
                thread,
                at: daimon_core::ids::Timestamp(now()),
                assign_error: None,
            };
            assign_owner(handle, config, flag, &posted);
            false
        }
        Sent::Answered { status: 429, body } => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let secs = v["parameters"]["retry_after"].as_u64().unwrap_or(1).max(1);
            *blocked_until = Some(Instant::now() + Duration::from_secs(secs));
            let _ = call(handle, move |core, now| core.topic_unsent(now, &id));
            true
        }
        Sent::Refused => {
            let _ = call(handle, move |core, now| core.topic_unsent(now, &id));
            true
        }
        // Refused by Telegram or the relay: nothing was created.
        Sent::Answered { status, body } if (400..500).contains(&status) => {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let reason = v["description"]
                .as_str()
                .map_or_else(|| format!("status {status}"), str::to_string);
            let _ = call(handle, move |core, now| core.topic_failed(now, &id, reason));
            false
        }
        // It may exist: never posted again.
        _ => {
            let _ = call(handle, move |core, now| core.topic_unacknowledged(now, &id));
            false
        }
    }
}

/// Records a created topic as the new engine's before anyone hears of it.
/// A failure keeps it created and is retried on a later pass; a repeated
/// failure for the same reason is not recorded again.
fn assign_owner(handle: &HostHandle, config: &Config, flag: &Flag, t: &TopicCreation) {
    let TopicCreationState::Posted {
        thread,
        assign_error,
        ..
    } = &t.state
    else {
        return;
    };
    let chat = config
        .conversation
        .id
        .split_once(':')
        .map_or("0", |(c, _)| c);
    let key = ConversationKey::new(format!("{chat}:{thread}"));
    let error = match flag.with(|s| s.assign(&key, Engine::New, now())) {
        Some(Ok(_)) => {
            let (id, thread) = (t.id.clone(), thread.clone());
            let _ = call(handle, move |core, now| {
                core.topic_created(now, &id, thread)
            });
            return;
        }
        Some(Err(e)) => format!("{e}; the old engine may serve it meanwhile"),
        None => "the flag store could not be read".to_string(),
    };
    if assign_error.as_ref() == Some(&error) {
        return;
    }
    eprintln!(
        "daimon-entry: topic {} created, owner not recorded: {error}",
        t.id.0
    );
    let id = t.id.clone();
    let _ = call(handle, move |core, now| {
        core.topic_assign_failed(now, &id, error)
    });
}

fn post(config: &Config, method: &str, kind: &str, body: &[u8], wait: Duration) -> Sent {
    let url = format!("{}/{method}", config.telegram);
    http::post(&url, &[("Content-Type", kind)], body, wait)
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
