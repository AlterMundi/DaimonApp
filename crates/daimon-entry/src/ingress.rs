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
use daimon_engine_flag::{ConversationKey, Engine, EntryPoint, IngressKind, JournalEntry};
use serde_json::Value;

use crate::door::SessionRequest;
use crate::media::{self, Brought, Media};
use crate::{Config, Flag, call, human, ledger, now};

/// What one journal item asks of the core.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    /// An original (human or attributed), received under its dedup key.
    Original(Box<Incoming>),
    /// A message that brings a file: received once the file is read.
    Media(Box<Incoming>, Brought),
    /// The same, read: what is left of the message, and what its human is told.
    Read(Box<Option<Incoming>>, Option<String>),
    /// A request of an old-engine conversation (`receive_request`).
    Request(Box<SessionRequest>),
    /// A conversation control (`stop`, `resume`), applied once.
    Control(String),
    /// An operation this entry does not offer: answered with this notice at
    /// the conversation's home, once; nothing else changes (never a stop).
    Unavailable(String),
    /// A session request of an old-engine conversation while cross-engine
    /// coordination is off: refused with a visible answer to the requester
    /// (one ledger event), never run here.
    RefusedRequest {
        /// The obligation.
        obligation: String,
    },
    /// A consultation's return carried from the old engine: its id, the
    /// return text and the consulted side's answer as authored, when the
    /// old engine supplied it.
    ConsultationReturn(String, String, Option<String>),
    /// Nothing to do (logged with its reason).
    Refused(String),
}

/// The answer to a command this entry does not offer.
fn unavailable(command: &str) -> Item {
    Item::Unavailable(format!(
        "{command} is not available in this conversation yet (it runs on the new engine). Nothing was changed; the conversation keeps serving."
    ))
}

