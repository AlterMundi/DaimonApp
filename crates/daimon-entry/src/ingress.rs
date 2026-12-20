//! The conversation's ingress, from the flag journal only.
//!
//! The old engine journals every item of a conversation the flag names
//! `new`: Telegram updates (also a stop typed in a message, as a control),
//! web and voice submissions and instructions routed from the app (answered
//! in the app through the Gateway, gateway.rs), the paired human's Tribu
//! requests, heartbeat batches, session requests, returns and controls. This loop claims them, applies each once (its effect keyed by
//! the transport's identity or the journal item) and acknowledges it. After
//! a transient failure the conversation's later items wait: two human
//! decisions are never inverted by a retry.

use std::time::Duration;

use daimon_core::CoreError;
use daimon_core::engine::Incoming;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, HumanId};
use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};
use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagError, FlagStore, IngressKind, JournalEntry,
};
use serde_json::Value;

use crate::door::SessionRequest;
use crate::media::{self, Brought, Media};
use crate::{Config, Flag, StartGate, call, human, ledger, now};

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
    /// The person's interruption of the turn that ran when they asked (at
    /// this instant, ms): that turn alone, applied once (SabioAstra r6
    /// #1797-2).
    Interrupt(u64),
    /// An operation this entry does not offer: answered with this notice at
    /// the conversation's home, once; nothing else changes (never a stop).
    Unavailable(String),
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
pub(crate) fn run(handle: &HostHandle, config: &Config, flag: &Flag, gate: &StartGate) {
    let mut media = Media::new(handle, config);
    let mut read = None;
    loop {
        // Only this conversation's items: another conversation owned by the
        // new engine belongs to its own entry.
        let key = ConversationKey::new(&config.conversation.id);
        let (items, drained) = match flag.with(|s| gather(s, &key)) {
            Some(Ok(got)) => got,
            failed => {
                // The reserved items could not be read: nothing is claimed or
                // applied (and no ledger work runs) until they can, so a Stop
                // among them is never overtaken by a later item (review r4).
                eprintln!("daimon-entry: reserved items not readable, pass aborted: {failed:?}");
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        media.sweep(&items);
        let asked: Vec<_> = items.iter().map(|e| (e, item(config, e))).collect();
        // The Stops of this pass: the writer starts only once the journal
        // is drained and none is left unapplied (review of #1779, round 2).
        let mut stops: Vec<u64> = asked
            .iter()
            .filter(|(_, i)| matches!(i, Item::Control(op) if op == "stop"))
            .map(|(e, _)| e.seq)
            .collect();
        let mut asked = asked.into_iter();
        while let Some((e, mut what)) = asked.next() {
            if let Item::Media(message, brought) = what {
                let conv = ConversationId::new(&config.conversation.id);
                let key = item_key(e);
                let now = call(handle, move |core, _| {
                    core.applied(&key).map(|done| (done, core.stopped(&conv)))
                });
                // A Stop never waits for the file of an earlier message, and
                // nothing is read while the conversation is stopped.
                let later = |op: &str| {
                    let op = Item::Control(op.into());
                    asked.as_slice().iter().find(|(_, i)| *i == op)
                };
                let got = match now {
                    Some(Ok((true, _))) => {
                        settle(flag, &media, e.seq);
                        continue;
                    }
                    Some(Ok((_, stopped)))
                        if later("stop").is_some() || (stopped && media.reads(e.seq)) =>
                    {
                        Some(media.stopped(e.seq))
                    }
                    Some(Ok((_, true))) => {
                        // A Resume after it does not wait for it either.
                        if let Some((e, resume)) = later("resume") {
                            apply(handle, config, e, resume.clone());
                        }
                        None
                    }
                    Some(Ok((_, false))) => media.take(e.seq, &brought),
                    _ => None,
                };
                let Some(got) = got else { break };
                let (message, told) = media::finish(*message, &brought, got);
                what = Item::Read(Box::new(message), told);
            }
            // The items after one that waits do too.
            if !apply(handle, config, e, what) {
                break;
            }
            settle(flag, &media, e.seq);
            stops.retain(|s| *s != e.seq);
        }
        if drained && stops.is_empty() && !gate.is_open() {
            gate.open();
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
/// not confirmed (a crash after the reservation), then fresh claims. When the
/// reserved items cannot be read nothing fresh is claimed, because one of them
/// may be a Stop that a later item must not overtake (review r4, item 1). A
/// failed fresh claim reserves nothing (one transaction): the reserved items
/// go on alone.
/// The items of a pass, and whether its claim took every fresh item there
/// was (the journal is drained up to now).
fn gather(
    s: &mut FlagStore,
    key: &ConversationKey,
) -> Result<(Vec<JournalEntry>, bool), FlagError> {
    const CLAIM: usize = 50;
    let mut items = s.unapplied_conversation(Engine::New, key)?;
    let drained = match s.claim_conversation(Engine::New, key, now(), CLAIM) {
        Ok(fresh) => {
            let drained = fresh.len() < CLAIM;
            items.extend(fresh);
            drained
        }
        Err(e) => {
            eprintln!("daimon-entry: no fresh claim this pass: {e}");
            false
        }
    };
    Ok((items, drained))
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
fn apply(handle: &HostHandle, config: &Config, e: &JournalEntry, what: Item) -> bool {
    let key = item_key(e);
    let conv = ConversationId::new(&config.conversation.id);
    let result = match what {
        Item::Unavailable(text) => {
            let address = home(config, message_of(&e.payload)["message_id"].as_i64());
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| core.notify(now, address, text))
                    .map(|_| ())
            })
        }
        Item::Read(message, told) => {
            let address = home(config, message_of(&e.payload)["message_id"].as_i64());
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
        Item::Interrupt(at) => call(handle, move |core, now| {
            core.apply_once(now, &key, |core, now| {
                core.interrupt_turn(now, &conv, daimon_core::ids::Timestamp(at))
                    .map(|_| ())
            })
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
    let home = home(config, None);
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
        depth: request.depth,
        arbiter: request.arbiter,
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

/// The conversation's Telegram home, replying to this message.
pub(crate) fn home(config: &Config, message: Option<i64>) -> ReturnAddress {
    ReturnAddress {
        surface: Surface::Telegram,
        conversation: config.conversation.id.clone(),
        message: message.map(|m| m.to_string()),
    }
}

/// The message of a Telegram update, new or edited.
fn message_of(update: &Value) -> &Value {
    let m = &update["message"];
    if m.is_object() {
        m
    } else {
        &update["edited_message"]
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
    let p = &e.payload;
    match (e.entry, e.kind) {
        (EntryPoint::Telegram, kind) => telegram(config, p, kind == IngressKind::Control),
        (_, IngressKind::Control) => match p["op"].as_str() {
            Some(op @ ("stop" | "resume")) => Item::Control(op.into()),
            Some("interrupt") => match p["asked_at"].as_u64() {
                Some(at) => Item::Interrupt(at),
                None => Item::Refused("an interruption without its instant".into()),
            },
            other => unavailable(&format!("The control {}", other.unwrap_or("(none)"))),
        },
        // A DaimonApp submission (web or voice, #1785): answered in the app,
        // through the Gateway (gateway.rs).
        (EntryPoint::Web, IngressKind::Human) => web(config, p),
        // The paired human's own @mention in public Tribu (#1785).
        (EntryPoint::Matrix, IngressKind::Human) => tribe(config, p),
        (other, IngressKind::Human) => Item::Refused(format!(
            "a human item from {} this entry does not read",
            other.as_str()
        )),
        (_, IngressKind::Return) => returned(config, p),
    }
}

/// Where the app wants the answer to a submission: the Gateway conversation
/// where the human wrote (`return.conversation`, the entry's own key when
/// absent) and the app's input id.
fn web_return(config: &Config, p: &Value, input: Option<&str>) -> Option<ReturnAddress> {
    let r = &p["return"];
    if !r.is_null() && r["surface"] != "web" {
        return None;
    }
    let conversation = r["conversation"]
        .as_str()
        .unwrap_or(&config.conversation.id)
        .to_string();
    let message = r["message"].as_str().or(input).map(str::to_string);
    Some(ReturnAddress {
        surface: Surface::Web,
        conversation,
        message,
    })
}

/// The human who wrote in the app: the id the Gateway gives, or the paired one.
fn app_author(config: &Config, p: &Value) -> Author {
    let id = match &p["author"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    id.map_or_else(
        || human(config),
        |id| Author::Human {
            id: HumanId::new(id),
        },
    )
}

/// The most a file of an app original may weigh, as a Telegram file.
const MAX_WEB_FILE: u64 = 20 * 1024 * 1024;

/// The files an app original brings (SabioAstra r4 #1797-3): staged by the
/// Gateway beside the flag store, kept here under their digest, as a
/// Telegram file is. A file that cannot be taken is said in the text, never
/// silently dropped.
fn web_files(config: &Config, p: &Value) -> (Vec<daimon_core::model::Attachment>, Vec<String>) {
    let mut kept = Vec::new();
    let mut lost = Vec::new();
    for f in p["files"].as_array().into_iter().flatten() {
        let name = f["name"].as_str().unwrap_or("file").to_owned();
        let taken = f["sha256"]
            .as_str()
            .ok_or_else(|| "it has no digest".to_owned())
            .and_then(|sha| {
                let body =
                    daimon_engine_flag::read_gateway_file(&config.flag_store, sha, MAX_WEB_FILE)
                        .map_err(|e| e.to_string())?;
                media::write(&config.attachments().join(sha), &body)
                    .map_err(|e| format!("it could not be kept ({e})"))?;
                Ok(daimon_core::model::Attachment {
                    name: name.clone(),
                    media_type: f["media_type"]
                        .as_str()
                        .unwrap_or("application/octet-stream")
                        .to_owned(),
                    bytes: body.len() as u64,
                    digest: daimon_core::files::digest(&body),
                })
            });
        match taken {
            Ok(file) => kept.push(file),
            Err(why) => lost.push(format!(
                "[A file came with this message and was not read: {name}: {why}.]"
            )),
        }
    }
    (kept, lost)
}

/// A DaimonApp submission, text or voice transcript, with its files,
/// answered in the app.
fn web(config: &Config, p: &Value) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    let no_files = p["files"].as_array().is_none_or(Vec::is_empty);
    // A typed control journaled as a message by an older Gateway is still
    // the conversation's control (SabioAstra r4 #1797-1).
    if no_files && p["voice"] != true {
        match text.trim() {
            "/stop" | "/interrupt" => return Item::Control("stop".into()),
            "/resume" => return Item::Control("resume".into()),
            _ => {}
        }
    }
    let (files, lost) = web_files(config, p);
    let text = if lost.is_empty() {
        text.to_owned()
    } else {
        format!("{}\n{text}", lost.join("\n"))
    };
    let text = text.trim_end().to_owned();
    if text.trim().is_empty() && files.is_empty() {
        return Item::Refused("a web submission with no text".into());
    }
    let Some(id) = p["client_id"].as_str().filter(|id| !id.is_empty()) else {
        return Item::Refused("a web submission without its client id".into());
    };
    let Some(address) = web_return(config, p, Some(id)) else {
        return Item::Refused("a web submission with a return this entry cannot reach".into());
    };
    let mut incoming = incoming(
        config,
        app_author(config, p),
        Surface::Web,
        &text,
        address,
        format!("web:{id}"),
    );
    if p["voice"] == true {
        incoming.kind = InputKind::VoiceTranscript;
    } else if !files.is_empty() {
        incoming.kind = InputKind::File;
    }
    incoming.attachments = files;
    Item::Original(Box::new(incoming))
}

/// The paired human's public Tribu @mention: an original of the human, with
/// the Gateway's text (the request and how to answer it publicly); its answer
/// is shown in this conversation's topic, where the old engine showed it.
fn tribe(config: &Config, p: &Value) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    if text.trim().is_empty() {
        return Item::Refused("a Tribu request with no text".into());
    }
    let Some(dedup) = p["dedup"].as_str().filter(|d| !d.is_empty()) else {
        return Item::Refused("a Tribu request without its source id".into());
    };
    Item::Original(Box::new(incoming(
        config,
        human(config),
        Surface::Matrix,
        text,
        home(config, None),
        dedup.into(),
    )))
}

/// A heartbeat batch the Gateway journaled (#1785): attributed to the
/// heartbeat, never to the human; what the conversation says about it is
/// shown in its topic (the old `telegram_entry_projection` echo).
fn heartbeat(config: &Config, p: &Value, text: &str) -> Item {
    let Some(dedup) = p["dedup"].as_str().filter(|d| !d.is_empty()) else {
        return Item::Refused("a heartbeat batch without its key".into());
    };
    Item::Original(Box::new(incoming(
        config,
        Author::Module {
            name: "heartbeat".into(),
        },
        Surface::Internal,
        text,
        home(config, None),
        dedup.into(),
    )))
}

/// A return or routed instruction for the conversation.
fn returned(config: &Config, p: &Value) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    if text.trim().is_empty() {
        return Item::Refused("a return with no text".into());
    }
    if p["heartbeat"].is_object() {
        return heartbeat(config, p, text);
    }
    let Some(instruction) = p["instruction"].as_str() else {
        // An attention return (alert, inbox, mailbox) or another module's.
        let dedup = p["dedup"].as_str().unwrap_or("return").into();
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
        // The old engine refuses it first, with the reason.
        (Some(_), Some(_)) if !config.cross_engine => {
            Item::Refused("a session request while coordination is off".into())
        }
        // A session request of another conversation: attributed to it, never
        // to the human; its answer returns as a ledger event (ledger.rs).
        (Some(_), Some(_)) => match serde_json::from_value(p.clone()) {
            Ok(request) => Item::Request(Box::new(request)),
            Err(e) => Item::Refused(format!("a session request this entry cannot read: {e}")),
        },
        // The human's message routed to this topic from DaimonApp (#1785):
        // answered in the app, through the Gateway, at the origin it names.
        _ if p["return"]["surface"] == "web" => match web_return(config, p, None) {
            Some(address) => Item::Original(Box::new(incoming(
                config,
                app_author(config, p),
                Surface::Web,
                text,
                address,
                dedup,
            ))),
            None => Item::Refused(format!("a routed instruction {dedup} with no return")),
        },
        // The human's message routed to this topic from another Telegram
        // topic: this entry has no path to publish its answer at that origin,
        // and answering elsewhere would be the wrong destination. The old
        // engine cancels such routes before they reach here
        // (`routing::dispatch`); one that does is refused and logged.
        _ => Item::Refused(format!(
            "a routed instruction {dedup}: no answer path to its origin"
        )),
    }
}

/// Whether an update is a person's picture or sound of an album.
fn album(u: &Value) -> bool {
    let m = &u["message"];
    m["media_group_id"].is_string() && m["from"]["is_bot"] != true && media::brought(m).is_some()
}

/// A Telegram update journaled by the old engine for this conversation.
fn telegram(config: &Config, u: &Value, control: bool) -> Item {
    let m = message_of(u);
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
    // The operation in `x_control` is the old engine's own recognition of a
    // command or a typed stop. State changes only on it, applied as it is: an
    // update without it is an ordinary message, whatever its text or caption
    // says (switch-on requires a Gateway that records it; review r3).
    let c = &u["x_control"];
    if let Some(name) = c["command"].as_str() {
        let name = name.to_lowercase();
        let args = c["args"].as_str().unwrap_or_default().trim();
        return match (name.as_str(), args) {
            ("/stop" | "/interrupt", "") => Item::Control("stop".into()),
            ("/resume", "") => Item::Control("resume".into()),
            (name, "") => unavailable(&format!("The command {name}")),
            (name, args) => unavailable(&format!("The command {name} {args}")),
        };
    }
    if c["stop_phrase"] == true {
        return Item::Control("stop".into());
    }
    // A control the old engine did not name: no state change. It journals the
    // members of an album as controls too (#1554).
    if control && !album(u) {
        return unavailable("This control");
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
        // What anyone sends in this conversation's own chat and thread is
        // read (Nicolás, 2026-12-19); the old engine read only its human's.
        Some(brought) => Item::Media(Box::new(incoming), brought),
        None => Item::Original(Box::new(incoming)),
    }
}

/// An original with the return address given.
fn incoming(
    config: &Config,
    author: Author,
    surface: Surface,
    text: &str,
    return_address: ReturnAddress,
    dedup: String,
) -> Incoming {
    Incoming {
        conversation: ConversationId::new(&config.conversation.id),
        author,
        surface,
        kind: InputKind::Text,
        text: text.to_string(),
        attachments: Vec::new(),
        return_address,
        audience: Audience::Everyone,
        dedup: Some(dedup),
        envelope: None,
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
        let asked = entry(EntryPoint::SessionRequest, IngressKind::Return, p);
        assert!(matches!(item(&config(), &asked), Item::Refused(_)));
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
                depth: 0,
                arbiter: false,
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
    fn a_web_submission_is_answered_in_the_app_through_the_gateway() {
        // The general's own submission (no return given): its own key.
        let p = json!({"text": "hola", "client_id": "in-1", "author": 100,
                       "audience": null, "submit": "{}", "private_host_access": false});
        let Item::Original(o) = item(&config(), &entry(EntryPoint::Web, IngressKind::Human, p))
        else {
            panic!("not an original")
        };
        assert_eq!(o.dedup.as_deref(), Some("web:in-1"));
        assert!(o.author.is_human());
        assert_eq!(o.surface, Surface::Web);
        assert_eq!(
            o.return_address,
            ReturnAddress {
                surface: Surface::Web,
                conversation: "100:8".into(),
                message: Some("in-1".into())
            }
        );
        // A voice transcript, with the app conversation it came from.
        let p = json!({"text": "dicho", "client_id": "in-2", "voice": true,
                       "return": {"surface": "web", "conversation": "100:1", "message": "in-2"}});
        let Item::Original(o) = item(&config(), &entry(EntryPoint::Web, IngressKind::Human, p))
        else {
            panic!("not an original")
        };
        assert_eq!(o.kind, InputKind::VoiceTranscript);
        assert_eq!(o.return_address.conversation, "100:1");
        // Without its client id there is nothing to answer.
        let p = json!({"text": "x"});
        assert!(matches!(
            item(&config(), &entry(EntryPoint::Web, IngressKind::Human, p)),
            Item::Refused(_)
        ));
    }

    /// SabioAstra r4 #1797-3: an app original's files reach the core as
    /// attachments, with or without text; one that cannot be read is said.
    #[test]
    fn a_web_submission_brings_its_files() {
        let dir = std::env::temp_dir().join(format!("entry-web-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut config = config();
        config.dir = dir.join("entry");
        config.flag_store = dir.join("flag.sqlite");
        let sha =
            daimon_engine_flag::stage_gateway_file(&config.flag_store, b"%PDF report").unwrap();
        let file =
            json!({"name": "r.pdf", "media_type": "application/pdf", "sha256": sha, "bytes": 11});
        let ask = |p: Value| item(&config, &entry(EntryPoint::Web, IngressKind::Human, p));
        // Text and a file.
        let Item::Original(o) =
            ask(json!({"text": "mirá esto", "client_id": "in-5", "files": [file]}))
        else {
            panic!("not an original")
        };
        assert_eq!(o.attachments.len(), 1);
        assert_eq!(o.attachments[0].name, "r.pdf");
        assert_eq!(o.attachments[0].digest, format!("sha256:{sha}"));
        assert_eq!(
            std::fs::read(config.attachments().join(&sha)).unwrap(),
            b"%PDF report"
        );
        assert_eq!(o.text, "mirá esto");
        // A file alone.
        let Item::Original(o) = ask(json!({"text": "", "client_id": "in-6", "files": [file]}))
        else {
            panic!("a file alone was refused")
        };
        assert_eq!((o.kind, o.attachments.len()), (InputKind::File, 1));
        // A file that cannot be read is said in the text.
        let gone = json!({"name": "x.txt", "media_type": "text/plain", "sha256": "0".repeat(64), "bytes": 1});
        let Item::Original(o) =
            ask(json!({"text": "y esto", "client_id": "in-7", "files": [gone]}))
        else {
            panic!("not an original")
        };
        assert!(o.attachments.is_empty());
        assert!(
            o.text.contains("x.txt") && o.text.contains("not read") && o.text.ends_with("y esto"),
            "{}",
            o.text
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// SabioAstra r4 #1797-1: a typed `/resume` or `/stop` from the app is the
    /// conversation's control, never a message held behind the pause.
    #[test]
    fn a_typed_app_control_is_a_control() {
        let ask = |text: &str| {
            item(
                &config(),
                &entry(
                    EntryPoint::Web,
                    IngressKind::Human,
                    json!({"text": text, "client_id": "c"}),
                ),
            )
        };
        assert_eq!(ask("/resume"), Item::Control("resume".into()));
        assert_eq!(ask(" /stop "), Item::Control("stop".into()));
        assert_eq!(ask("/interrupt"), Item::Control("stop".into()));
        assert!(matches!(ask("siguiente"), Item::Original(_)));
        assert_eq!(
            item(
                &config(),
                &entry(
                    EntryPoint::Web,
                    IngressKind::Control,
                    json!({"op": "resume"})
                )
            ),
            Item::Control("resume".into())
        );
        // SabioAstra r6 #1797-2: an interruption names the instant it was
        // asked, never a conversation Stop.
        assert_eq!(
            item(
                &config(),
                &entry(
                    EntryPoint::Web,
                    IngressKind::Control,
                    json!({"op": "interrupt", "asked_at": 7})
                )
            ),
            Item::Interrupt(7)
        );
    }

    #[test]
    fn a_message_routed_from_the_app_is_answered_at_its_origin() {
        let p = json!({"instruction": "i3", "dedup": "instruction:i3", "text": "para Rewrite",
                       "author": 100,
                       "return": {"surface": "web", "conversation": "100:1", "message": "in-3"}});
        let Item::Original(o) = item(
            &config(),
            &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
        ) else {
            panic!("not an original")
        };
        assert_eq!(o.dedup.as_deref(), Some("instruction:i3"));
        assert!(o.author.is_human());
        assert_eq!(
            o.return_address,
            ReturnAddress {
                surface: Surface::Web,
                conversation: "100:1".into(),
                message: Some("in-3".into())
            }
        );
    }

    #[test]
    fn a_heartbeat_batch_is_the_heartbeats_and_shown_in_the_topic() {
        let p = json!({"heartbeat": {"return_id": "heartbeat:1:2:x", "revision": "r"},
                       "dedup": "heartbeat:heartbeat:1:2:x:r", "text": "batch"});
        let Item::Original(o) = item(
            &config(),
            &entry(EntryPoint::Heartbeat, IngressKind::Return, p),
        ) else {
            panic!("not an original")
        };
        assert_eq!(
            o.author,
            Author::Module {
                name: "heartbeat".into()
            }
        );
        assert_eq!(o.dedup.as_deref(), Some("heartbeat:heartbeat:1:2:x:r"));
        assert_eq!(o.return_address.surface, Surface::Telegram);
        assert_eq!(o.return_address.conversation, "100:8");
        let p = json!({"heartbeat": {}, "text": "batch"});
        assert!(matches!(
            item(
                &config(),
                &entry(EntryPoint::Heartbeat, IngressKind::Return, p)
            ),
            Item::Refused(_)
        ));
    }

    #[test]
    fn a_tribe_request_is_the_humans_and_answered_in_the_topic() {
        let p = json!({"tribe": {"id": "a"}, "dedup": "tribu:a", "text": "@daimon hola"});
        let Item::Original(o) = item(&config(), &entry(EntryPoint::Matrix, IngressKind::Human, p))
        else {
            panic!("not an original")
        };
        assert_eq!(o.author, human(&config()));
        assert_eq!(o.surface, Surface::Matrix);
        assert_eq!(o.return_address.surface, Surface::Telegram);
        assert_eq!(o.dedup.as_deref(), Some("tribu:a"));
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

    /// A message and a bare /stop that an earlier pass reserved come before
    /// the message after them. (That one is not claimed while the others
    /// cannot be read: row 6 of `j_rewrite_entry.py`.)
    #[test]
    fn reserved_items_come_before_fresh_ones() {
        let mut s = FlagStore::memory().unwrap_or_else(|e| panic!("store: {e}"));
        let key = ConversationKey::new("100:8");
        s.assign(&key, Engine::New, 1)
            .unwrap_or_else(|e| panic!("assign: {e}"));
        let journal = [
            ("first", IngressKind::Human),
            ("/stop", IngressKind::Control),
            ("later", IngressKind::Human),
        ];
        for (n, (text, kind)) in (1..).zip(journal) {
            let mut u = update(text);
            u["update_id"] = json!(n);
            let dedup = format!("tg:{n}");
            s.admit(&key, Engine::Old, EntryPoint::Telegram, kind, &dedup, &u, 2)
                .unwrap_or_else(|e| panic!("journaled: {e}"));
        }
        let reserved = s.claim_conversation(Engine::New, &key, 3, 2);
        assert_eq!(reserved.map(|r| r.len()).ok(), Some(2));
        let (items, _) = gather(&mut s, &key).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(items.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(item(&config(), &items[1]), Item::Control("stop".into()));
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
}
