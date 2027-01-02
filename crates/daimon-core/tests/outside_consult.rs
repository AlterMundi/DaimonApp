//! #1728: with `outside_consult` a conversation may consult one this core
//! does not serve. The core opens the consultation and keeps its state; its
//! entry publishes the committed consultation to the Gateway. No
//! original is queued here. It must stand on the turn's own human original,
//! fixed when it opens.

mod common;

use std::sync::{Arc, Mutex};

use common::{Sim, c, caps, config};
use daimon_core::contract::{
    AdapterEvent, ContinuationDecision, ControllerOp, ControllerRefusal, ControllerReply, Request,
};
use daimon_core::engine::{HoldKind, Holding, HoldingSeen};
use daimon_core::ids::{RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{Author, CommissionState, ConsultScope, ConsultationState, Visibility};
use daimon_core::provenance::{Born, Provenance};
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
        project: None,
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

/// No human original is needed to ask outside (2026-12-19): it is asked
/// with none.
#[test]
fn outside_without_a_human_original() {
    let mut s = sim(true);
    s.conversation("c1", "alpha");
    let reply = by_token(&mut s, ask_c9());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    assert_eq!(s.obs().consultations[0].original, None);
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
            decision: ContinuationDecision::Continue { turn, .. },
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
    // A goal's continuation asks too (2026-12-19), with no human original.
    let reply = op(&mut s, &sid, &turn, ask_c9());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    assert_eq!(s.obs().consultations[0].original, None);
    s.complete(&sid, &turn, "went on");
    let question = s.say("c1", "ask c9 now");
    let (turn, _) = s.start(&sid);
    let reply = op(&mut s, &sid, &turn, ask_c9());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&sid, &turn, "asked");
    s.say("c1", "another question");
    s.serve(&sid, "answered");
    assert_eq!(s.obs().consultations[1].original, Some(question));
}

/// The turn that serves another session's request asks outside too
/// (2026-12-19), with no human original; the chain-length limit and the
/// loop brake still bound two conversations of different cores that ask each other.
#[test]
fn a_turn_that_serves_another_sessions_request_asks_outside() {
    let mut s = sim(true);
    let sid = s.conversation("c1", "alpha");
    let author = Author::Session {
        id: "100:7".into(),
        name: None,
        request: "r1".into(),
        parent: None,
        depth: 0,
        arbiter: false,
        words: None,
    };
    s.request_from("c1", "and you?", author);
    let (turn, _) = s.start(&sid);
    let reply = op(&mut s, &sid, &turn, ask_c9());
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    assert_eq!(s.obs().consultations[0].original, None);
}

/// Past its deadline an outside consultation ends, stopped or not, and
/// says the Gateway still has it unless a Stop withdrew it.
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
        // A Stop ended the chain; otherwise it is checked and stays open.
        let state = &obs.consultations[0].state;
        let expired = matches!(state, ConsultationState::Expired { .. });
        assert_eq!(expired, stopped, "{state:?}");
        let told = if stopped {
            "No answer yet. Unless a Stop withdrew it, it is still asked; a later answer comes as a session result."
        } else {
            "[core] Check 1 of 4 of commission"
        };
        let told = obs.originals.iter().any(|o| o.text.starts_with(told));
        assert!(told, "{stopped}");
    }
}

/// #1783 review: a request from another entry carries the sender's chain.
/// Its depth counts toward the chain-length limit, so five hops hold across
/// entries; an arbiter request is answered once, never forwarded.
#[test]
fn a_session_request_keeps_its_chain_depth_and_arbiter_scope() {
    let ask = |depth: u32, arbiter: bool| {
        let mut s = sim(true);
        let sid = s.conversation("c1", "alpha");
        let author = Author::Session {
            id: "100:7".into(),
            name: None,
            request: "r1".into(),
            parent: None,
            depth,
            arbiter,
            words: None,
        };
        s.request_from("c1", "and you?", author);
        let (turn, _) = s.start(&sid);
        op(&mut s, &sid, &turn, ask_c9())
    };
    let limit = config().consult_chain_limit;
    assert!(matches!(ask(limit - 2, false), ControllerReply::Ok { .. }));
    assert_eq!(
        ask(limit - 1, false),
        ControllerReply::Refused {
            reason: ControllerRefusal::ConsultationChainTooLong
        }
    );
    assert_eq!(
        ask(0, true),
        ControllerReply::Refused {
            reason: ControllerRefusal::OutOfScope
        }
    );
}

