//! Requests across engines, through the obligation ledger of the flag store
//! (ADR 0008, review r8).
//!
//! - **Executor.** A session request of an old-engine conversation arrives
//!   as an original attributed to it (ingress.rs). Each logical answer the
//!   harness gives it (all its parts) is one event under a stable id, with
//!   the disposition of the rule both engines share; the old engine
//!   delivers it to the requester.
//! - **Requester.** A consultation this conversation opens to an old-engine
//!   conversation becomes an obligation (requester: this conversation,
//!   executor: the old one, id `consult:<conversation>:<consultation>`) and
//!   one journal item for the old engine, which answers it with an event.
//!   The event closes the consultation here once; a redelivery finds the
//!   same return. A stop withdraws the requests first: a later answer is
//!   suppressed.

use std::sync::{Arc, OnceLock};

use daimon_core::engine::Incoming;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConsultationId, ConversationId};
use daimon_core::model::{
    Audience, Author, ConsultationState, InputKind, Phase, ReturnAddress, Surface,
};
use daimon_core::observe::{LogicalAnswer, Observation};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, EventKind, FlagError, IngressKind, Obligation,
    ObligationEvent,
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
/// had to left it. Without cross-engine coordination
/// (`cross_engine: false`, the isolated start) nothing is forwarded: this
/// conversation's consultations of old-engine conversations are refused by
/// the core before they open (no reachable copy), and requests from them are
/// refused at ingress (`refuse_request`).
pub(crate) fn pass(handle: &HostHandle, config: &Config, flag: &Flag, read: &mut Option<u64>) {
    let after = *read;
    if let Some((at, view)) = call(handle, move |core, _| news(core, after)).flatten() {
        let emitted = emit_answers(&view, flag);
        if (!config.cross_engine || forward(&view, config, flag)) && emitted {
            *read = Some(at);
        }
    }
    deliver(handle, config, flag);
}

/// The history, when the outbox is not where it was, and where it is now.
fn news(core: &Core, after: Option<u64>) -> Option<(u64, Observation)> {
    let (_, at) = core.store().outbox_bounds().ok()?;
    (after != Some(at)).then(|| (at, core.observe()))
}

/// Whether a write needs no other try. Another content under the same id
/// stays another.
fn written<T>(what: &str, r: Option<Result<T, FlagError>>) -> bool {
    match r {
        Some(Ok(_)) => true,
        Some(Err(e)) => {
            eprintln!("daimon-entry: {what} not written: {e}");
            matches!(e, FlagError::ObligationConflict(_))
        }
        None => false,
    }
}

/// The text a requester receives when this conversation does not take
/// cross-engine requests.
pub(crate) const REFUSAL: &str = "Refused, not run: this conversation is on the new engine and does not take requests from conversations on the old engine yet. Ask the human in that conversation instead.";

/// A session request that reached this entry while coordination is off (an
/// old-engine release that does not refuse it first): one ledger event with
/// the refusal, so the requester sees an answer; nothing runs here. True
/// when settled.
pub(crate) fn refuse_request(flag: &Flag, obligation: &str, payload: &Value) -> bool {
    let event = format!(
        "{obligation}:{}:refused",
        EventKind::FinalUnconfirmed.as_str()
    );
    let body = json!({"text": REFUSAL, "refused": payload["instruction"]});
    match flag.with(|s| {
        if s.obligation(obligation)?.is_none() {
            return Ok(false);
        }
        s.emit(
            obligation,
            &event,
            EventKind::FinalUnconfirmed,
            &body,
            Engine::New,
            now(),
        )
        .map(|_| true)
    }) {
        Some(Ok(true)) => true,
        Some(Ok(false)) => {
            eprintln!(
                "daimon-entry: refused request {obligation} is not in the ledger; nothing to answer"
            );
            true
        }
        Some(Err(e)) => {
            eprintln!("daimon-entry: refusal of {obligation} not recorded yet: {e}");
            false
        }
        None => false,
    }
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
            all &= written(&format!("event {event}"), r);
        }
    }
    all
}

