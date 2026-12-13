//! The conversation's ingress, from the flag journal only.
//!
//! The old engine journals every item of a conversation the flag names
//! `new`: Telegram updates (also a stop typed in a message, as a control),
//! web submissions, routed instructions and session requests, returns and
//! controls. This loop claims them, applies each once (its effect keyed by
//! the transport's identity or the journal item) and acknowledges it. After
//! a transient failure the conversation's later items wait: two human
//! decisions are never inverted by a retry.

use std::collections::BTreeSet;
use std::time::Duration;

use daimon_core::CoreError;
use daimon_core::engine::Incoming;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConsultationId, ConversationId, HumanId};
use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};
use daimon_engine_flag::{Engine, EntryPoint, IngressKind, JournalEntry};
use serde_json::Value;

use crate::{Config, Flag, call, human, ledger, now};

/// What one journal item asks of the core.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    /// An original (human or attributed), received under its dedup key.
    Original(Box<Incoming>),
    /// A conversation control (`stop`, `resume`), applied once.
    Control(String),
    /// A consultation's return carried from the old engine.
    ConsultationReturn(String, String),
    /// Nothing to do (logged with its reason).
    Refused(String),
}

/// The loop: unapplied items first (a crash after the reservation), then
/// new ones; the ledger's work after each pass.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
    loop {
        let mut items = flag
            .with(|s| s.unapplied(Engine::New))
            .and_then(Result::ok)
            .unwrap_or_default();
        let fresh = flag
            .with(|s| s.claim(Engine::New, now(), 50))
            .and_then(Result::ok)
            .unwrap_or_default();
        let known: BTreeSet<u64> = items.iter().map(|u| u.seq).collect();
        items.extend(fresh.into_iter().filter(|f| !known.contains(&f.seq)));
        let mut waiting: BTreeSet<String> = BTreeSet::new();
        for e in &items {
            if waiting.contains(e.conversation.as_str()) {
                continue;
            }
            if apply(handle, config, e) {
                let _ = flag.with(|s| s.ack(Engine::New, e.seq));
            } else {
                waiting.insert(e.conversation.as_str().to_string());
            }
        }
        ledger::pass(handle, config, flag);
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Applies one item; true when it is settled (done, or refused for good).
fn apply(handle: &HostHandle, config: &Config, e: &JournalEntry) -> bool {
    let key = format!("journal:{}", e.seq);
    let conv = ConversationId::new(&config.conversation.id);
    let result = match item(config, e) {
        Item::Original(incoming) => call(handle, move |core, now| {
            core.receive(now, *incoming).map(|_| ())
        }),
        Item::Control(op) => {
            let author = human(config);
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    control(core, now, &conv, &op, &author)
                })
                .map(|_| ())
            })
        }
        Item::ConsultationReturn(cid, text) => call(handle, move |core, now| {
            core.receive_consultation_return(now, &ConsultationId::new(cid), text)
                .map(|_| ())
        }),
        Item::Refused(why) => {
            eprintln!("daimon-entry: journal item {} refused: {why}", e.seq);
            return true;
        }
    };
    match result.unwrap_or_else(|| Err(CoreError::Rejected("host gone".into()))) {
        Ok(()) => true,
        Err(err @ (CoreError::Store(_) | CoreError::Io(_))) => {
            eprintln!(
                "daimon-entry: journal item {} not applied yet: {err}",
                e.seq
            );
            false
        }
        Err(err) => {
            eprintln!("daimon-entry: journal item {} refused: {err}", e.seq);
            true
        }
    }
}

/// One control of the conversation. A stop withdraws the conversation's
/// requests in the ledger first (a failed write refuses the stop, which
/// stays in the journal and is applied once the ledger recovers).
pub(crate) fn control(
    core: &mut daimon_core::Core,
    now: daimon_core::ids::Timestamp,
    conv: &ConversationId,
    op: &str,
    author: &Author,
) -> Result<(), CoreError> {
    match op {
        "stop" => {
            ledger::withdraw_requested_by(conv.as_str()).and_then(|()| core.stop(now, conv, author))
        }
        "resume" => core.resume(now, conv),
        other => Err(CoreError::Rejected(format!("unknown control {other}"))),
    }
}

/// What a journal item asks, read from its entry point, kind and payload.
pub(crate) fn item(config: &Config, e: &JournalEntry) -> Item {
    if e.conversation.as_str() != config.conversation.id {
        return Item::Refused(format!("not this entry's conversation: {}", e.conversation));
    }
    let p = &e.payload;
    match (e.entry, e.kind) {
        (EntryPoint::Telegram, kind) => telegram(config, p, kind == IngressKind::Control),
        (_, IngressKind::Control) => match p["op"].as_str() {
            Some(op @ ("stop" | "resume")) => Item::Control(op.into()),
            other => Item::Refused(format!("control {other:?} has no equivalent here")),
        },
        (_, IngressKind::Human) => {
            let text = p["text"].as_str().unwrap_or_default();
            let client = p["client_id"].as_str().unwrap_or_default();
            if text.trim().is_empty() || client.is_empty() {
                return Item::Refused("a web submission with no text or id".into());
            }
            Item::Original(Box::new(original(
                config,
                human(config),
                Surface::Web,
                text,
                None,
                format!("web:{client}"),
            )))
        }
        (_, IngressKind::Return) => returned(config, p),
    }
}

