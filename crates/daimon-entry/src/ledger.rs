//! Requests across engines, through the obligation ledger of the flag store
//! (ADR 0008, review r8).
//!
//! - **Executor.** A session request of an old-engine conversation arrives
//!   as an original attributed to it (ingress.rs). Each logical answer the
//!   harness gives it (all its parts) is one event under a stable id, with
//!   the disposition of the rule both engines share; the old engine
//!   delivers it to the requester.
//! - **Requester.** The answer to a request this conversation made through
//!   the old engine arrives as an event and is received here once; a
//!   redelivery finds the same return. A stop withdraws the requests first:
//!   a later answer is suppressed. With `gateway` set, a consultation of a
//!   conversation this core does not serve is asked through the old
//!   Gateway's own `session_request` (#1728; docs/core-rewrite-entry.md,
//!   "Requests across engines").

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use daimon_core::engine::Incoming;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConsultationId, ConversationId, Timestamp};
use daimon_core::model::{
    Audience, Author, ConsultationState, InputKind, ReturnAddress, Surface, Visibility,
};
use daimon_core::observe::{LogicalAnswer, Observation};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{
    ConversationKey, Engine, EventKind, FlagError, Obligation, ObligationEvent,
};
use serde_json::{Value, json};

use crate::{Config, Flag, call, now};

static LEDGER: OnceLock<Arc<Flag>> = OnceLock::new();

/// Installs the process's flag (once, at start).
pub(crate) fn install(flag: Arc<Flag>) {
    let _ = LEDGER.set(flag);
}

/// A stop withdraws the conversation's open requests, before the stop is
/// confirmed (review r11). A failed write is a storage failure: the stop
/// stays in the journal and applies once the store recovers (review r12).
pub(crate) fn withdraw_requested_by(conv: &str) -> Result<(), CoreError> {
    let failed = |e: String| CoreError::Io(std::io::Error::other(e));
    let Some(f) = LEDGER.get() else {
        return Ok(());
    };
    match f.with(|s| s.withdraw(&ConversationKey::new(conv), None, now())) {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) => Err(failed(e.to_string())),
        None => Err(failed("engine flag store poisoned".into())),
    }
}

/// One pass of the ledger's work. The whole history is read only once the
/// core's outbox went on from `read`, where the last pass that wrote all it
/// had to left it.
pub(crate) fn pass(handle: &HostHandle, config: &Config, flag: &Flag, read: &mut Option<u64>) {
    let after = *read;
    if let Some((at, view)) = call(handle, move |core, _| news(core, after)).flatten()
        && emit_answers(&view, flag)
    {
        *read = Some(at);
    }
    deliver(handle, config, flag);
    if let Some(socket) = &config.gateway {
        ask(handle, config, flag, socket);
    }
}

/// How soon a request the Gateway did not confirm is sent again.
const ASK_AGAIN: Duration = Duration::from_secs(2);