/// Requests an entry from before #1694 took (`Author::Module`, named
/// `session_request ID from ...`) whose answer is not in the ledger yet:
/// this entry would never return it, so it does not start over them.
pub(crate) fn undrained(view: &Observation, flag: &Flag) -> Result<Vec<String>, String> {
    let mut left = Vec::new();
    for o in &view.originals {
        let Author::Module { name } = &o.author else {
            continue;
        };
        let (Some(rest), Some(instruction)) = (
            name.strip_prefix("session_request "),
            o.dedup
                .as_deref()
                .and_then(|d| d.strip_prefix("instruction:")),
        ) else {
            continue;
        };
        let id = rest.split_whitespace().next().unwrap_or_default();
        let (state, events) = flag
            .with(|s| {
                let Some(known) = s.obligation(id)? else {
                    return Ok((None, Vec::new()));
                };
                let events = s.obligation_events(&known.requester)?;
                Ok::<_, daimon_engine_flag::FlagError>((Some(known.state), events))
            })
            .ok_or("engine flag store poisoned")?
            .map_err(|e| e.to_string())?;
        if state.is_some_and(|s| s != "open") {
            continue;
        }
        let returned = view.logical_answers(&o.id).iter().all(|answer| {
            event(answer, id, instruction, o.id.as_str()).is_none_or(|(_, suffix, _)| {
                let sent = format!("{id}:{suffix}");
                events.iter().any(|e| e.event_id == sent)
            })
        });
        // Nothing more comes of it by itself, so nothing is waited for.
        let ended = o.phase.is_terminal() || matches!(o.phase, Phase::Unanswered { .. });
        if !ended || !returned {
            left.push(id.to_string());
        }
    }
    Ok(left)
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
            // Test hook (journeys): the receipt is lost after the effect
            // while this file exists; the next pass finds the same return.
            let lost = std::env::var_os("DAIMON_TEST_RECEIPT_FAILS")
                .is_some_and(|m| std::path::Path::new(&m).exists());
            if !lost
                && let Some(Err(err)) =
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
    let text = e.body["text"].as_str().unwrap_or_default().to_string();
    // The consulted side's answer as authored (#1575), when the old engine
    // supplied it; never derived from the return text.
    let answer = crate::ingress::authored(&e.body);
    let r = if let Some(cid) = e.obligation.author["consultation"].as_str() {
        let cid = ConsultationId::new(cid);
        call(handle, move |core, now| {
            let state = core
                .observe()
                .consultations
                .into_iter()
                .find(|c| c.id == cid)
                .map(|c| c.state);
            match state {
                // Applied by an earlier delivery whose receipt was lost.
                Some(ConsultationState::Returned { original }) => Ok(original.0),
                _ if withdrawn => Ok("suppressed:request withdrawn".into()),
                Some(ConsultationState::Expired { .. }) => {
                    Ok("suppressed:consultation expired".into())
                }
                Some(ConsultationState::Open) => core
                    .receive_consultation_return(now, &cid, text, answer)
                    .map(|o| o.map_or_else(|| "suppressed:consultation closed".into(), |o| o.0)),
                None => Ok("suppressed:unknown consultation".into()),
            }
        })
    } else {
        // Another conversation's result for a request this one made through
        // the old engine before it moved: a return original, once.
        let dedup = Some(format!("event:{}", e.event_id));
        let incoming = Incoming {
            conversation: ConversationId::new(e.obligation.requester.as_str()),
            author: Author::Module {
                name: format!("session_result from {}", e.obligation.executor),
            },
            surface: Surface::Internal,
            kind: InputKind::Text,
            text,
            attachments: Vec::new(),
            return_address: ReturnAddress {
                surface: Surface::Internal,
                conversation: e.obligation.requester.as_str().into(),
                message: None,
            },
            audience: Audience::Everyone,
            dedup: dedup.clone(),
            envelope: None,
        };
        call(handle, move |core, now| {
            if let Some(o) = core
                .observe()
                .originals
                .into_iter()
                .find(|o| o.dedup == dedup)
            {
                return Ok(o.id.0);
            }
            if withdrawn {
                return Ok("suppressed:request withdrawn".into());
            }
            core.receive(now, incoming).map(|r| r.original.0)
        })
    };
    match r {
        Some(Ok(receipt)) => Applied::Receipt(receipt),
        Some(Err(err)) => Applied::Pending(err.to_string()),
        None => Applied::Pending("host gone".into()),
    }
}

