//! Property tests of the queue, original and turn state machines (§7.5):
//! arbitrary interleavings of submit, steer, interrupt, crash, restart and
//! lost outcome keep the invariants.

mod common;

use std::collections::BTreeMap;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, IdentityCheck, Request, SteerAck};
use daimon_core::ids::TurnId;
use daimon_core::model::{
    AttemptState, EvidenceKind, InterruptCause, RefusalReason, ResultPart, TurnResult,
};
use daimon_core::{CoreError, Store};
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum Op {
    Human,
    Module,
    Prepared,
    Accept,
    Outcome(u8),
    SteerAck(bool),
    Exit,
    Restart,
    Tick(u16),
    Stop,
    Resume,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => Just(Op::Human),
        1 => Just(Op::Module),
        3 => Just(Op::Prepared),
        2 => Just(Op::Accept),
        3 => (0u8..5).prop_map(Op::Outcome),
        2 => any::<bool>().prop_map(Op::SteerAck),
        1 => Just(Op::Exit),
        1 => Just(Op::Restart),
        2 => (0u16..3000).prop_map(Op::Tick),
        1 => Just(Op::Stop),
        1 => Just(Op::Resume),
    ]
}

fn live_turn(s: &Sim) -> Option<(TurnId, String)> {
    s.obs()
        .turns
        .into_iter()
        .find(|t| t.state == "preparing" || t.state == "running")
        .map(|t| (t.id, t.state))
}

fn result(kind: u8) -> TurnResult {
    match kind {
        0 | 1 => TurnResult::Completed {
            parts: vec![ResultPart {
                text: "ok".into(),
                audience: None,
            }],
            files: Vec::new(),
        },
        2 => TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
        3 => TurnResult::interrupted(InterruptCause::Requested),
        _ => TurnResult::Uncertain,
    }
}

fn check(s: &Sim, results: &mut BTreeMap<String, String>) -> Result<(), TestCaseError> {
    let o = s.obs();
    let live = o
        .turns
        .iter()
        .filter(|t| matches!(t.state.as_str(), "preparing" | "running" | "recovering"))
        .count();
    prop_assert!(live <= 1, "{live} live turns on one session");
    for v in &o.originals {
        let exposed = v
            .attempts
            .iter()
            .any(|a| a.evidence.iter().any(|e| e.kind == EvidenceKind::Exposed));
        if v.outcome == "uncertain" {
            prop_assert!(exposed, "{} uncertain without exposure", v.id);
        }
        if v.outcome == "retained_unsent" {
            prop_assert!(
                v.attempts.iter().all(|a| a.state == AttemptState::NotSent),
                "{} retained with a sent attempt",
                v.id
            );
        }
        prop_assert!(v.answers <= 1, "{} answered {} times", v.id, v.answers);
        let steer_live = v
            .attempts
            .iter()
            .filter(|a| {
                a.state == AttemptState::ExposedUnconfirmed || a.state == AttemptState::Pending
            })
            .count();
        prop_assert!(steer_live <= 1, "{} has {} open attempts", v.id, steer_live);
        let incorporated = v
            .attempts
            .iter()
            .filter(|a| a.state == AttemptState::Incorporated)
            .count();
        prop_assert!(
            incorporated <= 1,
            "{} incorporated {} times",
            v.id,
            incorporated
        );
        if let Some(pos) = v
            .attempts
            .iter()
            .position(|a| a.state == AttemptState::ExposedUnconfirmed)
        {
            prop_assert!(
                pos + 1 == v.attempts.len(),
                "{} replayed after an unconfirmed exposure",
                v.id
            );
        }
    }
    for t in &o.turns {
        if let Some(r) = &t.result {
            let r = format!("{r:?}");
            let prev = results.entry(t.id.0.clone()).or_insert_with(|| r.clone());
            prop_assert_eq!(&*prev, &r, "turn {} result changed", t.id);
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 160, .. ProptestConfig::default() })]

    #[test]
    fn interleavings_keep_the_invariants(ops in prop::collection::vec(op(), 1..45)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        let mut results = BTreeMap::new();
        let mut received = Vec::new();
        for op in ops {
            match op {
                Op::Human => received.push(s.say("c1", "h")),
                Op::Module => received.push(s.module("c1", "m")),
                Op::Prepared => {
                    if let Some((turn, inputs)) = s.take_prepare(&sid) {
                        let _ = inputs;
                        s.event(&sid, AdapterEvent::Prepared { turn });
                        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }));
                    }
                }
                Op::Accept => {
                    let o = s.obs();
                    if let Some(a) = o.originals.iter().flat_map(|v| v.attempts.iter()).find(|a| a.state == AttemptState::ExposedUnconfirmed) {
                        s.event(&sid, AdapterEvent::Accepted { turn: a.turn.clone(), attempt: a.id.clone() });
                    }
                }
                Op::Outcome(k) => {
                    if let Some((turn, _)) = live_turn(&s) {
                        s.outcome(&sid, &turn, result(k));
                    }
                }
                Op::SteerAck(yes) => {
                    if let Some(Request::Steer { input, .. }) = s.take_request(&sid, |r| matches!(r, Request::Steer { .. })) {
                        let ack = if yes { SteerAck::Incorporated } else { SteerAck::Declined };
                        s.event(&sid, AdapterEvent::Steered { attempt: input.attempt, ack, unread: false });
                    }
                }
                Op::Exit => {
                    s.exit(&sid);
                    s.boot(&sid);
                }
                Op::Restart => {
                    let now = s.now + 10;
                    drop(s);
                    s = Sim::reopen(&path, config(), caps(), now);
                    s.boot(&sid);
                }
                Op::Tick(ms) => s.advance(u64::from(ms)),
                Op::Stop => {
                    let t = s.t();
                    s.core.stop(t, &c("c1"), &human()).unwrap();
                    s.drain();
                }
                Op::Resume => {
                    let t = s.t();
                    let stopping = s.obs().conversations[0].stop_state.as_deref() == Some("stopping");
                    let resumed = s.core.resume(t, &c("c1"));
                    prop_assert!(match &resumed {
                        Ok(()) => !stopping,
                        Err(e) => stopping && matches!(e, CoreError::StillStopping(..)),
                    }, "{resumed:?}, stopping: {stopping}");
                    s.drain();
                }
            }
            check(&s, &mut results)?;
        }
        // Whatever happened, the conversation goes on by itself: the next
        // worker confirms a stop.
        s.exit(&sid);
        s.boot(&sid);
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
        s.drain();
        let serve = |s: &mut Sim| {
            s.sent.clear();
            s.exit(&sid);
            s.boot(&sid);
            s.advance(2_000);
            if let Some((turn, _)) = s.take_prepare(&sid) {
                s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
                s.outcome(&sid, &turn, result(0));
            }
        };
        (0..6).for_each(|_| serve(&mut s));
        let last = s.say("c1", "still there?");
        serve(&mut s);
        prop_assert_eq!(s.outcome_of(&last), "settled");
        // No original is ever lost.
        let o = s.obs();
        for id in &received {
            prop_assert!(o.originals.iter().any(|v| &v.id == id), "{} lost", id);
        }
        let _ = IdentityCheck::Attestation { identity: String::new() };
    }
}