/// Requester (#1728): each open consultation of this conversation for one this
/// core does not serve goes to the old Gateway's own `session_request`, under
/// the consultation's id and on the human original it was opened on, until
/// the ledger has its obligation (the receipt). A refusal is its return; no
/// answer is told once and sent again; past its deadline the asker is told
/// once that it is still asked. A Stop withdraws what the old engine admitted.
fn ask(handle: &HostHandle, config: &Config, flag: &Flag, socket: &Path) {
    static LAST: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    let home = ConversationKey::new(&config.conversation.id);
    let Some(view) = call(handle, |core, _| core.observe()) else {
        return;
    };
    let pending: Vec<_> = view
        .consultations
        .into_iter()
        .filter(|c| {
            c.from.as_str() == home.as_str()
                && c.state == ConsultationState::Open
                && !view.conversations.iter().any(|v| v.id == c.to)
        })
        .collect();
    let mut last = LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let last = last.get_or_insert_with(HashMap::new);
    last.retain(|cid, _| pending.iter().any(|c| c.id.as_str() == cid));
    for c in pending {
        let cid = c.id.as_str();
        let Some(Ok(known)) = flag.with(|s| s.consultation_obligation(&home, cid)) else {
            continue;
        };
        if c.chain_revoked {
            if let Some(o) = known.filter(|o| o.state == "open") {
                let _ = flag.with(|s| s.withdraw(&home, Some(&o.id), now()));
            }
            continue;
        }
        if c.deadline.0 <= now() {
            let late = told(&home, &c.id, &c.to, None);
            let _ = call(handle, move |core, now| core.receive(now, late));
        }
        if known.is_some() || last.get(cid).is_some_and(|at| at.elapsed() < ASK_AGAIN) {
            continue;
        }
        last.insert(cid.to_string(), Instant::now());
        let parent = view
            .originals
            .iter()
            .find(|o| c.original.as_ref() == Some(&o.id));
        let request = json!({"new_engine_request": {
            "consultation": cid, "from": home.as_str(), "selector": c.to.as_str(),
            "text": c.question, "parent": parent.and_then(|o| o.dedup.clone()),
            "private": c.visibility == Visibility::Private,
        }});
        let answer = gateway(socket, &request);
        let home = home.clone();
        let _ = call(handle, move |core, now| {
            answered(core, now, &home, &c.id, &c.to, answer)
        });
    }
}

/// What the Gateway said of a request: a refusal is the consultation's
/// return; an admission waits for the ledger; no answer is told once.
fn answered(
    core: &mut Core,
    now: Timestamp,
    home: &ConversationKey,
    cid: &ConsultationId,
    to: &ConversationId,
    answer: Result<Value, String>,
) -> Result<(), CoreError> {
    match answer {
        Ok(r) if r["admitted"] == false => {
            let why = r["reason"]
                .as_str()
                .or(r["kind"].as_str())
                .unwrap_or("refused");
            let text = format!("The Gateway refused the request to {to}: {why}");
            core.receive_consultation_return(now, cid, text, None, None)
                .map(|_| ())
        }
        Ok(_) => Ok(()),
        Err(why) => core
            .receive(now, told(home, cid, to, Some(&why)))
            .map(|_| ()),
    }
}

