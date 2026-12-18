//! #1728: with a port to the other engine (`Core::ask_outside`) a
//! conversation may consult one this core does not serve. The core records
//! the request there in the step that opens the consultation and keeps its
//! state; the request itself is the other engine's to keep, so no original
//! is queued here. It must stand on the turn's own human original, fixed
//! when it opens.

mod common;

use common::{Sim, c, caps, config};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, ContinuationDecision, ControllerOp, ControllerRefusal, ControllerReply, Request,
};
use daimon_core::engine::{Outside, OutsideRequest};
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{Author, ConsultScope, ConsultationState, Visibility};
use std::sync::{Arc, Mutex};

/// The requests recorded for the other engine; `Err` refuses them all.
type Asked = Arc<Mutex<Result<Vec<OutsideRequest>, String>>>;

struct Port(Asked);

impl Outside for Port {
    fn ask(&mut self, request: &OutsideRequest) -> Result<(), String> {
        let mut asked = self.0.lock().unwrap();
        asked.as_mut().map_err(|e| e.clone())?.push(request.clone());
        Ok(())
    }
}

fn sim(outside: bool) -> Sim {
    sim_with(outside).0
}

fn sim_with(outside: bool) -> (Sim, Asked) {
    let mut s = Sim::with(config(), Store::memory().unwrap(), caps());
    let asked: Asked = Arc::new(Mutex::new(Ok(Vec::new())));
    if outside {
        s.core.ask_outside(Box::new(Port(asked.clone())));
    }
    (s, asked)
}

fn ask_c9() -> ControllerOp {
    ControllerOp::Consult {
        to: c("c9"),
        question: "what do you know?".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Private,
    }
}

fn op(s: &mut Sim, sid: &SessionId, turn: &TurnId, op: ControllerOp) -> ControllerReply {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no controller reply: {other:?}"),
    }
}

/// A call with the session's own capability, which names no turn.
fn by_token(s: &mut Sim, op: ControllerOp) -> ControllerReply {
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s.core.controller(t, &token, op).unwrap();
    s.drain();
    reply
}

/// c1 asks c9 in the turn that serves a human message.
fn asked(s: &mut Sim) -> ControllerReply {
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "ask c9");
    let (turn, _) = s.start(&sid);
    op(s, &sid, &turn, ask_c9())
}

#[test]
fn off_by_default_a_conversation_outside_is_unreachable() {
    let mut s = sim(false);
    let reply = asked(&mut s);
    assert!(
        matches!(
            reply,
            ControllerReply::Refused {
                reason: ControllerRefusal::Unreachable,
                ..
            }
        ),
        "{reply:?}"
    );
    assert!(s.obs().consultations.is_empty());
}

#[test]
fn outside_the_consultation_opens_and_nothing_is_queued_here() {
    let (mut s, recorded) = sim_with(true);
    let reply = asked(&mut s);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    let obs = s.obs();
    let [consultation] = &obs.consultations[..] else {
        panic!("{:?}", obs.consultations)
    };
    assert_eq!(consultation.state, ConsultationState::Open);
    assert_eq!(consultation.to, c("c9"));
    assert!(consultation.original.is_some());
    assert!(obs.originals.iter().all(|o| o.conversation != c("c9")));
    let question = obs
        .originals
        .iter()
        .find(|o| Some(&o.id) == consultation.original.as_ref());
    let expected = OutsideRequest {
        consultation: consultation.id.clone(),
        from: c("c1"),
        to: c("c9"),
        question: "what do you know?".into(),
        parent: question.and_then(|o| o.dedup.clone()),
        private: true,
    };
    assert_eq!(*recorded.lock().unwrap(), Ok(vec![expected]));
}

/// A request the other engine's record does not take opens nothing.
#[test]
fn outside_a_request_not_recorded_opens_nothing() {
    let (mut s, recorded) = sim_with(true);
    *recorded.lock().unwrap() = Err("the ledger is locked".into());
    let reply = asked(&mut s);
    assert!(
        matches!(
            reply,
            ControllerReply::Refused {
                reason: ControllerRefusal::Unreachable,
                ..
            }
        ),
        "{reply:?}"
    );
    assert!(s.obs().consultations.is_empty());
}