/// Requester: this conversation's open consultations of old-engine
/// conversations, each an obligation and one journal item for the old
/// engine (both idempotent by their ids). False when one is still to be
/// written.
fn forward(view: &Observation, config: &Config, flag: &Flag) -> bool {
    let home = &config.conversation.id;
    let remote = |to: &ConversationId| config.remote.iter().any(|r| r.id == to.as_str());
    let mut all = true;
    for c in &view.consultations {
        if c.from.as_str() != home || c.state != ConsultationState::Open || !remote(&c.to) {
            continue;
        }
        let cid = c.id.as_str();
        let id = format!("consult:{home}:{cid}");
        let o = Obligation {
            id: id.clone(),
            requester: ConversationKey::new(home),
            executor: ConversationKey::new(c.to.as_str()),
            instruction: c.request.0.clone(),
            author: json!({"kind": "consultation", "consultation": cid, "from": home}),
            state: "open".into(),
            epoch: String::new(),
        };
        let payload = json!({
            "text": c.question, "obligation": id, "consultation": cid,
            "from": home, "from_name": config.conversation.name,
        });
        let r = flag.with(|s| {
            if s.obligation(&id)?.is_some_and(|o| o.state != "open") {
                return Ok(());
            }
            s.register_obligation(&o, now())?;
            s.admit(
                &o.executor,
                Engine::New,
                EntryPoint::SessionRequest,
                IngressKind::Return,
                &format!("obligation:{id}"),
                &payload,
                now(),
            )
            .map(|_| ())
        });
        all &= written(&format!("consultation {cid}"), r);
    }
    all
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

    /// #1694: a request taken by an entry from before it holds the start
    /// until its answer is in the ledger, or its sender withdrew it.
    #[test]
    fn a_request_of_the_earlier_form_is_drained_before_this_entry_starts() {
        let mut s = sim::Sim::new();
        let sid = s.conversation("100:8", "h");
        let flag = flag();
        let left = |s: &sim::Sim| undrained(&s.obs(), &flag).unwrap_or_else(|e| panic!("{e}"));
        assert!(left(&s).is_empty());
        let old = Author::Module {
            name: "session_request r1 from Integradora (100:7)".into(),
        };
        s.request_from("100:8", "what do you know?", old);
        assert_eq!(left(&s), ["r1"], "not served yet");
        s.serve(&sid, "this");
        assert_eq!(left(&s), ["r1"], "served, its answer not returned");
        let o = Obligation {
            id: "r1".into(),
            requester: ConversationKey::new("100:7"),
            executor: ConversationKey::new("100:8"),
            instruction: "i1".into(),
            author: json!({"kind": "session_request"}),
            state: "open".into(),
            epoch: String::new(),
        };
        let obs = s.obs();
        let answer = &obs.logical_answers(&obs.originals[0].id)[0];
        let Some((kind, suffix, body)) = event(answer, "r1", "i1", "o") else {
            panic!("no event");
        };
        let register = |flag: &Flag| flag.with(|s| s.register_obligation(&o, 1));
        assert!(matches!(register(&flag), Some(Ok(()))));
        assert_eq!(left(&s), ["r1"]);
        let emitted =
            flag.with(|s| s.emit("r1", &format!("r1:{suffix}"), kind, &body, Engine::New, 2));
        assert!(matches!(emitted, Some(Ok(true))));
        assert!(left(&s).is_empty(), "returned");

        let other = self::flag();
        assert!(matches!(register(&other), Some(Ok(()))));
        let withdrawn = other.with(|s| s.withdraw(&o.requester, Some("r1"), 2));
        assert!(matches!(withdrawn, Some(Ok(_))));
        assert!(undrained(&s.obs(), &other).is_ok_and(|l| l.is_empty()));
    }

    /// One whose work was cut gets no answer by itself: it holds no start.
    #[test]
    fn a_lost_request_of_the_earlier_form_holds_no_start() {
        let mut s = sim::Sim::new();
        let sid = s.conversation("100:8", "h");
        let flag = flag();
        let o = Obligation {
            id: "r1".into(),
            requester: ConversationKey::new("100:7"),
            executor: ConversationKey::new("100:8"),
            instruction: "i1".into(),
            author: json!({"kind": "session_request"}),
            state: "open".into(),
            epoch: String::new(),
        };
        let registered = flag.with(|s| s.register_obligation(&o, 1));
        assert!(matches!(registered, Some(Ok(()))));
        s.session_request("100:8", "what do you know?");
        let (turn, _) = s.start(&sid);
        assert!(undrained(&s.obs(), &flag).is_ok_and(|l| l == ["r1"]));
        s.outcome(&sid, &turn, daimon_core::model::TurnResult::Uncertain);
        assert!(undrained(&s.obs(), &flag).is_ok_and(|l| l.is_empty()));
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
}
