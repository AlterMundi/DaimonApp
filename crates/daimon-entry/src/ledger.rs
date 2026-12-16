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

use daimon_core::CoreError;
use daimon_core::engine::Incoming;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConsultationId, ConversationId};
use daimon_core::model::{Audience, Author, ConsultationState, InputKind, ReturnAddress, Surface};
use daimon_core::observe::{LogicalAnswer, Observation};
use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, EventKind, IngressKind, Obligation, ObligationEvent,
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

/// One pass of the ledger's work. Without cross-engine coordination
/// (`cross_engine: false`, the isolated start) nothing is forwarded: this
/// conversation's consultations of old-engine conversations are refused by
/// the core before they open (no reachable copy), and requests from them are
/// refused at ingress (`refuse_request`).
pub(crate) fn pass(handle: &HostHandle, config: &Config, flag: &Flag) {
    emit(handle, flag);
    deliver(handle, config, flag);
    if config.cross_engine {
        forward(handle, config, flag);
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

/// The obligation an attributed original answers, from its author
/// (`session_request <obligation> from <title> (<chat:thread>)`).
pub(crate) fn obligation_of(author: &str) -> Option<(String, String)> {
    let rest = author.strip_prefix("session_request ")?;
    let (id, from) = rest.split_once(" from ")?;
    let requester = match (from.rfind('('), from.ends_with(')')) {
        (Some(open), true) => from[open + 1..from.len() - 1].to_string(),
        _ => from.to_string(),
    };
    Some((id.to_string(), requester))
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

/// Executor: one event per logical answer to an attributed request.
fn emit(handle: &HostHandle, flag: &Flag) {
    if let Some(view) = call(handle, |core, _| core.observe()) {
        emit_answers(&view, flag);
    }
}

fn emit_answers(view: &Observation, flag: &Flag) {
    for original in &view.originals {
        let Some(instruction) = original
            .dedup
            .as_deref()
            .and_then(|d| d.strip_prefix("instruction:"))
        else {
            continue;
        };
        let Author::Module { name } = &original.author else {
            continue;
        };
        let Some((obligation, requester)) = obligation_of(name) else {
            continue;
        };
        let o = Obligation {
            id: obligation.clone(),
            requester: ConversationKey::new(&requester),
            executor: ConversationKey::new(original.conversation.as_str()),
            instruction: instruction.to_string(),
            author: json!({"kind": "session_request", "from": requester}),
            state: "open".into(),
            epoch: String::new(),
        };
        for answer in view.logical_answers(&original.id) {
            let Some((kind, suffix, body)) =
                event(&answer, &obligation, instruction, original.id.as_str())
            else {
                continue;
            };
            let event = format!("{obligation}:{suffix}");
            if let Some(Err(e)) = flag.with(|s| {
                s.register_obligation(&o, now())?;
                s.emit(&obligation, &event, kind, &body, Engine::New, now())
            }) {
                eprintln!("daimon-entry: event {event} not emitted: {e}");
            }
        }
    }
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
/// engine (both idempotent by their ids).
fn forward(handle: &HostHandle, config: &Config, flag: &Flag) {
    let home = ConversationId::new(&config.conversation.id);
    let remote: Vec<ConversationId> = config
        .remote
        .iter()
        .map(|r| ConversationId::new(&r.id))
        .collect();
    let open = call(handle, move |core, _| {
        core.observe()
            .consultations
            .into_iter()
            .filter(|c| {
                c.from == home && c.state == ConsultationState::Open && remote.contains(&c.to)
            })
            .map(|c| (c.id.0, c.to.0, c.question, c.request.0))
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    for (cid, to, question, request) in open {
        let id = format!("consult:{}:{cid}", config.conversation.id);
        let o = Obligation {
            id: id.clone(),
            requester: ConversationKey::new(&config.conversation.id),
            executor: ConversationKey::new(&to),
            instruction: request,
            author: json!({"kind": "consultation", "consultation": cid, "from": config.conversation.id}),
            state: "open".into(),
            epoch: String::new(),
        };
        let payload = json!({
            "text": question, "obligation": id, "consultation": cid,
            "from": config.conversation.id, "from_name": config.conversation.name,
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
        if let Some(Err(e)) = r {
            eprintln!("daimon-entry: consultation {cid} not forwarded yet: {e}");
        }
    }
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

    #[test]
    fn the_obligation_and_its_requester_come_from_the_author() {
        assert_eq!(
            obligation_of("session_request r1 from Integradora (100:7)"),
            Some(("r1".into(), "100:7".into()))
        );
        assert_eq!(
            obligation_of("session_request r1 from 100:7"),
            Some(("r1".into(), "100:7".into()))
        );
        assert_eq!(obligation_of("return"), None);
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
            s.session_request("100:8", "what do you know?");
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