/// The loop: unapplied items first (a crash after the reservation), then
/// new ones; the ledger's work after each pass.
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag) {
    let mut media = Media::new(handle, config);
    let mut read = None;
    loop {
        // Only this conversation's items: another conversation owned by the
        // new engine belongs to its own entry.
        let key = ConversationKey::new(&config.conversation.id);
        let Some(items) = gather(
            || flag.with(|s| s.unapplied_conversation(Engine::New, &key)),
            || flag.with(|s| s.claim_conversation(Engine::New, &key, now(), 50)),
        ) else {
            // The reserved items could not be read: nothing is claimed or
            // applied (and no ledger work runs) until they can, so a Stop
            // among them is never overtaken by a later item (review r4).
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        media.sweep(&items);
        let mut waiting: BTreeSet<String> = BTreeSet::new();
        let mut asked: Vec<Item> = items.iter().map(|e| item(config, e)).collect();
        for (n, e) in items.iter().enumerate() {
            if waiting.contains(e.conversation.as_str()) {
                continue;
            }
            let mut what = std::mem::replace(&mut asked[n], Item::Refused(String::new()));
            if let Item::Media(message, brought) = what {
                let conv = ConversationId::new(&config.conversation.id);
                let key = item_key(e);
                let now = call(handle, move |core, _| {
                    core.applied(&key).map(|done| (done, core.stopped(&conv)))
                });
                // A Stop never waits for the file of an earlier message, and
                // nothing is read while the conversation is stopped.
                let stop = asked[n..].contains(&Item::Control("stop".into()));
                let got = match now {
                    Some(Ok((true, _))) => {
                        settle(flag, &media, e.seq);
                        continue;
                    }
                    Some(Ok((_, stopped))) if stop || (stopped && media.reads(e.seq)) => {
                        Some(media.stopped(e.seq))
                    }
                    Some(Ok((_, true))) => {
                        // A Resume after it does not wait for it either.
                        let resume = Item::Control("resume".into());
                        if let Some(i) = asked.iter().skip(n).position(|i| *i == resume) {
                            apply(handle, config, flag, &items[n + i], resume);
                        }
                        None
                    }
                    Some(Ok((_, false))) => media.take(e.seq, &brought),
                    _ => None,
                };
                let Some(got) = got else {
                    waiting.insert(e.conversation.as_str().to_string());
                    continue;
                };
                let (message, told) = media::finish(*message, &brought, got);
                what = Item::Read(Box::new(message), told);
            }
            if apply(handle, config, flag, e, what) {
                settle(flag, &media, e.seq);
            } else {
                waiting.insert(e.conversation.as_str().to_string());
            }
        }
        ledger::pass(handle, config, flag, &mut read);
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Marks an applied item as done in the journal. Until it is, the receipt of its
/// file stays.
fn settle(flag: &Flag, media: &Media, seq: u64) {
    if let Some(Ok(())) = flag.with(|s| s.ack(Engine::New, seq)) {
        media.settled(seq);
    }
}

/// The key under which an item is applied once.
fn item_key(e: &JournalEntry) -> String {
    format!("journal:{}", e.seq)
}

/// One pass's items in journal order: those reserved by an earlier pass and
/// not confirmed (a crash after the reservation), then fresh claims. `None`
/// when the reserved items cannot be read: the pass is aborted before any
/// fresh claim, because an unreadable reserved item may be a Stop that a
/// later item must not overtake (review r4, item 1). A failed fresh claim
/// reserves nothing (one transaction): the reserved items go on alone.
pub(crate) fn gather<E: std::fmt::Display>(
    recover: impl FnOnce() -> Option<Result<Vec<JournalEntry>, E>>,
    claim: impl FnOnce() -> Option<Result<Vec<JournalEntry>, E>>,
) -> Option<Vec<JournalEntry>> {
    let mut items = match recover() {
        Some(Ok(items)) => items,
        Some(Err(e)) => {
            eprintln!("daimon-entry: reserved items not readable, pass aborted: {e}");
            return None;
        }
        None => {
            eprintln!("daimon-entry: engine flag store unavailable, pass aborted");
            return None;
        }
    };
    let fresh = match claim() {
        Some(Ok(fresh)) => fresh,
        Some(Err(e)) => {
            eprintln!("daimon-entry: no fresh claim this pass: {e}");
            Vec::new()
        }
        None => Vec::new(),
    };
    let known: BTreeSet<u64> = items.iter().map(|u| u.seq).collect();
    items.extend(fresh.into_iter().filter(|f| !known.contains(&f.seq)));
    items.sort_by_key(|e| e.seq);
    Some(items)
}

/// Whether a core call's outcome settles its item: applied, or refused for
/// good by the core. A store or I/O failure, or no answer from the host (the
/// host loop gone or not answering), leaves the item pending: it is applied
/// again, never turned into a permanent refusal (review r4, item 1).
pub(crate) fn settled(seq: u64, result: Option<Result<(), CoreError>>) -> bool {
    match result {
        Some(Ok(())) => true,
        None => {
            eprintln!("daimon-entry: journal item {seq} not applied yet: no answer from the host");
            false
        }
        Some(Err(err @ (CoreError::Store(_) | CoreError::Io(_)))) => {
            eprintln!("daimon-entry: journal item {seq} not applied yet: {err}");
            false
        }
        Some(Err(err)) => {
            eprintln!("daimon-entry: journal item {seq} refused: {err}");
            true
        }
    }
}

/// Applies one item; true when it is settled (done, or refused for good).
fn apply(handle: &HostHandle, config: &Config, flag: &Flag, e: &JournalEntry, what: Item) -> bool {
    let key = item_key(e);
    let conv = ConversationId::new(&config.conversation.id);
    let result = match what {
        Item::Unavailable(text) => {
            let address = home(config, e);
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| core.notify(now, address, text))
                    .map(|_| ())
            })
        }
        Item::Read(message, told) => {
            let address = home(config, e);
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    if let Some(told) = told {
                        core.notify(now, address, told)?;
                    }
                    message.map_or(Ok(()), |m| core.receive(now, m).map(|_| ()))
                })
                .map(|_| ())
            })
        }
        Item::Media(..) => return false,
        Item::RefusedRequest { obligation } => {
            return ledger::refuse_request(flag, &obligation, &e.payload);
        }
        Item::Request(request) => receive_request(handle, config, &request).map(|r| r.map(|_| ())),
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
        Item::ConsultationReturn(cid, text, answer) => call(handle, move |core, now| {
            core.receive_consultation_return(now, &ConsultationId::new(cid), text, answer)
                .map(|_| ())
        }),
        Item::Refused(why) => {
            eprintln!("daimon-entry: journal item {} refused: {why}", e.seq);
            return true;
        }
    };
    settled(e.seq, result)
}

