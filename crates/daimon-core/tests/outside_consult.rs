//! #1728: with `outside_consult` a conversation may consult one this core
//! does not serve. The core opens the consultation and keeps its state; the
//! request itself is the other engine's to keep, so no original is queued
//! here. It must stand on a human original, and the depth an incoming
//! request carries counts against the chain bound.

mod common;

use common::{Sim, c, caps, config};
use daimon_core::contract::{
    AdapterEvent, ControllerOp, ControllerRefusal, ControllerReply, Request,
};
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{Author, ConsultScope, ConsultationState, Visibility};
use daimon_core::{CoreConfig, Store};

fn sim(outside: bool) -> Sim {
    let config = CoreConfig {
        outside_consult: outside,
        ..config()
    };
    Sim::with(config, Store::memory().unwrap(), caps())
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
    let mut s = sim(true);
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
}

#[test]
fn outside_only_on_a_human_original() {
    let mut s = sim(true);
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
}

/// The goal keeps the human original that set it; a later call stands on it.
fn with_goal(s: &mut Sim) -> SessionId {
    let sid = s.conversation("c1", "alpha");
    let set = s.say("c1", "set a goal");
    let (turn, _) = s.start(&sid);
    let reply = op(
        s,
        &sid,
        &turn,
        ControllerOp::GoalSet {
            objective: "write".into(),
        },
    );
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&sid, &turn, "set");
    assert_eq!(s.obs().goals[0].original, Some(set));
    sid
}

#[test]
fn a_goal_carries_the_human_original_that_set_it() {
    let mut s = sim(true);
    with_goal(&mut s);
    let reply = by_token(&mut s, ask_c9());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    assert_eq!(s.obs().consultations.len(), 1);
}

/// Two engines' conversations that ask each other: the depth the request
/// carries goes on counting here, and the bound holds across the two.
#[test]
fn the_depth_a_request_carries_meets_the_chain_bound() {
    let limit = config().consult_chain_limit;
    for (depth, open) in [(limit - 1, true), (limit, false)] {
        let mut s = sim(true);
        let sid = with_goal(&mut s);
        let author = Author::Session {
            id: "100:7".into(),
            name: None,
            request: "r1".into(),
            parent: None,
            depth,
        };
        s.request_from("c1", "and you?", author);
        // A request gives its turn no authority of its own; the session's
        // own capability, while that turn runs, stands on the goal.
        s.start(&sid);
        let reply = by_token(&mut s, ask_c9());
        if open {
            assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
            assert_eq!(s.obs().consultations[0].depth, depth);
        } else {
            assert!(
                matches!(
                    reply,
                    ControllerReply::Refused {
                        reason: ControllerRefusal::ConsultationChainTooLong,
                        ..
                    }
                ),
                "{reply:?}"
            );
        }
    }
}

/// After the deadline the asker is told once that the answer still comes;
/// it is not told that the consultation is over.
#[test]
fn outside_the_deadline_is_a_notice_not_an_end() {
    let mut s = sim(true);
    asked(&mut s);
    s.advance(config().consultation_deadline_ms + 1);
    let texts: Vec<String> = s.obs().originals.into_iter().map(|o| o.text).collect();
    assert!(
        texts
            .iter()
            .any(|t| t == "No answer yet. It still comes, as a session result."),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|t| t.contains("expired")), "{texts:?}");
}