#[test]
fn outside_only_on_a_human_original() {
    let (mut s, recorded) = sim_with(true);
    s.conversation("c1", "alpha");
    let reply = by_token(&mut s, ask_c9());
    assert!(
        matches!(
            reply,
            ControllerReply::Refused {
                reason: ControllerRefusal::NoOriginal,
                ..
            }
        ),
        "{reply:?}"
    );
    assert_eq!(*recorded.lock().unwrap(), Ok(Vec::new()), "recorded");
}

/// The harness asks to continue the current goal; the turn it gets.
fn continued(s: &mut Sim, sid: &SessionId) -> TurnId {
    let goal_revision = s.obs().goals[0].revision;
    let request = RequestId::new("r");
    s.event(
        sid,
        AdapterEvent::ContinuationRequest {
            request,
            goal_revision,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Continuation { .. })) {
        Some(Request::Continuation {
            decision: ContinuationDecision::Continue { turn },
            ..
        }) => turn,
        other => panic!("not continued: {other:?}"),
    }
}

/// A goal's authority alone is not pinned to a human original: its
/// continuation is refused, while a fresh human question beside it asks,
/// on that question, which stays its parent whatever comes after.
#[test]
fn only_a_turn_with_its_own_human_original_asks_outside() {
    let mut s = sim(true);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "set a goal");
    let (turn, _) = s.start(&sid);
    let reply = op(
        &mut s,
        &sid,
        &turn,
        ControllerOp::GoalSet {
            objective: "write".into(),
        },
    );
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&sid, &turn, "set");
    let turn = continued(&mut s, &sid);
    let reply = op(&mut s, &sid, &turn, ask_c9());
    assert!(
        matches!(
            reply,
            ControllerReply::Refused {
                reason: ControllerRefusal::NoOriginal
            }
        ),
        "{reply:?}"
    );
    s.complete(&sid, &turn, "went on");
    let question = s.say("c1", "ask c9 now");
    let (turn, _) = s.start(&sid);
    let reply = op(&mut s, &sid, &turn, ask_c9());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&sid, &turn, "asked");
    s.say("c1", "another question");
    s.serve(&sid, "answered");
    assert_eq!(s.obs().consultations[0].original, Some(question));
}

/// Two engines' conversations that ask each other: the turn that serves
/// another session's request has no human original of its own, so it asks
/// no one, and the chain ends there across both entries.
#[test]
fn a_turn_that_serves_another_sessions_request_asks_no_one() {
    let mut s = sim(true);
    let sid = s.conversation("c1", "alpha");
    let author = Author::Session {
        id: "100:7".into(),
        name: None,
        request: "r1".into(),
        parent: None,
    };
    s.request_from("c1", "and you?", author);
    let (turn, _) = s.start(&sid);
    let reply = op(&mut s, &sid, &turn, ask_c9());
    assert!(
        matches!(
            reply,
            ControllerReply::Refused {
                reason: ControllerRefusal::NoOriginal
            }
        ),
        "{reply:?}"
    );
}

/// Past its deadline an outside consultation ends and says the other
/// engine still has it; after a Stop it says a later answer is not read.
#[test]
fn outside_the_deadline_tells_whether_it_is_still_asked() {
    for stopped in [false, true] {
        let mut s = sim(true);
        asked(&mut s);
        if stopped {
            let t = s.t();
            s.core.stop(t, &c("c1"), &common::human()).unwrap();
            s.drain();
        }
        s.advance(config().consultation_deadline_ms + 1);
        let obs = s.obs();
        assert!(matches!(
            obs.consultations[0].state,
            ConsultationState::Expired { .. }
        ));
        let told = if stopped {
            "No answer came before the Stop; a later one is not read."
        } else {
            "No answer yet. It is still asked; a later answer comes as a session result."
        };
        assert!(obs.originals.iter().any(|o| o.text == told), "{stopped}");
    }
}