/// A request of an old-engine conversation, from the door or the journal:
/// one original of that session, whatever is sent again, and in the same
/// commit the post that shows it in this conversation's topic, unless the
/// sender kept it private. Its answer stays internal and returns through the
/// ledger.
pub(crate) fn receive_request(
    handle: &HostHandle,
    config: &Config,
    request: &SessionRequest,
) -> Option<Result<String, CoreError>> {
    let incoming = original(
        config,
        author(request),
        Surface::Internal,
        &request.text,
        None,
        format!("instruction:{}", request.instruction),
    );
    let home = ReturnAddress {
        surface: Surface::Telegram,
        conversation: config.conversation.id.clone(),
        message: None,
    };
    let post = request.visible.then(|| visible(request));
    let key = format!("request:{}", request.instruction);
    call(handle, move |core, now| {
        core.apply_once(now, &key, |core, now| {
            let fresh = !core.receive(now, incoming.clone())?.duplicate;
            if let Some(post) = post.filter(|_| fresh) {
                core.notify(now, home, post)?;
            }
            Ok(())
        })?;
        core.receive(now, incoming).map(|r| r.original.0)
    })
}

/// The session that asks, never the human.
fn author(request: &SessionRequest) -> Author {
    Author::Session {
        id: request.from.clone(),
        name: request.from_name.as_ref().map(|n| {
            let plain: String = n.chars().filter(|c| !c.is_control()).collect();
            plain.chars().take(80).collect()
        }),
        request: request.obligation.clone(),
        parent: request.parent.clone(),
    }
}

/// How the human sees the request in this conversation's topic: who asks,
/// and as much of the text as one message takes.
fn visible(request: &SessionRequest) -> String {
    const SHOWN: usize = 3_000;
    let from = request.from_name.as_deref().unwrap_or(&request.from);
    let mut text: String = request.text.chars().take(SHOWN).collect();
    if text.len() < request.text.len() {
        text.push_str(" [...]");
    }
    format!("← Request from #{from}\n\n{text}")
}

/// The conversation's Telegram home, replying to the item's message when it
/// is a Telegram update.
fn home(config: &Config, e: &JournalEntry) -> ReturnAddress {
    let m = if e.payload["message"].is_object() {
        &e.payload["message"]
    } else {
        &e.payload["edited_message"]
    };
    ReturnAddress {
        surface: Surface::Telegram,
        conversation: config.conversation.id.clone(),
        message: m["message_id"].as_i64().map(|m| m.to_string()),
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
        "resume" => core.resume_or_tell(now, conv),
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
            other => unavailable(&format!("The control {}", other.unwrap_or("(none)"))),
        },
        // The old engine journals web submissions only for its entry
        // conversation (the general), never for a topic: one that reached
        // this topic has no answer path to the app here (refused, logged).
        (_, IngressKind::Human) => {
            Item::Refused("a web submission: this entry has no path back to the app".into())
        }
        (_, IngressKind::Return) => returned(config, p),
    }
}

