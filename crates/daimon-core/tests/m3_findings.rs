//! Core regressions found by the production adapters (M3). The reference
//! adapter's timing never produced them; the native fixtures did.

mod common;

use common::{Sim, c};
use daimon_core::contract::{AdapterEvent, ControllerOp, Request, SteerAck};
use daimon_core::ids::RequestId;
use daimon_core::model::{ConsultScope, Visibility};

/// F14: a consultation that returns before the turn that opened it ends.
/// That turn's text ("consulting...") is not the answer; the human original
/// is answered once, by the turn that covers the return.
#[test]
fn f14_consultation_returning_before_its_turn_ends() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let arb = s.conversation_as("arbiter", "alpha", true);
    let t = s.t();
    s.core
        .set_reachable(t, &c("c1"), vec![c("arbiter")])
        .unwrap();
    let ask = s.say("c1", "is this fair?");
    let (t0, _) = s.start(&sid);
    s.event(
        &sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("call-1"),
            turn: Some(t0.clone()),
            op: ControllerOp::Consult {
                to: c("arbiter"),
                question: "is this fair?".into(),
                scope: ConsultScope::Arbiter,
                visibility: Visibility::Private,
            },
        },
    );
    // The arbiter answers while the asking turn still runs.
    let (ta, _) = s.start(&arb);
    s.complete(&arb, &ta, "fair");
    // The return may be offered to the running turn: decline it.
    while let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    {
        s.event(
            &sid,
            AdapterEvent::Steered {
                attempt: input.attempt,
                ack: SteerAck::Declined,
            },
        );
    }
    s.complete(&sid, &t0, "consulting; I will answer when it returns");
    assert_eq!(
        s.original(&ask).answers,
        0,
        "the consulting text answered the human"
    );
    let (t1, inputs) = s.start(&sid);
    assert!(!inputs.is_empty());
    s.complete(&sid, &t1, "it is fair");
    assert_eq!(s.original(&ask).answers, 1);
}

/// F8: the failure of an older relocation never cancels a newer one
/// (contract 1.1 names the refused workspace).
#[test]
fn f8_older_relocation_failure_keeps_the_newer() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core.relocate(t, &c("c1"), "/w/a".into()).unwrap();
    let t = s.t();
    s.core.relocate(t, &c("c1"), "/w/b".into()).unwrap();
    s.drain();
    s.event(
        &sid,
        AdapterEvent::RelocateFailed {
            reason: "refused".into(),
            workspace: Some("/w/a".into()),
        },
    );
    assert_eq!(
        s.obs().conversations[0].relocating_to.as_deref(),
        Some("/w/b")
    );
    s.event(
        &sid,
        AdapterEvent::Relocated {
            workspace: "/w/b".into(),
        },
    );
    assert_eq!(s.obs().conversations[0].workspace, "/w/b");
}

/// F14/J16: a human correction that arrives after the consulted side
/// answered, while the consulting turn still runs, is not steered into
/// that turn; it is answered once, with the return.
#[test]
fn f14_correction_waits_for_the_return() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let arb = s.conversation_as("arbiter", "alpha", true);
    let t = s.t();
    s.core
        .set_reachable(t, &c("c1"), vec![c("arbiter")])
        .unwrap();
    let ask = s.say("c1", "is this fair?");
    let (t0, _) = s.start(&sid);
    s.event(
        &sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("call-1"),
            turn: Some(t0.clone()),
            op: ControllerOp::Consult {
                to: c("arbiter"),
                question: "is this fair?".into(),
                scope: ConsultScope::Arbiter,
                visibility: Visibility::Private,
            },
        },
    );
    let (ta, _) = s.start(&arb);
    s.complete(&arb, &ta, "fair");
    let correction = s.say("c1", "correction: 60/40");
    assert!(
        s.take_request(
            &sid,
            |r| matches!(r, Request::Steer { input, .. } if input.original == correction)
        )
        .is_none(),
        "the correction was steered into the consulting turn"
    );
    s.complete(&sid, &t0, "consulting");
    let mut answered_by = Vec::new();
    while let Some((t, inputs)) = s.take_prepare(&sid) {
        let covers: Vec<_> = inputs.iter().map(|i| i.original.clone()).collect();
        s.event(&sid, AdapterEvent::Prepared { turn: t.clone() });
        s.drain();
        s.complete(&sid, &t, "answer");
        answered_by.push(covers);
    }
    assert_eq!(s.original(&ask).answers, 1);
    assert_eq!(s.original(&correction).answers, 1);
}

/// J2 `expired_permits` / F11: a refused identity binding fences the
/// sessions served as that embodiment; a renewed binding lifts the fence
/// and the original kept meanwhile is served.
#[test]
fn f11_renewed_binding_serves_again() {
    let mut config = common::config();
    config.require_binding = true;
    let mut s = Sim::with(
        config,
        daimon_core::Store::memory().unwrap(),
        common::caps(),
    );
    let e = daimon_core::model::Embodiment {
        being: "b".into(),
        embodiment: "e".into(),
    };
    let t = s.t();
    s.core.record_binding(t, &e, true).unwrap();
    s.drain();
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core.record_binding(t, &e, false).unwrap();
    s.drain();
    let id = s.say("c1", "while refused");
    assert!(
        s.take_prepare(&sid).is_none(),
        "served while the identity was refused"
    );
    let t = s.t();
    s.core.record_binding(t, &e, true).unwrap();
    s.drain();
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "served");
    assert_eq!(s.original(&id).answers, 1);
}