/// A return or routed instruction for the conversation.
fn returned(config: &Config, p: &Value) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    if let Some(cid) = p["consultation"].as_str() {
        return Item::ConsultationReturn(cid.into(), text.into());
    }
    if text.trim().is_empty() {
        return Item::Refused("a return with no text".into());
    }
    let Some(instruction) = p["instruction"].as_str() else {
        // An attention return (alert, inbox, mailbox) or another module's.
        let dedup = p["dedup"]
            .as_str()
            .map_or_else(|| "return".to_string(), str::to_string);
        let author = Author::Module {
            name: "return".into(),
        };
        return Item::Original(Box::new(original(
            config,
            author,
            Surface::Internal,
            text,
            None,
            dedup,
        )));
    };
    let dedup = format!("instruction:{instruction}");
    match (p["obligation"].as_str(), p["from"].as_str()) {
        // A session request of another conversation: attributed to it, never
        // to the human; its answer returns as a ledger event (ledger.rs).
        (Some(obligation), Some(from)) => {
            let name = match p["from_name"].as_str() {
                Some(title) => format!("session_request {obligation} from {title} ({from})"),
                None => format!("session_request {obligation} from {from}"),
            };
            Item::Original(Box::new(original(
                config,
                Author::Module { name },
                Surface::Internal,
                text,
                None,
                dedup,
            )))
        }
        // The human's message routed by the old engine's general (DaimonApp):
        // a literal human original. Its answer is published on the home.
        _ => Item::Original(Box::new(original(
            config,
            human(config),
            Surface::Web,
            text,
            None,
            dedup,
        ))),
    }
}

/// A Telegram update journaled by the old engine for this conversation.
fn telegram(config: &Config, u: &Value, control: bool) -> Item {
    let m = if u["message"].is_object() {
        &u["message"]
    } else {
        &u["edited_message"]
    };
    let home = config.conversation.telegram();
    let at = (m["chat"]["id"].as_i64(), m["message_thread_id"].as_i64());
    if home.is_none_or(|(c, t)| at != (Some(c), Some(t))) {
        return Item::Refused("a Telegram update of another chat or thread".into());
    }
    let Some(update) = u["update_id"].as_i64() else {
        return Item::Refused("a Telegram update without an id".into());
    };
    let text = m["text"]
        .as_str()
        .or_else(|| m["caption"].as_str())
        .unwrap_or_default();
    if let Some(command) = text.strip_prefix('/') {
        let name = command.split([' ', '@']).next().unwrap_or_default();
        if matches!(name, "stop" | "resume") {
            return Item::Control(name.into());
        }
    }
    // The old engine journals a stop typed inside a message as a control.
    if control {
        return Item::Control("stop".into());
    }
    let author = m["from"]["id"].as_i64().map_or_else(
        || human(config),
        |id| Author::Human {
            id: HumanId::new(id.to_string()),
        },
    );
    let media = [
        "voice",
        "audio",
        "photo",
        "video",
        "document",
        "sticker",
        "video_note",
    ]
    .into_iter()
    .find(|k| match &m[*k] {
        Value::Null => false,
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    });
    // Media are not read by this entry yet (#1554): the human gets an answer
    // saying so instead of silence, and the caption is kept.
    let text = match media {
        Some(kind) => format!(
            "[Telegram {kind}: this entry does not read media yet (#1554); only the caption reached the conversation.]\n{text}"
        ),
        None => text.to_string(),
    };
    if text.trim().is_empty() {
        return Item::Refused("a Telegram update with no content".into());
    }
    let kind = match m["reply_to_message"]["text"].as_str() {
        Some(quoted) if media.is_none() => InputKind::QuotedReply {
            quoted: quoted.into(),
        },
        _ => InputKind::Text,
    };
    let mut incoming = original(
        config,
        author,
        Surface::Telegram,
        &text,
        m["message_id"].as_i64(),
        format!("tg:{update}"),
    );
    incoming.kind = kind;
    Item::Original(Box::new(incoming))
}