/// A return or routed instruction for the conversation.
fn returned(config: &Config, p: &Value) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    if let Some(cid) = p["consultation"].as_str() {
        if !config.cross_engine {
            return Item::Refused("a consultation return while coordination is off".into());
        }
        return Item::ConsultationReturn(cid.into(), text.into(), authored(p));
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
        (Some(obligation), Some(_)) if !config.cross_engine => Item::RefusedRequest {
            obligation: obligation.into(),
        },
        // A session request of another conversation: attributed to it, never
        // to the human; its answer returns as a ledger event (ledger.rs).
        (Some(_), Some(_)) => match serde_json::from_value(p.clone()) {
            Ok(request) => Item::Request(Box::new(request)),
            Err(e) => Item::Refused(format!("a session request this entry cannot read: {e}")),
        },
        // The human's message routed to this topic from another surface
        // (DaimonApp or another topic): this entry has no path to publish its
        // answer at that origin, and answering elsewhere would be the wrong
        // destination. The old engine cancels such routes before they reach
        // here (`routing::dispatch`); one that does is refused and logged.
        _ => Item::Refused(format!(
            "a routed instruction {dedup}: no answer path to its origin"
        )),
    }
}

/// The consulted side's answer as authored (#1575), when the payload carries
/// one; `None` otherwise (never derived from the return text).
pub(crate) fn authored(p: &Value) -> Option<String> {
    p["answer"].as_str().map(str::to_string)
}

/// What the old engine recognized in a Telegram update.
#[derive(Debug, PartialEq, Eq)]
enum Recognized {
    /// A command for this bot: its lowercased name (`/stop`) and arguments.
    Command(String, String),
    /// A stop order typed inside a message.
    StopPhrase,
    /// Neither.
    Nothing,
}

/// The operation in `x_control`, the old engine's own recognition of a
/// command or a typed stop. State changes only on it: an update without it is
/// an ordinary message, whatever its text or caption says (switch-on requires
/// a Gateway that records it; review r3).
fn recognized(u: &Value) -> Recognized {
    let c = &u["x_control"];
    if let Some(name) = c["command"].as_str() {
        let args = c["args"].as_str().unwrap_or_default().trim().to_string();
        return Recognized::Command(name.to_lowercase(), args);
    }
    if c["stop_phrase"].as_bool() == Some(true) {
        return Recognized::StopPhrase;
    }
    Recognized::Nothing
}

