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

use std::fmt::Write as _;
use std::time::Duration;

use daimon_core::CoreError;
use daimon_core::engine::Incoming;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, HumanId};
use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface, WakeClass};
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
    /// The human's original routed here from another conversation (#1826):
    /// received as the human's, with the post that shows it in this
    /// conversation's topic (`None` when it is answered in the app).
    Routed(Box<Incoming>, Option<String>),
    /// A conversation control (`stop`, `resume`), applied once.
    Control(String),
    /// The person's interruption of the turn that ran when they asked (at
    /// this instant, ms): that turn alone, applied once (`SabioAstra` r6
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
        // After the items: a Stop among them never waits for it.
        media.sweep(&items);
        if drained && stops.is_empty() && !gate.is_open() {
            gate.open();
        }
        ledger::pass(handle, config, flag, &mut read);
        crate::route::pass(handle, config);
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
        Item::Routed(incoming, post) => {
            let home = home(config, None);
            let key = format!("routed:{}", incoming.dedup.clone().unwrap_or_default());
            call(handle, move |core, now| {
                core.apply_once(now, &key, |core, now| {
                    let fresh = !core.receive(now, (*incoming).clone())?.duplicate;
                    if let Some(post) = post.filter(|_| fresh) {
                        core.notify(now, home, post)?;
                    }
                    Ok(())
                })
                .map(|_| ())
            })
        }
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
        (entry, IngressKind::Return) => returned(config, entry, p, &e.dedup),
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

/// The files an app original brings (`SabioAstra` r4 #1797-3): staged by the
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
                    kept_at: None,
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
/// shown in its topic (the old `telegram_entry_projection` echo). Routine
/// attention (#1823): it never lifts a goal's brake or ends a goal's wait.
fn heartbeat(config: &Config, p: &Value, text: &str) -> Item {
    let Some(dedup) = p["dedup"].as_str().filter(|d| !d.is_empty()) else {
        return Item::Refused("a heartbeat batch without its key".into());
    };
    let mut batch = incoming(
        config,
        Author::Module {
            name: "heartbeat".into(),
        },
        Surface::Internal,
        text,
        home(config, None),
        dedup.into(),
    );
    batch.wake = WakeClass::Routine;
    Item::Original(Box::new(batch))
}

/// A return or routed instruction for the conversation, journaled under
/// `dedup` (the key of an attention return whose payload names none).
fn returned(config: &Config, entry: EntryPoint, p: &Value, dedup: &str) -> Item {
    let text = p["text"].as_str().unwrap_or_default();
    if text.trim().is_empty() {
        return Item::Refused("a return with no text".into());
    }
    if p["heartbeat"].is_object() {
        return heartbeat(config, p, text);
    }
    let Some(instruction) = p["instruction"].as_str() else {
        // An attention return (alert, inbox, mailbox) or another module's,
        // attributed to the module that names itself (the core's alerts,
        // #1824). Each is its own: one whose payload names no key keeps the
        // journal's, never a shared one that would make later ones copies.
        let dedup = p["dedup"].as_str().unwrap_or(dedup).into();
        let author = Author::Module {
            name: match p["module"].as_str() {
                Some("alerts") => "alerts",
                _ => "return",
            }
            .into(),
        };
        // A journaled alert, mailbox or heartbeat return is routine
        // attention (#1823, design §9.3): it runs as its own turn, and never
        // lifts a goal's brake or ends a goal's wait. Another conversation's
        // or agent's return stays evidence a goal may wait for.
        let mut incoming = original(config, author, Surface::Internal, text, None, dedup);
        if matches!(
            entry,
            EntryPoint::Alert | EntryPoint::Mailbox | EntryPoint::Heartbeat
        ) {
            incoming.wake = WakeClass::Routine;
        }
        return Item::Original(Box::new(incoming));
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
        // The human's message routed to this topic by another conversation
        // (#1826): answered here as the human's, or in the app when it came
        // from there.
        _ if p["route"].is_object() => routed(config, p, text, dedup),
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
        // A routed instruction that says neither where it came from nor where
        // it is answered: answering it anywhere could be the wrong
        // destination. Refused and logged.
        _ => Item::Refused(format!(
            "a routed instruction {dedup}: no answer path to its origin"
        )),
    }
}

/// The most of a routed message shown in this conversation's topic.
const ROUTED_SHOWN: usize = 3_000;