/// An original of the conversation; its answer goes to the Telegram home
/// (replying to `message` when given), except an attributed request, whose
/// answer stays internal and returns through the ledger.
fn original(
    config: &Config,
    author: Author,
    surface: Surface,
    text: &str,
    message: Option<i64>,
    dedup: String,
) -> Incoming {
    let id = &config.conversation.id;
    let internal = matches!(author, Author::Module { .. });
    Incoming {
        conversation: ConversationId::new(id),
        author,
        surface,
        kind: InputKind::Text,
        text: text.to_string(),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: if internal {
                Surface::Internal
            } else {
                Surface::Telegram
            },
            conversation: id.clone(),
            message: message.map(|m| m.to_string()),
        },
        audience: Audience::Everyone,
        dedup: Some(dedup),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daimon_engine_flag::ConversationKey;
    use serde_json::json;

    fn config() -> Config {
        serde_json::from_value(json!({
            "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
            "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e"
        }))
        .unwrap_or_else(|e| panic!("{e}"))
    }

    fn entry(entry: EntryPoint, kind: IngressKind, payload: Value) -> JournalEntry {
        JournalEntry {
            seq: 1,
            conversation: ConversationKey::new("100:8"),
            entry,
            kind,
            dedup: "d".into(),
            payload,
            at: 0,
        }
    }

    fn update(text: &str) -> Value {
        json!({"update_id": 7, "message": {"message_id": 41, "chat": {"id": 100}, "message_thread_id": 8,
               "from": {"id": 100}, "text": text}})
    }

    #[test]
    fn a_telegram_message_is_a_human_original_answered_in_place() {
        let Item::Original(o) = item(
            &config(),
            &entry(EntryPoint::Telegram, IngressKind::Human, update("hola")),
        ) else {
            panic!("not an original")
        };
        assert_eq!(o.text, "hola");
        assert_eq!(o.dedup.as_deref(), Some("tg:7"));
        assert!(o.author.is_human());
        assert_eq!(o.return_address.surface, Surface::Telegram);
        assert_eq!(o.return_address.message.as_deref(), Some("41"));
    }

    #[test]
    fn stops_from_a_command_or_a_typed_stop_order_are_controls() {
        let c = config();
        assert_eq!(
            item(
                &c,
                &entry(
                    EntryPoint::Telegram,
                    IngressKind::Control,
                    update("pará todo")
                )
            ),
            Item::Control("stop".into())
        );
        assert_eq!(
            item(
                &c,
                &entry(EntryPoint::Telegram, IngressKind::Human, update("/stop"))
            ),
            Item::Control("stop".into())
        );
        assert_eq!(
            item(
                &c,
                &entry(
                    EntryPoint::Telegram,
                    IngressKind::Human,
                    update("/resume@bot")
                )
            ),
            Item::Control("resume".into())
        );
        assert_eq!(
            item(
                &c,
                &entry(EntryPoint::Web, IngressKind::Control, json!({"op": "stop"}))
            ),
            Item::Control("stop".into())
        );
    }

    #[test]
    fn another_thread_is_refused() {
        let mut u = update("x");
        u["message"]["message_thread_id"] = json!(9);
        assert!(matches!(
            item(
                &config(),
                &entry(EntryPoint::Telegram, IngressKind::Human, u)
            ),
            Item::Refused(_)
        ));
    }

    #[test]
    fn a_session_request_is_attributed_to_the_asking_conversation() {
        let p = json!({"instruction": "i1", "dedup": "instruction:i1", "text": "q", "from": "100:7", "from_name": "Integradora", "obligation": "r1"});
        let Item::Original(o) = item(
            &config(),
            &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
        ) else {
            panic!("not an original")
        };
        assert_eq!(
            o.author,
            Author::Module {
                name: "session_request r1 from Integradora (100:7)".into()
            }
        );
        assert_eq!(o.dedup.as_deref(), Some("instruction:i1"));
        assert_eq!(o.return_address.surface, Surface::Internal);
    }

    #[test]
    fn a_routed_human_message_stays_the_humans_literal_original() {
        let p = json!({"instruction": "i2", "dedup": "instruction:i2", "text": "texto literal"});
        let Item::Original(o) = item(
            &config(),
            &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
        ) else {
            panic!("not an original")
        };
        assert!(o.author.is_human());
        assert_eq!(o.text, "texto literal");
        assert_eq!(o.return_address.surface, Surface::Telegram);
    }

    #[test]
    fn empty_media_fields_are_not_media() {
        let mut u = update("plain");
        u["message"]["photo"] = json!([]);
        let Item::Original(o) = item(
            &config(),
            &entry(EntryPoint::Telegram, IngressKind::Human, u),
        ) else {
            panic!("not an original")
        };
        assert_eq!(o.text, "plain");
    }

    #[test]
    fn a_voice_note_is_answered_not_dropped() {
        let mut u = update("");
        u["message"]["voice"] = json!({"file_id": "f"});
        let Item::Original(o) = item(
            &config(),
            &entry(EntryPoint::Telegram, IngressKind::Human, u),
        ) else {
            panic!("not an original")
        };
        assert!(o.text.contains("#1554"));
    }
}