/// Whether an update is a person's picture or sound of an album.
fn album(u: &Value) -> bool {
    let m = &u["message"];
    m["media_group_id"].is_string() && m["from"]["is_bot"] != true && media::brought(m).is_some()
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
    // The operation the old engine recognized travels with the update
    // (`x_control`): applied as it is, never re-parsed into another one.
    match recognized(u) {
        Recognized::Command(name, args) => {
            return match (name.as_str(), args.is_empty()) {
                ("/stop" | "/interrupt", true) => Item::Control("stop".into()),
                ("/resume", true) => Item::Control("resume".into()),
                _ if args.is_empty() => unavailable(&format!("The command {name}")),
                _ => unavailable(&format!("The command {name} {args}")),
            };
        }
        Recognized::StopPhrase => return Item::Control("stop".into()),
        // A control the old engine did not name: no state change. It journals
        // the members of an album as controls too (#1554).
        Recognized::Nothing if control && !album(u) => return unavailable("This control"),
        Recognized::Nothing => {}
    }
    let author = m["from"]["id"].as_i64().map_or_else(
        || human(config),
        |id| Author::Human {
            id: HumanId::new(id.to_string()),
        },
    );
    let brought = media::brought(m);
    if brought.is_none() && text.trim().is_empty() {
        return Item::Refused("a Telegram update with no content".into());
    }
    let kind = match m["reply_to_message"]["text"].as_str() {
        Some(quoted) if brought.is_none() => InputKind::QuotedReply {
            quoted: quoted.into(),
        },
        _ => InputKind::Text,
    };
    let mut incoming = original(
        config,
        author,
        Surface::Telegram,
        text,
        m["message_id"].as_i64(),
        format!("tg:{update}"),
    );
    incoming.kind = kind;
    // The surface's envelope (crosscheck 7f, #1580), as the test entry keeps it.
    incoming.envelope = Some(daimon_core::model::SurfaceEnvelope::telegram(u));
    match brought {
        // As the old engine: only what the paired human sends is fetched.
        Some(brought)
            if m["from"]["id"].as_i64().map(|id| id.to_string()) != Some(config.human.clone()) =>
        {
            let why = "only what this conversation's human sends is".into();
            let (message, told) = media::finish(incoming, &brought, media::Got::Nothing(why));
            Item::Read(Box::new(message), told)
        }
        Some(brought) => Item::Media(Box::new(incoming), brought),
        None => Item::Original(Box::new(incoming)),
    }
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
    let internal = matches!(author, Author::Module { .. } | Author::Session { .. });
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
        envelope: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    /// An update as the old engine journals it: with `x_control` for a
    /// command, the way its `normalize_command` reads one.
    fn update(text: &str) -> Value {
        let mut u = raw_update(text);
        if let Some(rest) = text.trim().strip_prefix('/') {
            let (name, args) = rest.split_once(' ').unwrap_or((rest, ""));
            let name = name.split('@').next().unwrap_or_default().to_lowercase();
            u["x_control"] = json!({"command": format!("/{name}"), "args": args.trim()});
        }
        u
    }

    /// An update journaled without the old engine's recognition.
    fn raw_update(text: &str) -> Value {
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
                    recognized_update("pará todo", json!({"stop_phrase": true}))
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
    fn a_session_request_is_refused_while_coordination_is_off() {
        let p = json!({"instruction": "i1", "dedup": "instruction:i1", "text": "q", "from": "100:7", "obligation": "r1"});
        assert_eq!(
            item(
                &config(),
                &entry(EntryPoint::SessionRequest, IngressKind::Return, p)
            ),
            Item::RefusedRequest {
                obligation: "r1".into()
            }
        );
    }

    fn recognized_update(text: &str, control: Value) -> Value {
        let mut u = update(text);
        u["x_control"] = control;
        u
    }

    #[test]
    fn the_old_engines_recognition_is_applied_as_it_is() {
        let c = config();
        let cases = [
            (
                "/stop",
                json!({"command": "/stop", "args": ""}),
                Some("stop"),
            ),
            (
                "/STOP",
                json!({"command": "/stop", "args": ""}),
                Some("stop"),
            ),
            (
                " /stop ",
                json!({"command": "/stop", "args": ""}),
                Some("stop"),
            ),
            (
                "/stop status",
                json!({"command": "/stop", "args": "status"}),
                None,
            ),
            (
                "/stop release",
                json!({"command": "/stop", "args": "release"}),
                None,
            ),
            (" /status", json!({"command": "/status", "args": ""}), None),
            (
                "/resume",
                json!({"command": "/resume", "args": ""}),
                Some("resume"),
            ),
            ("pará todo", json!({"stop_phrase": true}), Some("stop")),
        ];
        for (text, control, want) in cases {
            let got = item(
                &c,
                &entry(
                    EntryPoint::Telegram,
                    IngressKind::Control,
                    recognized_update(text, control),
                ),
            );
            match want {
                Some(op) => assert_eq!(got, Item::Control(op.into()), "{text}"),
                None => assert!(matches!(&got, Item::Unavailable(_)), "{text}: {got:?}"),
            }
        }
        // Without the old engine's recognition, a command-looking text or
        // caption is an ordinary message: no state change.
        for text in ["/resume", "/stop", "/STOP", "/status"] {
            assert!(
                matches!(
                    item(
                        &c,
                        &entry(EntryPoint::Telegram, IngressKind::Human, raw_update(text))
                    ),
                    Item::Original(_)
                ),
                "{text}"
            );
        }
        let mut photo = raw_update("");
        photo["message"]["caption"] = json!("/resume");
        photo["message"]["photo"] = json!([{"file_id": "p"}]);
        assert!(matches!(
            item(&c, &entry(EntryPoint::Telegram, IngressKind::Human, photo)),
            Item::Media(..)
        ));
        // A control the old engine did not name changes nothing.
        assert!(matches!(
            item(
                &c,
                &entry(EntryPoint::Telegram, IngressKind::Control, update("hola"))
            ),
            Item::Unavailable(_)
        ));
    }

    #[test]
    fn unknown_commands_are_answered_and_never_stop() {
        let c = config();
        for text in ["/status", "/pause@bot", "/goal ship it"] {
            for kind in [IngressKind::Human, IngressKind::Control] {
                let got = item(&c, &entry(EntryPoint::Telegram, kind, update(text)));
                assert!(
                    matches!(&got, Item::Unavailable(t) if t.contains("not available")),
                    "{text}: {got:?}"
                );
            }
        }
        assert!(matches!(
            item(
                &c,
                &entry(
                    EntryPoint::Web,
                    IngressKind::Control,
                    json!({"op": "pause_goal"})
                )
            ),
            Item::Unavailable(_)
        ));
    }

    #[test]
    fn a_session_request_is_attributed_to_the_asking_conversation() {
        let p = json!({"instruction": "i1", "dedup": "instruction:i1", "text": "q", "from": "100:7", "from_name": "Integradora", "obligation": "r1"});
        let mut c = config();
        c.cross_engine = true;
        let Item::Request(request) = item(
            &c,
            &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
        ) else {
            panic!("not a request")
        };
        assert_eq!(
            author(&request),
            Author::Session {
                id: "100:7".into(),
                name: Some("Integradora".into()),
                request: "r1".into(),
                parent: None,
            }
        );
    }

    #[test]
    fn a_routed_human_message_is_never_answered_on_another_surface() {
        let p = json!({"instruction": "i2", "dedup": "instruction:i2", "text": "texto literal"});
        assert!(matches!(
            item(
                &config(),
                &entry(EntryPoint::SessionRequest, IngressKind::Return, p)
            ),
            Item::Refused(_)
        ));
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

    /// What its human gets and is told of a message with a file.
    fn read(caption: &str, got: media::Got) -> (Option<Incoming>, Option<String>) {
        let mut u = raw_update("");
        u["message"]["text"] = Value::Null;
        u["message"]["caption"] = json!(caption);
        u["message"]["voice"] = json!({"file_id": "f"});
        let e = entry(EntryPoint::Telegram, IngressKind::Human, u);
        let Item::Media(message, brought) = item(&config(), &e) else {
            panic!("not a message with a file")
        };
        assert_eq!(message.dedup.as_deref(), Some("tg:7"));
        media::finish(*message, &brought, got)
    }

    #[test]
    fn what_was_said_is_the_message_and_is_shown() {
        let said = || media::Got::Speech("hola".into(), None);
        let (message, told) = read("", said());
        let message = message.unwrap_or_else(|| panic!("nothing left"));
        assert_eq!(
            (message.text.as_str(), &message.kind),
            ("hola", &InputKind::VoiceTranscript)
        );
        assert_eq!(told.as_deref(), Some("Automatic voice transcript:\nhola"));
        let (message, _) = read("look", said());
        assert_eq!(message.map(|m| m.text).as_deref(), Some("look\nhola"));
    }

    #[test]
    fn a_file_that_is_not_read_is_told_and_its_caption_kept() {
        let nothing = || media::Got::Nothing("no one hears".into());
        let (message, told) = read("", nothing());
        assert_eq!(message, None);
        assert_eq!(
            told.as_deref(),
            Some("[The voice was not read: no one hears.]")
        );
        let (message, told) = read("look", nothing());
        let text = message.map(|m| m.text).unwrap_or_default();
        assert!(
            text.contains("not read: no one hears") && text.ends_with("\nlook"),
            "{text}"
        );
        assert!(told.is_some_and(|t| t.contains("Only its caption")));
    }

    /// Review r4, item 1: a message, a bare /stop and a later message are
    /// journaled; the first two are reserved (cursor 2) and reading the
    /// reserved set fails once (an unreadable payload). The pass is aborted
    /// before any fresh claim: the later message is neither claimed nor
    /// applied, so no native work runs before the Stop. The next pass takes
    /// all three in journal order, the Stop before the later message.
    #[test]
    fn a_failed_recovery_read_aborts_the_pass_before_any_fresh_claim() {
        use daimon_engine_flag::{FlagError, FlagStore};
        let mut s = FlagStore::memory().unwrap_or_else(|e| panic!("store: {e}"));
        let key = ConversationKey::new("100:8");
        s.assign(&key, Engine::New, 1)
            .unwrap_or_else(|e| panic!("assign: {e}"));
        let journal = [
            ("first", IngressKind::Human),
            ("/stop", IngressKind::Control),
            ("later", IngressKind::Human),
        ];
        for (i, (text, kind)) in journal.into_iter().enumerate() {
            let mut u = update(text);
            u["update_id"] = json!(i + 1);
            s.admit(
                &key,
                Engine::Old,
                EntryPoint::Telegram,
                kind,
                &format!("tg:{}", i + 1),
                &u,
                2,
            )
            .unwrap_or_else(|e| panic!("journaled: {e}"));
        }
        let reserved = s
            .claim_conversation(Engine::New, &key, 3, 2)
            .unwrap_or_else(|e| panic!("reserve two: {e}"));
        assert_eq!(reserved.len(), 2);
        let flag = Flag(std::sync::Mutex::new(s));

        let mut claimed = false;
        let pass = gather(
            || {
                Some(Err::<Vec<JournalEntry>, _>(FlagError::Corrupt(
                    "unreadable payload".into(),
                )))
            },
            || {
                claimed = true;
                flag.with(|s| s.claim_conversation(Engine::New, &key, 4, 50))
            },
        );
        assert!(
            pass.is_none(),
            "the pass went on after a failed recovery read"
        );
        assert!(!claimed, "a fresh claim after a failed recovery read");
        let unapplied = flag
            .with(|s| s.unapplied_conversation(Engine::New, &key))
            .unwrap_or_else(|| panic!("lock"))
            .unwrap_or_else(|e| panic!("read: {e}"));
        assert_eq!(
            unapplied.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [1, 2],
            "the later message was claimed"
        );
        // The store unavailable altogether: the same.
        assert!(gather::<FlagError>(|| None, || panic!("claimed")).is_none());

        let items = gather(
            || flag.with(|s| s.unapplied_conversation(Engine::New, &key)),
            || flag.with(|s| s.claim_conversation(Engine::New, &key, 5, 50)),
        )
        .unwrap_or_else(|| panic!("the next pass"));
        assert_eq!(items.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        let c = config();
        let ops: Vec<Item> = items.iter().map(|e| item(&c, e)).collect();
        assert!(matches!(ops[0], Item::Original(_)));
        assert_eq!(ops[1], Item::Control("stop".into()));
        assert!(matches!(ops[2], Item::Original(_)));
    }

    /// Review r4, item 1: no answer from the host leaves the item pending
    /// (applied again later), never a permanent refusal; a refusal by the
    /// core settles it.
    #[test]
    fn no_answer_from_the_host_leaves_the_item_pending() {
        assert!(!settled(1, None));
        assert!(settled(1, Some(Ok(()))));
        assert!(settled(1, Some(Err(CoreError::Rejected("no".into())))));
    }

    /// #1575: the consulted side's answer as authored travels when the old
    /// engine supplies it, and is never derived from the return text.
    #[test]
    fn the_authored_answer_is_carried_only_when_supplied() {
        assert_eq!(
            authored(&json!({"text": "rendered", "answer": "as written"})).as_deref(),
            Some("as written")
        );
        assert_eq!(authored(&json!({"text": "rendered"})), None);
        let mut c = config();
        c.cross_engine = true;
        let p = json!({"consultation": "k1", "text": "rendered", "answer": "as written"});
        assert_eq!(
            item(
                &c,
                &entry(EntryPoint::SessionRequest, IngressKind::Return, p)
            ),
            Item::ConsultationReturn("k1".into(), "rendered".into(), Some("as written".into()))
        );
    }
}