/// Without control characters, at most `n` characters.
fn plain(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

/// The human's original routed here by another conversation (#1826): the
/// item names the routing conversation, the surface and origin of the
/// message, and the human. It is received as that human's original, with
/// their authority (the router is the general, which routes for the human),
/// framed so the turn knows where it came from; the routing conversation's
/// note stays apart from the human's words. It is answered in this
/// conversation's topic, where a post first shows what was routed; or in the
/// app, at its origin, when the message came from the app.
fn routed(config: &Config, p: &Value, text: &str, dedup: String) -> Item {
    let r = &p["route"];
    let Some(from) = r["from"].as_str().filter(|f| !f.is_empty()) else {
        return Item::Refused(format!("a routed instruction {dedup} without its router"));
    };
    if from == config.conversation.id {
        return Item::Refused(format!(
            "a routed instruction {dedup} from this conversation"
        ));
    }
    // The human who wrote it, named by the item: never assumed to be the
    // paired human when the item does not say (#1851 review).
    let author = match &p["author"] {
        Value::Number(n) if n.as_i64().is_some_and(|n| n > 0) => n.to_string(),
        Value::String(s)
            if s.chars().all(|c| c.is_ascii_digit()) && s.parse::<u64>().is_ok_and(|n| n > 0) =>
        {
            s.clone()
        }
        _ => {
            return Item::Refused(format!(
                "a routed instruction {dedup} that names no human who wrote it"
            ));
        }
    };
    let author = Author::Human {
        id: HumanId::new(author),
    };
    let name = r["from_name"]
        .as_str()
        .map_or_else(|| from.to_string(), |n| plain(n, 80));
    let surface = match r["surface"].as_str() {
        Some("web") => Surface::Web,
        Some("matrix") => Surface::Matrix,
        Some("telegram") => Surface::Telegram,
        other => {
            return Item::Refused(format!(
                "a routed instruction {dedup} from a surface this entry does not answer ({other:?})"
            ));
        }
    };
    // Where it is answered follows from where it was written, and the item
    // must say the same thing three ways (#1851 review r2): a message of the
    // app comes from the app (a conversation and an input) and returns to
    // exactly that address; a Telegram message, or a Tribu message the
    // router answered at its Telegram home, comes from the router's own
    // Telegram home and has no app return. Anything else reaches no surface.
    let Some(address) = route_address(surface, from, &r["origin"], &p["return"]) else {
        return Item::Refused(format!(
            "a routed instruction {dedup} whose surface, origin and return disagree"
        ));
    };
    let (address, post) = if let Answered::App(address) = address {
        (address, None)
    } else {
        let mut shown = plain(text, ROUTED_SHOWN);
        if shown.chars().count() < text.chars().count() {
            shown.push_str(" [...]");
        }
        (
            home(config, None),
            Some(format!("→ Routed from #{name}\n\n{shown}")),
        )
    };
    let at = match surface {
        Surface::Web => "in the app",
        Surface::Matrix => "in Tribu",
        _ => "on Telegram",
    };
    let answer = if post.is_some() {
        "Answer it here, in this topic"
    } else {
        "Your answer is shown to the human in the app, where they wrote"
    };
    let mut framed = format!(
        "[Routed here by #{name} ({from}): the human's own message, as they wrote it {at} in that \
         conversation. {answer}; #{name} does not receive your answer.]\n\n{text}"
    );
    match r["files_omitted"].as_u64().unwrap_or(0) {
        0 => {}
        1 => framed.push_str("\n\n[The message brought 1 file, which the route did not carry.]"),
        n => {
            let _ = write!(
                framed,
                "\n\n[The message brought {n} files, which the route did not carry.]"
            );
        }
    }
    if let Some(note) = r["note"].as_str().filter(|n| !n.trim().is_empty()) {
        let _ = write!(
            framed,
            "\n\n[Note from #{name}, not the human's words: {}]",
            plain(note, 4_000)
        );
    }
    let mut incoming = incoming(config, author, surface, &framed, address, dedup);
    if r["origin"].is_object() {
        incoming.envelope = Some(daimon_core::model::SurfaceEnvelope {
            raw: json_route(r),
            ..Default::default()
        });
    }
    Item::Routed(Box::new(incoming), post)
}

/// Where a routed message is answered.
enum Answered {
    /// In the app, at this address.
    App(ReturnAddress),
    /// In this conversation's topic.
    Topic,
}

/// Where a routed message is answered, when its surface, origin and return
/// agree; `None` when they disagree.
fn route_address(surface: Surface, from: &str, origin: &Value, ret: &Value) -> Option<Answered> {
    let text = |v: &Value| {
        v.as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
    };
    let conversation = text(&origin["conversation"])?;
    match (surface, origin["surface"].as_str()?) {
        (Surface::Web, "web") => {
            let message = text(&origin["message"])?;
            let same = ret["surface"] == "web"
                && text(&ret["conversation"]).as_deref() == Some(conversation.as_str())
                && text(&ret["message"]).as_deref() == Some(message.as_str());
            same.then_some(Answered::App(ReturnAddress {
                surface: Surface::Web,
                conversation,
                message: Some(message),
            }))
        }
        (Surface::Telegram | Surface::Matrix, "telegram") => {
            (ret.is_null() && conversation == from).then_some(Answered::Topic)
        }
        _ => None,
    }
}

/// What the envelope keeps of a route: where the message came from.
fn json_route(r: &Value) -> Value {
    serde_json::json!({"routed_from": r["from"], "from_name": r["from_name"],
        "surface": r["surface"], "origin": r["origin"], "source": r["source"]})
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
        wake: WakeClass::Evidence,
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
        wake: daimon_core::model::WakeClass::Evidence,
    }
}

#[cfg(test)]
#[path = "../tests/unit/ingress.rs"]
mod tests;
