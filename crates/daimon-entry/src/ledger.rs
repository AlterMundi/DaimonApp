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
//!   a later answer is suppressed. With `ask_outside` set, a consultation of
//!   a conversation this core does not serve is a request in the ledger,
//!   which the old Gateway takes through its own `session_request`
//!   (#1728; docs/core-rewrite-entry.md, "Requests across engines").

use std::sync::{Arc, OnceLock};

use daimon_core::engine::Incoming;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConsultationId, ConversationId, Timestamp};
use daimon_core::model::{Audience, Author, ConsultationState, InputKind, ReturnAddress, Surface};
use daimon_core::observe::{LogicalAnswer, Observation};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{
    ConversationKey, Engine, EventKind, FlagError, Obligation, ObligationEvent, Request,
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
    refusals(handle, config, flag);
}

/// Requester (#1728): a consultation of a conversation this core does not
/// serve is a request in the ledger, pending for the old Gateway, recorded in
/// the core step that opens it. A Stop withdraws it there, taken or not.
pub(crate) struct Asker(pub(crate) Arc<Flag>);

impl daimon_core::engine::Outside for Asker {
    fn ask(&mut self, r: &daimon_core::engine::OutsideRequest) -> Result<(), String> {
        let request = Request {
            requester: ConversationKey::new(r.from.as_str()),
            consultation: r.consultation.0.clone(),
            body: json!({
                "selector": r.to.as_str(), "text": r.question, "parent": r.parent, "private": r.private,
            }),
            reason: None,
        };
        match self.0.with(|s| s.request(&request, now())) {
            Some(r) => r.map_err(|e| e.to_string()),
            None => Err("engine flag store poisoned".into()),
        }
    }
}

/// Requester: what the Gateway refused is the consultation's return, once.
fn refusals(handle: &HostHandle, config: &Config, flag: &Flag) {
    let refused = flag
        .with(|s| s.requests_in("refused"))
        .and_then(Result::ok)
        .unwrap_or_default();
    for r in refused {
        if r.requester.as_str() != config.conversation.id {
            continue;
        }
        let refusal = r.clone();
        let done = call(handle, move |core, now| refuse(core, now, &refusal));
        if matches!(done, Some(Ok(()))) {
            let _ = flag.with(|s| s.settle_request(&r, "refused", "closed", None));
        }
    }
}

/// A refused request's consultation returns the refusal (once).
fn refuse(core: &mut Core, now: Timestamp, r: &Request) -> Result<(), CoreError> {
    let why = r.reason.as_deref().unwrap_or("refused");
    let to = r.body["selector"].as_str().unwrap_or_default();
    let text = format!("The Gateway refused the request to {to}: {why}");
    let cid = ConsultationId::new(&r.consultation);
    core.receive_consultation_return(now, &cid, text, None, None)
        .map(|_| ())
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
    fn asking(store: daimon_core::Store, flag: &Arc<Flag>) -> (sim::Sim, ConsultationId) {
        let mut s = sim::Sim::with(sim::config(), store, sim::caps());
        s.core.ask_outside(Box::new(Asker(flag.clone())));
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
        let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(store, &Arc::new(flag()));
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

    /// The consultation is a pending request in the ledger from the step
    /// that opens it; a refusal is its return, once.
    #[test]
    fn the_request_is_in_the_ledger_and_a_refusal_is_its_return() {
        let flag = Arc::new(flag());
        let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let (mut s, cid) = asking(store, &flag);
        let pending = flag.with(|s| s.requests_in("pending")).and_then(Result::ok);
        let Some([r]) = pending.as_deref() else {
            panic!("no request: {pending:?}");
        };
        assert_eq!(
            (r.requester.as_str(), r.consultation.as_str()),
            ("100:8", cid.as_str())
        );
        assert_eq!(r.body["selector"], "Alpha");
        assert_eq!(r.body["private"], true);
        let refused = Request {
            reason: Some("no such topic".into()),
            ..r.clone()
        };
        for _ in 0..2 {
            let t = s.t();
            refuse(&mut s.core, t, &refused).unwrap_or_else(|e| panic!("{e}"));
            s.drain();
        }
        let view = s.obs();
        assert!(matches!(
            view.consultations[0].state,
            ConsultationState::Returned { .. }
        ));
        let told = "The Gateway refused the request to Alpha: no such topic";
        assert_eq!(view.originals.iter().filter(|o| o.text == told).count(), 1);
    }
}