/// The Gateway's answer, or why there is none.
fn gateway(socket: &Path, request: &Value) -> Result<Value, String> {
    let stream = UnixStream::connect(socket).map_err(|e| e.to_string())?;
    let patience = Some(Duration::from_secs(10));
    let _ = stream.set_read_timeout(patience);
    let _ = stream.set_write_timeout(patience);
    let mut line = request.to_string();
    line.push('\n');
    (&stream)
        .write_all(line.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut answer = String::new();
    BufReader::new(&stream)
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    let answer: Value = serde_json::from_str(&answer).map_err(|_| "no answer".to_string())?;
    match answer["ok"].as_bool() {
        Some(true) => Ok(answer["result"].clone()),
        _ => Err(answer["error"].as_str().unwrap_or("no answer").to_string()),
    }
}

/// The asker is told once that its request is not confirmed (`why`), and
/// once that it is late: the core keeps that it was told, also across a
/// restart.
fn told(
    home: &ConversationKey,
    cid: &ConsultationId,
    to: &ConversationId,
    why: Option<&str>,
) -> Incoming {
    let (text, key) = match why {
        Some(why) => (
            format!(
                "Your request {cid} to {to} is not confirmed yet ({why}). It is sent again by itself; do not repeat it."
            ),
            "unconfirmed",
        ),
        None => (
            format!(
                "No answer yet to your request {cid} to {to}. It is still asked; the answer comes here when it is given."
            ),
            "late",
        ),
    };
    internal(
        home.as_str(),
        "session_request".into(),
        text,
        format!("{key}:{cid}"),
    )
}

/// An internal original by a module, once under its dedup.
fn internal(conversation: &str, name: String, text: String, dedup: String) -> Incoming {
    Incoming {
        conversation: ConversationId::new(conversation),
        author: Author::Module { name },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text,
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: conversation.into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some(dedup),
        envelope: None,
    }
}

/// The history, when the outbox is not where it was, and where it is now.
fn news(core: &Core, after: Option<u64>) -> Option<(u64, Observation)> {
    let (_, at) = core.store().outbox_bounds().ok()?;
    (after != Some(at)).then(|| (at, core.observe()))
}

/// The disposition of an answer by the shared rule, and the answer without
/// its declaration; `None`: a declaration that does not cover it returns
/// nothing.
pub(crate) fn disposition(
    answer: &str,
    obligation: &str,
    instruction: &str,
    original: &str,
) -> Option<(EventKind, String)> {
    let (body, claim) = daimon_engine_flag::declaration(answer);
    let names = |ids: &[String]| {
        ids.iter()
            .any(|id| id == obligation || id == instruction || id == original)
    };
    let claim = claim.as_ref();
    let kind = daimon_engine_flag::disposition([
        claim.is_some(),
        claim.is_some_and(|c| names(&c.covered)),
        claim.is_some_and(|c| c.completed.iter().any(|id| id == obligation)),
        claim.is_some_and(|c| names(&c.deferred)),
    ])?;
    Some((kind, body.trim().to_string()))
}

/// The event one logical answer is: its kind, its id's suffix and its body.
/// The disposition is read from the authored text alone; the harness's
/// status (#1637) is rendered after it, only for an answer that is returned.
fn event(
    answer: &LogicalAnswer,
    obligation: &str,
    instruction: &str,
    original: &str,
) -> Option<(EventKind, String, Value)> {
    let (kind, body) = disposition(&answer.text(), obligation, instruction, original)?;
    let parts: Vec<Value> = answer
        .parts
        .iter()
        .map(|(id, text)| json!({"delivery": id, "text": text}))
        .collect();
    let mut value = json!({
        "text": answer.rendered(&body), "parts": parts, "history": format!("core:{original}"),
    });
    if let Some(stopped) = &answer.stopped_early {
        value["stopped_early"] = json!(stopped);
    }
    Some((kind, format!("{}:{}", kind.as_str(), answer.result), value))
}

/// Executor: one event per logical answer to an attributed request. False
/// when one is still to be written.
fn emit_answers(view: &Observation, flag: &Flag) -> bool {
    let mut all = true;
    for original in &view.originals {
        let Some(instruction) = original
            .dedup
            .as_deref()
            .and_then(|d| d.strip_prefix("instruction:"))
        else {
            continue;
        };
        let Author::Session {
            id: requester,
            request: obligation,
            ..
        } = &original.author
        else {
            continue;
        };
        let o = Obligation {
            id: obligation.clone(),
            requester: ConversationKey::new(requester),
            executor: ConversationKey::new(original.conversation.as_str()),
            instruction: instruction.to_string(),
            author: json!({"kind": "session_request", "from": requester}),
            state: "open".into(),
            epoch: String::new(),
        };
        for answer in view.logical_answers(&original.id) {
            let Some((kind, suffix, body)) =
                event(&answer, obligation, instruction, original.id.as_str())
            else {
                continue;
            };
            let event = format!("{obligation}:{suffix}");
            let r = flag.with(|s| {
                s.register_obligation(&o, now())?;
                s.emit(obligation, &event, kind, &body, Engine::New, now())
            });
            all &= match r {
                Some(Ok(_)) => true,
                Some(Err(e)) => {
                    eprintln!("daimon-entry: event {event} not emitted: {e}");
                    // Another content under the same id stays another.
                    matches!(e, FlagError::ObligationConflict(_))
                }
                None => false,
            };
        }
    }
    all
}

/// What a receiver did with one event.
enum Applied {
    Receipt(String),
    Pending(String),
}

/// Requester: events for this conversation, applied once each under a
/// direct admission (the receipt names the return original, or why it was
/// suppressed).
fn deliver(handle: &HostHandle, config: &Config, flag: &Flag) {
    let events = flag
        .with(|s| s.pending_events(Engine::New))
        .and_then(Result::ok)
        .unwrap_or_default();
    for e in events {
        let requester = e.obligation.requester.clone();
        if requester.as_str() != config.conversation.id {
            continue;
        }
        let Some(Ok(Some(admission))) = flag.with(|s| s.try_direct(&requester, Engine::New, now()))
        else {
            continue;
        };
        let applied = apply_event(handle, flag, &e);
        if let Applied::Receipt(receipt) = &applied {
            if let Some(Err(err)) =
                flag.with(|s| s.deliver(&e.event_id, Engine::New, receipt, now()))
            {
                eprintln!(
                    "daimon-entry: receipt of {} not recorded yet: {err}",
                    e.event_id
                );
            }
        } else if let Applied::Pending(why) = &applied {
            eprintln!("daimon-entry: event {} left pending: {why}", e.event_id);
        }
        let _ = flag.with(|s| s.release_direct(admission));
    }
}

fn apply_event(handle: &HostHandle, flag: &Flag, e: &ObligationEvent) -> Applied {
    // The ledger's current state of the obligation (a stop may have
    // withdrawn it after the event was listed).
    let withdrawn = match flag.with(|s| s.obligation(&e.obligation.id)) {
        Some(Ok(Some(o))) => o.state == "withdrawn",
        Some(Ok(None)) => return Applied::Pending("unknown obligation".into()),
        Some(Err(err)) => return Applied::Pending(err.to_string()),
        None => return Applied::Pending("engine flag store poisoned".into()),
    };
    let e = e.clone();
    let r = call(handle, move |core, now| {
        receive_event(core, now, &e, withdrawn)
    });
    match r {
        Some(Ok(receipt)) => Applied::Receipt(receipt),
        Some(Err(err)) => Applied::Pending(err.to_string()),
        None => Applied::Pending("host gone".into()),
    }
}

/// One event received: its receipt (the return original, or why it was
/// suppressed).
fn receive_event(
    core: &mut Core,
    now: Timestamp,
    e: &ObligationEvent,
    withdrawn: bool,
) -> Result<String, CoreError> {
    let text = e.body["text"].as_str().unwrap_or_default().to_string();
    let answer = text.clone();
    let consultation = e.obligation.author["consultation"]
        .as_str()
        .map(ConsultationId::new);
    let last = matches!(e.kind, EventKind::Completed | EventKind::FinalUnconfirmed);
    let dedup = format!("event:{}", e.event_id);
    let name = format!("session_result from {}", e.obligation.executor);
    let incoming = internal(e.obligation.requester.as_str(), name, text, dedup.clone());
    let dedup = Some(dedup);
    // Received by an earlier delivery whose receipt was lost.
    let originals = core.observe().originals;
    if let Some(o) = originals.into_iter().find(|o| o.dedup == dedup) {
        return Ok(o.id.0);
    }
    if withdrawn {
        return Ok("suppressed:request withdrawn".into());
    }
    // A final answer to a consultation (#1728) is its return, once; a
    // progress, or what comes after it, is a session result.
    if let Some(cid) = consultation.filter(|_| last) {
        let c = core
            .observe()
            .consultations
            .into_iter()
            .find(|c| c.id == cid);
        if c.is_some_and(|c| c.state == ConsultationState::Open) {
            let rid =
                core.receive_consultation_return(now, &cid, answer.clone(), Some(answer), dedup)?;
            if let Some(rid) = rid {
                return Ok(rid.0);
            }
        }
    }
    core.receive(now, incoming).map(|r| r.original.0)
}

#[cfg(test)]
#[path = "../../daimon-core/tests/common/early_stop_cases.rs"]
mod early_stop_cases;

#[cfg(test)]
#[path = "../../daimon-core/tests/common/mod.rs"]
mod sim;

#[cfg(test)]
mod tests {
    use super::*;
    use daimon_engine_flag::FlagStore;

    fn flag() -> Flag {
        let Ok(store) = FlagStore::memory() else {
            panic!("no flag store");
        };
        Flag(std::sync::Mutex::new(store))
    }

    fn events(flag: &Flag) -> Vec<ObligationEvent> {
        let Some(Ok(events)) = flag.with(|s| s.pending_events(Engine::Old)) else {
            panic!("the ledger cannot be read");
        };
        events
    }

    fn asks(id: &str, request: &str) -> Author {
        Author::Session {
            id: id.into(),
            name: None,
            request: request.into(),
            parent: None,
        }
    }

    /// The journal has no answer to give: a resume that comes before what was
    /// stopped has ended is told in the conversation, and the stop stays.
    #[test]
    fn an_early_resume_is_told_to_the_human() {
        let mut s = sim::Sim::new();
        let sid = s.conversation("100:8", "h");
        s.say("100:8", "work");
        let (turn, _) = s.start(&sid);
        let home = sim::c("100:8");
        let asks = |s: &mut sim::Sim, op: &str| {
            let (t, home) = (s.t(), home.clone());
            let done = crate::ingress::control(&mut s.core, t, &home, op, &sim::human());
            done.unwrap_or_else(|e| panic!("{op}: {e}"));
            s.drain();
            let view = s.obs();
            let told = view.deliveries.iter();
            let told = told.filter(|d| d.text.starts_with("Not resumed: the current turn"));
            (told.count(), view.conversations[0].stop_state.clone())
        };
        assert_eq!(asks(&mut s, "stop"), (0, Some("stopping".into())));
        assert_eq!(asks(&mut s, "resume"), (1, Some("stopping".into())));
        let ended = daimon_core::model::TurnResult::interrupted(
            daimon_core::model::InterruptCause::Requested,
        );
        s.outcome(&sid, &turn, ended);
        assert_eq!(asks(&mut s, "resume"), (1, None));
    }

    /// The history is read again only once the core wrote something, and what
    /// the ledger did not take is there at the next pass.
    #[test]
    fn the_history_is_read_once_for_each_thing_the_core_wrote() {
        let mut s = sim::Sim::new();
        let sid = s.conversation("100:8", "h");
        s.request_from("100:8", "what do you know?", asks("100:7", "r1"));
        let (turn, _) = s.start(&sid);
        let (at, _) = news(&s.core, None).unwrap_or_else(|| panic!("never read"));
        let draft = daimon_core::contract::AdapterEvent::Progress {
            turn: turn.clone(),
            text: "thin".into(),
        };
        s.event(&sid, draft);
        assert!(news(&s.core, Some(at)).is_none(), "read again for a draft");
        s.complete(&sid, &turn, "this");
        let (after, view) = news(&s.core, Some(at)).unwrap_or_else(|| panic!("not read"));
        assert!(news(&s.core, Some(after)).is_none());

        let broken = Arc::new(flag());
        let other = broken.clone();
        let poison = move || other.with(|_| panic!("poisoned for the test"));
        assert!(std::thread::spawn(poison).join().is_err());
        assert!(!emit_answers(&view, &broken), "taken for written");
        let flag = flag();
        assert!(emit_answers(&view, &flag));
        assert_eq!(events(&flag).len(), 1);
    }

    /// #1694: requests of two conversations that waited together get a turn
    /// each, also across a restart between them: a plain answer, with no
    /// declaration, reaches only the one it is for.
    #[test]
    fn an_answer_reaches_only_the_conversation_that_asked() {
        let dir = std::env::temp_dir().join(format!("two-requesters-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let path = dir.join("core.db");
        let store = daimon_core::Store::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let mut s = sim::Sim::with(sim::config(), store, sim::caps());
        let sid = s.conversation("100:8", "h");
        let home = sim::c("100:8");
        let t = s.t();
        let stopped = s.core.stop(t, &home, &sim::human());
        stopped.unwrap_or_else(|e| panic!("{e}"));
        s.request_from("100:8", "what does A need?", asks("100:7", "r1"));
        s.request_from("100:8", "what does B need?", asks("100:9", "r2"));
        let t = s.t();
        s.core.resume(t, &home).unwrap_or_else(|e| panic!("{e}"));
        s.drain();
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs.len(), 1, "two requesters in one turn");
        s.complete(&sid, &turn, "only for A");
        let flag = flag();
        emit_answers(&s.obs(), &flag);
        assert_eq!(events(&flag).len(), 1);

        let now = s.now;
        drop(s);
        let mut s = sim::Sim::reopen(&path, sim::config(), sim::caps(), now);
        s.boot(&sid);
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs.len(), 1);
        s.complete(&sid, &turn, "only for B");
        emit_answers(&s.obs(), &flag);
        let got: Vec<_> = events(&flag)
            .into_iter()
            .map(|e| (e.obligation.requester.0, e.body["text"].clone()))
            .collect();
        assert_eq!(
            got,
            [
                ("100:7".to_string(), json!("only for A")),
                ("100:9".to_string(), json!("only for B"))
            ]
        );
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_shared_rule_classifies_an_answer() {
        assert_eq!(
            disposition("plain", "r1", "i1", "o1"),
            Some((EventKind::FinalUnconfirmed, "plain".into()))
        );
        let done = "ok\n<daimon-result>{\"requests\":[\"r1\"],\"covered\":[\"i1\"],\"completed\":[\"r1\"]}</daimon-result>";
        assert_eq!(
            disposition(done, "r1", "i1", "o1"),
            Some((EventKind::Completed, "ok".into()))
        );
        let uncovered = "ok\n<daimon-result>{\"requests\":[\"r1\"],\"covered\":[\"x\"],\"completed\":[\"r1\"]}</daimon-result>";
        assert_eq!(disposition(uncovered, "r1", "i1", "o1"), None);
    }

    /// #1637: each case goes from the core's outcome to the shared ledger;
    /// the status never changes the authored answer's disposition, and the
    /// raw parts stay as evidence.
    #[test]
    fn an_early_stop_keeps_the_authored_disposition_through_the_ledger() {
        for (authored, kind, text) in early_stop_cases::CASES {
            let mut s = sim::Sim::new();
            let sid = s.conversation("100:8", "h");
            s.request_from(
                "100:8",
                "what do you know?",
                Author::Session {
                    id: "100:7".into(),
                    name: None,
                    request: "r1".into(),
                    parent: None,
                },
            );
            let (turn, _) = s.start(&sid);
            s.stop_early(&sid, &turn, *authored, early_stop_cases::STOP);
            let Ok(store) = FlagStore::memory() else {
                panic!("no flag store");
            };
            let flag = Flag(std::sync::Mutex::new(store));
            emit_answers(&s.obs(), &flag);
            emit_answers(&s.obs(), &flag);
            let Some(Ok(events)) = flag.with(|s| s.pending_events(Engine::Old)) else {
                panic!("the ledger cannot be read");
            };
            assert_eq!(events.len(), usize::from(kind.is_some()), "{authored:?}");
            let Some(e) = events.first() else { continue };
            assert_eq!(Some(e.kind.as_str()), *kind, "{authored:?}");
            assert_eq!(e.body["text"].as_str(), *text);
            assert_eq!(e.body["stopped_early"]["reason"], early_stop_cases::STOP.0);
            assert_eq!(e.body["parts"][0]["text"].as_str(), *authored);
        }
    }

    /// #1728: conversation 100:8 of a core that asks outside, with an open
    /// consultation of Alpha made in a turn that serves a human message.
    fn asking(store: daimon_core::Store) -> (sim::Sim, ConsultationId) {
        let config = daimon_core::CoreConfig {
            outside_consult: true,
            ..sim::config()
        };
        let mut s = sim::Sim::with(config, store, sim::caps());
        let sid = s.conversation("100:8", "h");
        s.say("100:8", "ask Alpha");
        let (turn, _) = s.start(&sid);
        let ask = daimon_core::contract::ControllerOp::Consult {
            to: sim::c("Alpha"),
            question: "what do you know?".into(),
            scope: daimon_core::model::ConsultScope::Conversation,
            visibility: daimon_core::model::Visibility::Private,
        };
        let call = daimon_core::ids::RequestId::new("k");
        let event = daimon_core::contract::AdapterEvent::ControllerCall {
            call,
            turn: Some(turn),
            op: ask,
        };
        s.event(&sid, event);
        let [c] = &s.obs().consultations[..] else {
            panic!("no consultation")
        };
        (s, c.id.clone())
    }

    fn answer(cid: &ConsultationId, n: u32, kind: EventKind, text: &str) -> ObligationEvent {
        ObligationEvent {
            v: 1,
            event_id: format!("{cid}:{n}"),
            obligation: Obligation {
                id: "q1".into(),
                requester: ConversationKey::new("100:8"),
                executor: ConversationKey::new("100:7"),
                instruction: "i1".into(),
                author: json!({"kind": "session_request", "from": "100:8", "consultation": cid.as_str()}),
                state: "open".into(),
                epoch: String::new(),
            },
            kind,
            body: json!({"text": text}),
            emitted_by: Engine::Old,
            receipt: None,
            delivered_by: None,
        }
    }

    /// A progress leaves the consultation open; the final answer is its
    /// return, once also when its event is delivered again; another event,
    /// even with the same text, is a session result; a withdrawn request's
    /// answer is never read.
    #[test]
    fn the_final_answer_closes_the_consultation_and_progress_does_not() {
        let (mut s, cid) = asking(daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}")));
        let take = |s: &mut sim::Sim, e: &ObligationEvent, withdrawn: bool| {
            let t = s.t();
            let r = receive_event(&mut s.core, t, e, withdrawn).unwrap_or_else(|e| panic!("{e}"));
            s.drain();
            (r, s.obs().consultations[0].state.clone())
        };
        let (_, state) = take(&mut s, &answer(&cid, 1, EventKind::Progress, "half"), false);
        assert_eq!(state, ConsultationState::Open);
        let last = answer(&cid, 2, EventKind::FinalUnconfirmed, "whole");
        let (first, state) = take(&mut s, &last, false);
        assert_eq!(
            state,
            ConsultationState::Returned {
                original: daimon_core::ids::OriginalId::new(&first)
            }
        );
        assert_eq!(take(&mut s, &last, false).0, first);
        // Another event with the very same text is another result.
        let later = answer(&cid, 3, EventKind::Completed, "whole");
        let (result, _) = take(&mut s, &later, false);
        assert_ne!(result, first);
        let view = s.obs();
        let o = view.originals.iter().find(|o| o.id.as_str() == result);
        let o = o.unwrap_or_else(|| panic!("no session result"));
        assert!(matches!(&o.author, Author::Module { name } if name.starts_with("session_result")));
        let withdrawn = answer(&cid, 4, EventKind::Completed, "too late");
        assert_eq!(
            take(&mut s, &withdrawn, true).0,
            "suppressed:request withdrawn"
        );
    }

    /// An answer the Gateway did not give is told once, at every pass and
    /// across a restart; a refusal is the consultation's return.
    #[test]
    fn an_unconfirmed_request_is_told_once() {
        let dir = std::env::temp_dir().join(format!("unconfirmed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let path = dir.join("core.db");
        let store = daimon_core::Store::open(&path).unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(store);
        let home = ConversationKey::new("100:8");
        let told = |s: &mut sim::Sim| {
            let t = s.t();
            let lost = Err("connection refused".to_string());
            answered(&mut s.core, t, &home, &cid, &sim::c("Alpha"), lost)
                .unwrap_or_else(|e| panic!("{e}"));
            s.drain();
            let view = s.obs();
            view.originals
                .iter()
                .filter(|o| o.text.contains("not confirmed"))
                .count()
        };
        assert_eq!((told(&mut s), told(&mut s)), (1, 1));
        let now = s.now;
        drop(s);
        let config = daimon_core::CoreConfig {
            outside_consult: true,
            ..sim::config()
        };
        let mut s = sim::Sim::reopen(&path, config, sim::caps(), now);
        assert_eq!(told(&mut s), 1);
        let t = s.t();
        let refusal = Ok(json!({"admitted": false, "reason": "no such topic"}));
        answered(&mut s.core, t, &home, &cid, &sim::c("Alpha"), refusal)
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(
            s.obs().consultations[0].state,
            ConsultationState::Returned { .. }
        ));
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