/// What the person wrote since the question comes with the return, and is no
/// reason of whoever answered: the list of what waits for them never quotes
/// it, as the notice did not.
#[test]
fn outside_a_later_message_of_the_person_is_never_the_reason_it_is_blocked() {
    let mut s = sim(true);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "ask c9");
    let (turn, _) = s.start(&sid);
    let mut ask = ask_c9();
    if let ControllerOp::Consult { visibility, .. } = &mut ask {
        *visibility = Visibility::Shared;
    }
    op(&mut s, &sid, &turn, ask);
    s.complete(&sid, &turn, "asked");
    s.say("c1", "words of another place");
    let id = s.obs().consultations[0].id.clone();
    let t = s.t();
    let blocked = CommissionState::Blocked;
    let told = Provenance::of(Born::Word { about: None }).tells("I need the key");
    s.core
        .receive_consultation_return(t, &id, &told, None, None, blocked)
        .unwrap();
    s.drain();
    let given = s.obs().originals;
    assert!(
        given
            .iter()
            .any(|o| o.text.contains("I need the key") && o.text.contains("another place")),
        "the return has it: {given:?}"
    );
    let waits = s.core.blocked_commissions(&c("c1"));
    assert!(waits[0].why.contains("I need the key"), "{waits:?}");
    assert!(!waits[0].why.contains("another place"), "{waits:?}");
}

/// #1998: whoever asks a conversation that is held reads why, since when and
/// what lifts it, in the answer to its request and in its check, and no more
/// once it is not. It gets no turn nor return for it.
#[test]
fn whoever_asks_one_that_is_held_is_told_so_until_it_is_not() {
    let note = |reply: ControllerReply| match reply {
        ControllerReply::Ok { note, .. } => note,
        other => panic!("{other:?}"),
    };
    let held = Holding {
        kind: HoldKind::LoopBrake,
        since: Timestamp(1_000),
        lifts: "It goes on after a person's message there.".into(),
        person: false,
        waiting: 27,
    };
    for (seen, tells) in [
        (
            HoldingSeen::Held {
                by: held.clone(),
                now_named: None,
            },
            "It is held by the loop brake since 1970-01-01T00:00:01Z. It goes on after a person's message there. ",
        ),
        (
            HoldingSeen::Held {
                by: held,
                now_named: Some("Garden".into()),
            },
            "#Garden, which has it, is held by the loop brake since ",
        ),
        (HoldingSeen::NotKnown, "Whether it is held is not known."),
    ] {
        let mut s = sim(true);
        let says = Arc::new(Mutex::new(seen.clone()));
        let asks = says.clone();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let seen_of = sent.clone();
        s.core.ask_holdings(Box::new(move |to, of| {
            assert_eq!(to, &c("c9"));
            seen_of.lock().unwrap().push(of.map(|c| c.to.clone()));
            asks.lock().unwrap().clone()
        }));
        let told = note(asked(&mut s)).expect("told as it asks");
        assert!(told.starts_with(tells), "{told}");
        if seen != HoldingSeen::NotKnown {
            assert!(
                told.ends_with(
                    "Asking does not lift it. Requests that waited there before this one: 27."
                ),
                "{told}"
            );
        }
        let sid = s.obs().conversations[0].session.clone().unwrap();
        let turn = s.obs().turns[0].id.clone();
        s.complete(&sid, &turn, "asked");
        let originals = s.obs().originals.len();
        s.advance(config().consultation_deadline_ms - 10_000);
        assert_eq!(
            s.obs().originals.len(),
            originals,
            "only its own check tells it"
        );
        let check = |s: &Sim, n: u32| {
            let start = format!("[core] Check {n} of 4 of commission");
            let all = s.obs().originals.into_iter();
            all.map(|o| o.text).find(|t| t.starts_with(&start))
        };
        s.advance(10_001);
        let first = check(&s, 1).expect("its check");
        assert!(
            first.contains("There is no word since ") && first.contains(tells),
            "{first}"
        );
        // By its name as it asks, and then of the request itself.
        assert_eq!(*sent.lock().unwrap(), [None, Some(c("c9"))]);
        *says.lock().unwrap() = HoldingSeen::Nothing;
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, "seen");
        s.advance(2 * config().consultation_deadline_ms + 1);
        let second = check(&s, 2).expect("its next check");
        assert!(!second.contains("held"), "{second}");
    }
}

/// A message handed over says both; one that waits to be sent says no hold.
#[test]
fn a_hold_is_told_beside_what_was_handed_over_and_not_of_what_was_not_sent() {
    for room in [true, false] {
        let config = CoreConfig {
            outside_consult: true,
            open_requests_limit: usize::from(room),
            ..config()
        };
        let mut s = Sim::with(config, Store::memory().unwrap(), caps());
        s.core.ask_holdings(Box::new(|_, _| HoldingSeen::NotKnown));
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "do this");
        let (turn, _) = s.start(&sid);
        let hand = ControllerOp::HandOver {
            to: c("c9"),
            message: None,
            scope: ConsultScope::Conversation,
            visibility: Visibility::Shared,
            project: None,
        };
        let ControllerReply::Ok {
            note: Some(note), ..
        } = op(&mut s, &sid, &turn, hand)
        else {
            panic!("not handed over")
        };
        assert_eq!(note.starts_with("Handed over to c9"), room, "{note}");
        assert_eq!(
            note.ends_with("Whether it is held is not known."),
            room,
            "{note}"
        );
    }
}
