//! One test per core invariant (§4) and per continuity item the core can
//! check in code (C1-C12; §7.5).

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, ContinuationDecision, ContinuationRefusal, ControllerOp, ControllerReply,
    RecoveredTurn, Request, SteerAck,
};
use daimon_core::ids::{HarnessName, RequestId, Timestamp};
use daimon_core::model::{
    AttemptState, ConsultScope, DeliveryKind, EvidenceKind, GoalStatus, HoldScope, ResultPart,
    TurnResult, Visibility,
};
use daimon_core::{CoreConfig, Store};

/// Exposure is durable before `commit` is sent: a store reopened at that
/// instant shows the attempt exposed, so a crash cannot replay it as unsent.
#[test]
fn exposure_recorded_before_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "hello");
    let (turn, _) = s.take_prepare(&sid).unwrap();
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_some()
    );
    drop(s);
    let s = Sim::reopen(&path, config(), caps(), 100_000);
    let o = s.original(&id);
    assert_eq!(o.attempts[0].state, AttemptState::ExposedUnconfirmed);
}

/// An outcome is written once: a second outcome for a turn changes nothing.
#[test]
fn outcome_written_once() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "hello");
    let turn = s.serve(&sid, "first");
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    s.complete(&sid, &turn, "second");
    assert_eq!(s.original(&id).answers, 1);
    let t = s.obs().turns.into_iter().find(|t| t.id == turn).unwrap();
    assert!(
        matches!(t.result, Some(TurnResult::Completed { parts, .. }) if parts[0].text == "first")
    );
}

/// At most one turn per session; human originals go ahead of module work.
#[test]
fn one_turn_per_session_and_humans_first() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.caps.insert(
        sid.clone(),
        daimon_core::contract::Capabilities {
            steer: false,
            ..caps()
        },
    );
    s.exit(&sid);
    s.boot(&sid);
    let m = s.module("c1", "module work");
    let (t0, inputs) = s.start(&sid);
    assert_eq!(inputs[0].original, m);
    let m2 = s.module("c1", "more module work");
    let h = s.say("c1", "human");
    assert!(
        s.take_prepare(&sid).is_none(),
        "a second turn started on the session"
    );
    s.complete(&sid, &t0, "ok");
    let (_, inputs) = s.take_prepare(&sid).unwrap();
    assert_eq!(
        inputs
            .iter()
            .map(|i| i.original.clone())
            .collect::<Vec<_>>(),
        vec![h]
    );
    let _ = m2;
}

/// The same attempt states for steer as for submit, and a late
/// acknowledgement adds evidence to the same attempt (B2).
#[test]
fn steer_attempt_states_and_late_ack() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    let (turn, _) = s.start(&sid);
    let steer = s.say("c1", "steer me");
    let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("no steer");
    };
    assert_eq!(
        s.original(&steer).attempts[0].state,
        AttemptState::ExposedUnconfirmed
    );
    drop(s);
    // Restart: the adapter reports the turn finished and the steer incorporated.
    let mut s = Sim::reopen(&path, config(), caps(), 100_000);
    let descriptor_caps = caps();
    s.caps.insert(sid.clone(), descriptor_caps);
    s.event(
        &sid,
        AdapterEvent::Descriptor {
            descriptor: daimon_core::contract::Descriptor {
                contract: daimon_core::contract::CONTRACT_VERSION,
                harness: "alpha".into(),
                version: "v1".into(),
                profile: "sim".into(),
                capabilities: caps(),
            },
        },
    );
    let open = s
        .take_request(&sid, |r| matches!(r, Request::Open { .. }))
        .unwrap();
    assert!(matches!(&open, Request::Open { recovering, .. } if recovering.contains(&turn)));
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session: "n".into(),
            identity: daimon_core::contract::IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: vec![RecoveredTurn {
                turn: turn.clone(),
                attempts: vec![(input.attempt.clone(), SteerAck::Incorporated)],
                outcome: Some(TurnResult::Completed {
                    parts: vec![ResultPart {
                        text: "both".into(),
                        audience: None,
                    }],
                    files: Vec::new(),
                }),
                stopped_early: None,
                given: None,
            }],
        },
    );
    let o = s.original(&steer);
    assert_eq!(o.attempts.len(), 1, "a new attempt was opened");
    assert_eq!(o.attempts[0].state, AttemptState::Incorporated);
    assert!(
        o.attempts[0]
            .evidence
            .iter()
            .any(|e| e.kind == EvidenceKind::LateAcknowledged)
    );
    assert_eq!(o.answers, 1);
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "re-offered after restart"
    );
}

/// A declined steer stays queued and goes into the next turn.
#[test]
fn declined_steer_stays_queued() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    let (turn, _) = s.start(&sid);
    let steer = s.say("c1", "later");
    let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!()
    };
    s.event(
        &sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Declined,
            unread: false,
        },
    );
    assert_eq!(s.outcome_of(&steer), "queued");
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "re-offered to the same turn"
    );
    s.complete(&sid, &turn, "first");
    s.serve(&sid, "second");
    assert_eq!(s.outcome_of(&steer), "settled");
}

/// The pre-continuation check (B4): stale revision, pause, a pending human
/// original and a hold each refuse; the pause is durable across restart.
#[test]
fn continuation_check_and_durable_pause() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    // A turn just served: its stop hook asks for the goal's continuation
    // (on an idle conversation the core would start its own at once).
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    let ask = |s: &mut Sim, rev: u64| -> ContinuationDecision {
        s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request: RequestId::new("r"),
                goal_revision: rev,
            },
        );
        match s.take_request(&sid, |r| matches!(r, Request::Continuation { .. })) {
            Some(Request::Continuation { decision, .. }) => decision,
            _ => panic!("no decision"),
        }
    };
    assert_eq!(
        ask(&mut s, goal.revision + 7),
        ContinuationDecision::Refuse {
            reason: ContinuationRefusal::StaleRevision
        }
    );
    let h = s.say("c1", "human first");
    // The human original is being prepared; a continuation now is refused.
    assert_eq!(
        ask(&mut s, goal.revision),
        ContinuationDecision::Refuse {
            reason: ContinuationRefusal::PendingHumanOriginal
        }
    );
    s.serve(&sid, "answered");
    assert_eq!(s.outcome_of(&h), "settled");
    let t = s.t();
    let hold = s
        .core
        .place_hold(
            t,
            &HoldScope::Conversation { id: c("c1") },
            "m".into(),
            "maint".into(),
            60_000,
            false,
        )
        .unwrap();
    assert_eq!(
        ask(&mut s, goal.revision),
        ContinuationDecision::Refuse {
            reason: ContinuationRefusal::Held
        }
    );
    let t = s.t();
    s.core.release_hold(t, &hold).unwrap();
    assert!(matches!(
        ask(&mut s, goal.revision),
        ContinuationDecision::Continue { .. }
    ));
    let cont = s.obs().turns.into_iter().find(|t| t.continuation).unwrap();
    s.complete(&sid, &cont.id, "continued");
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    let paused_rev = s.obs().goals[0].revision;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), 1_000_000);
    s.boot(&sid);
    assert_eq!(
        s.obs().goals[0].status,
        GoalStatus::Paused,
        "the pause did not survive restart"
    );
    s.advance(10 * 60 * 1000); // every lease expires
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r2"),
            goal_revision: paused_rev,
        },
    );
    let Some(Request::Continuation { decision, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
    else {
        panic!()
    };
    assert_eq!(
        decision,
        ContinuationDecision::Refuse {
            reason: ContinuationRefusal::NotActive
        }
    );
}

/// C4: a lost acknowledgement of the last published part leaves that
/// delivery uncertain, not the turn; the conversation keeps admitting.
#[test]
fn delivery_is_separate_from_result() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "long answer");
    let (turn, _) = s.start(&sid);
    s.outcome(
        &sid,
        &turn,
        TurnResult::Completed {
            parts: vec![
                ResultPart {
                    text: "1".into(),
                    audience: None,
                },
                ResultPart {
                    text: "2".into(),
                    audience: None,
                },
            ],
            files: Vec::new(),
        },
    );
    let ds = s
        .core
        .pending_deliveries(daimon_core::model::Surface::Telegram);
    assert_eq!(ds.len(), 2);
    let t = s.t();
    s.core.delivery_sending(t, &ds[0].id).unwrap();
    s.core
        .delivery_published(t, &ds[0].id, Some("1".into()))
        .unwrap();
    s.core.delivery_sending(t, &ds[1].id).unwrap();
    drop(s); // the acknowledgement of the last part is lost with the process
    let mut s = Sim::reopen(&path, config(), caps(), 100_000);
    s.boot(&sid);
    let o = s.obs();
    let last = o.deliveries.iter().find(|d| d.id == ds[1].id).unwrap();
    assert!(matches!(
        last.state,
        daimon_core::model::DeliveryState::Uncertain { .. }
    ));
    assert!(
        matches!(o.turns[0].result, Some(TurnResult::Completed { .. })),
        "the turn was relabeled"
    );
    assert_eq!(s.outcome_of(&id), "settled");
    assert!(
        s.core
            .pending_deliveries(daimon_core::model::Surface::Telegram)
            .is_empty(),
        "resent automatically"
    );
    let next = s.say("c1", "still admitted");
    s.serve(&sid, "yes");
    assert_eq!(s.outcome_of(&next), "settled");
}

/// B3 and review M2-5: a consultation carries a reference to the human
/// original and only that obligation waits for it. While the arbiter works,
/// a correction is incorporated into the running work, another human
/// original progresses, and the late return answers the consulted original
/// once, at its place. An arbiter answers once and cannot forward.
#[test]
fn consultation_has_one_owner() {
    let mut s = Sim::new();
    let owner = s.conversation("c1", "alpha");
    let arbiter = s.conversation_as("arb", "beta", true);
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("arb")]).unwrap();
    let h = s.say("c1", "is it fair?");
    let (turn, _) = s.start(&owner);
    s.event(
        &owner,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                to: c("arb"),
                question: "fair?".into(),
                scope: ConsultScope::Arbiter,
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    assert!(matches!(
        s.take_request(&owner, |r| matches!(r, Request::Controller { .. })),
        Some(Request::Controller {
            reply: ControllerReply::Ok { .. },
            ..
        })
    ));
    // A correction while the turn still runs is steered into it.
    let correction = s.say("c1", "correction");
    let Some(Request::Steer { input, .. }) =
        s.take_request(&owner, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("the correction was not offered to the running work");
    };
    s.event(
        &owner,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
    s.complete(&owner, &turn, "asking the arbiter");
    assert_eq!(
        s.outcome_of(&correction),
        "settled",
        "the correction waited for the arbiter"
    );
    assert_eq!(
        s.outcome_of(&h),
        "in_flight",
        "the consulted original was answered before the return"
    );
    // Another human original progresses while the consultation is open.
    let other = s.say("c1", "something else");
    s.serve(&owner, "about something else");
    assert_eq!(s.outcome_of(&other), "settled");
    let (at, _) = s.start(&arbiter);
    s.event(
        &arbiter,
        AdapterEvent::ControllerCall {
            call: RequestId::new("f"),
            turn: Some(at.clone()),
            op: ControllerOp::Consult {
                to: c("c1"),
                question: "x".into(),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    assert!(matches!(
        s.take_request(&arbiter, |r| matches!(r, Request::Controller { .. })),
        Some(Request::Controller {
            reply: ControllerReply::Refused { .. },
            ..
        })
    ));
    s.complete(&arbiter, &at, "it is fair");
    let (ft, inputs) = s.start(&owner);
    assert_eq!(inputs.len(), 1, "only the return");
    s.complete(&owner, &ft, "final answer");
    let o = s.obs();
    let finals: Vec<_> = o
        .deliveries
        .iter()
        .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&h))
        .collect();
    assert_eq!(finals.len(), 1);
    assert_eq!(finals[0].text, "final answer");
    assert_eq!(
        finals[0].destination.message.as_deref(),
        Some("m1"),
        "not at the promised place"
    );
    for id in [&h, &correction, &other] {
        assert_eq!(
            o.originals.iter().find(|x| &x.id == id).unwrap().answers,
            1,
            "{id}"
        );
    }
    assert!(
        o.deliveries
            .iter()
            .any(|d| d.kind == DeliveryKind::Progress && d.covers.contains(&h)),
        "interim text not marked progress"
    );
}

/// C3, C5: a harness change opens a seeded new session at a new revision,
/// archives the old one, and keeps the goal's objective and authorship.
#[test]
fn harness_change_keeps_continuity() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    // A turn just served: its stop hook asks for the goal's continuation
    // (on an idle conversation the core would start its own at once).
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "the objective".into(), human())
        .unwrap();
    let t = s.t();
    let new = s
        .core
        .select_harness(t, &c("c1"), HarnessName::new("beta"), Some(human()), None)
        .unwrap();
    s.drain();
    let open = {
        s.boot(&new);
        s.obs()
    };
    assert_eq!(open.conversations[0].revision, 2);
    assert_eq!(open.goals[0].objective, "the objective");
    assert_eq!(open.goals[0].session, new);
    assert_eq!(open.goals[0].updated_by, human());
}

/// The seed a session was opened with (its `open` request).
fn opened_seed(s: &Sim, sid: &daimon_core::ids::SessionId) -> Option<String> {
    s.seeds.iter().find(|(at, _)| at == sid)?.1.clone()
}

/// The seed of the session that follows names where the harness keeps the
/// archived session's transcript, as its adapter told it, so that earlier
/// work can be read.
#[test]
fn a_renewal_seed_names_the_archived_transcript() {
    let mut s = Sim::new();
    let old = s.conversation("c1", "alpha");
    s.event(
        &old,
        daimon_core::contract::AdapterEvent::Transcript {
            path: "/state/alpha/native.jsonl".into(),
        },
    );
    let operator = daimon_core::model::Author::Module {
        name: "operator".into(),
    };
    // The previous worker is seen to end first (as `Host::renew_session`
    // does).
    s.exit(&old);
    let t = s.t();
    let new = s
        .core
        .renew_session(t, &c("c1"), operator, "refused thread".into(), None)
        .unwrap();
    s.drain();
    s.boot(&new);
    assert_eq!(
        opened_seed(&s, &new).unwrap(),
        format!(
            "Continuity seed: this conversation continues from native session native-{old} of alpha (archived read-only). What was said there is read with the `history` tool of the daimon server, when earlier work of this conversation is needed."
        )
    );
}

/// C3, C5: a session renewal on the same harness (a native thread the
/// provider no longer takes) opens a new session at a new revision, seeded
/// as a harness change is, archives the old one, keeps the goal and the
/// queue, is journaled with its author and reason, and tells the human.
#[test]
fn session_renewal_keeps_continuity_on_the_same_harness() {
    let mut s = Sim::new();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "before the renewal");
    s.serve(&old, "first answer");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "the objective".into(), human())
        .unwrap();
    // A paused goal moves, paused (an active one is carried across with its
    // next continuation: session_change.rs).
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    let operator = daimon_core::model::Author::Module {
        name: "operator".into(),
    };
    // The previous worker is seen to end first (as `Host::renew_session`
    // does).
    s.exit(&old);
    let t = s.t();
    let new = s
        .core
        .renew_session(t, &c("c1"), operator.clone(), "refused thread".into(), None)
        .unwrap();
    s.drain();
    assert_ne!(new, old);
    assert!(s.ended.contains(&old), "the old worker was not ended");
    assert_eq!(
        s.started.last().unwrap(),
        &(new.clone(), HarnessName::new("alpha")),
        "not the same harness"
    );
    s.boot(&new);
    let seed = opened_seed(&s, &new).unwrap();
    assert_eq!(
        seed,
        format!(
            "Continuity seed: this conversation continues from native session native-{old} of alpha (archived read-only). What was said there is read with the `history` tool of the daimon server, when earlier work of this conversation is needed."
        )
    );
    let o = s.obs();
    let conv = &o.conversations[0];
    assert_eq!(
        (
            conv.revision,
            conv.session.as_ref(),
            conv.harness.as_deref()
        ),
        (2, Some(&new), Some("alpha"))
    );
    assert_eq!(o.goals[0].objective, "the objective");
    assert_eq!(o.goals[0].session, new);
    assert!(
        o.deliveries
            .iter()
            .any(|d| d.text.starts_with("Session renewed") && d.text.ends_with("refused thread")),
        "the human was not told"
    );
    let renewed: Vec<_> = s
        .core
        .store()
        .events_after(0, 10_000)
        .unwrap()
        .into_iter()
        .filter_map(|(_, e)| match e.kind {
            daimon_core::events::EventKind::SessionRenewed {
                previous,
                session,
                by,
                reason,
                ..
            } => Some((previous, session, by, reason)),
            _ => None,
        })
        .collect();
    assert_eq!(
        renewed,
        [(
            old.clone(),
            new.clone(),
            operator,
            "refused thread".to_string()
        )]
    );
    // The conversation goes on in the new session, never in the old one.
    let id = s.say("c1", "after the renewal");
    assert!(s.take_prepare(&old).is_none());
    s.serve(&new, "answered");
    assert_eq!(s.outcome_of(&id), "settled");
    // A given seed replaces the continuity seed.
    s.exit(&new);
    let t = s.t();
    let third = s
        .core
        .renew_session(
            t,
            &c("c1"),
            human(),
            "again".into(),
            Some("Own seed.".into()),
        )
        .unwrap();
    s.drain();
    s.boot(&third);
    assert_eq!(opened_seed(&s, &third).as_deref(), Some("Own seed."));
}

/// A session renewal needs the conversation at rest and a reason: refused
/// while a turn runs or a stop is still settling, and without a session.
#[test]
fn session_renewal_is_refused_unless_at_rest() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let renew = |s: &mut Sim, reason: &str| {
        let t = s.t();
        s.core
            .renew_session(t, &c("c1"), human(), reason.into(), None)
    };
    assert!(matches!(
        renew(&mut s, "  "),
        Err(daimon_core::CoreError::Rejected(_))
    ));
    s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    assert!(matches!(
        renew(&mut s, "busy"),
        Err(daimon_core::CoreError::Busy(_))
    ));
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(matches!(
        renew(&mut s, "stopping"),
        Err(daimon_core::CoreError::StillStopping(..) | daimon_core::CoreError::Busy(_))
    ));
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(daimon_core::model::InterruptCause::Requested),
    );
    let o = s.obs();
    assert_eq!(
        (
            o.conversations[0].revision,
            o.conversations[0].session.as_ref()
        ),
        (1, Some(&sid))
    );
    // Once at rest (the stop confirmed) and its worker seen to end, it
    // renews.
    s.exit(&sid);
    let new = renew(&mut s, "now at rest").unwrap();
    assert_ne!(new, sid);
    let t = s.t();
    s.core
        .create_conversation(
            t,
            daimon_core::engine::NewConversation {
                id: c("bare"),
                owner: "test".into(),
                participants: Vec::new(),
                workspace: "/w/bare".into(),
                embodiment: daimon_core::model::Embodiment {
                    being: "b".into(),
                    embodiment: "e".into(),
                },
                arbiter: false,
            },
        )
        .unwrap();
    let t = s.t();
    assert!(matches!(
        s.core
            .renew_session(t, &c("bare"), human(), "none".into(), None),
        Err(daimon_core::CoreError::NoHarness(_))
    ));
}

/// The attributed harness switch of a bound conversation (operator-driven,
/// and back): every switch opens a seeded new session of the target harness
/// at a new revision, archives the old one read-only (its worker ended, it
/// gets nothing more), moves the goal, tells the human and is journaled with
/// the archived session, its author and its reason. Switching back opens
/// another new session: the archived one is never reopened.
#[test]
fn harness_switch_is_attributed_and_switches_back_to_a_new_session() {
    let mut s = Sim::new();
    let first = s.conversation("c1", "alpha");
    s.say("c1", "before the switch");
    s.serve(&first, "first answer");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "the objective".into(), human())
        .unwrap();
    // A paused goal moves, paused (an active one is carried across with its
    // next continuation: session_change.rs).
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    let operator = daimon_core::model::Author::Module {
        name: "operator".into(),
    };
    let switch = |s: &mut Sim, to: &str, reason: &str, seed: Option<String>| {
        // The previous worker is seen to end first (as `Host::switch_harness`
        // does).
        let current = s.obs().conversations[0].session.clone().unwrap();
        s.exit(&current);
        let t = s.t();
        let sid = s
            .core
            .switch_harness(
                t,
                &c("c1"),
                HarnessName::new(to),
                operator.clone(),
                reason.into(),
                seed,
                Vec::new(),
            )
            .unwrap();
        s.drain();
        sid
    };
    let second = switch(&mut s, "beta", "alpha's quota is exhausted", None);
    assert!(s.ended.contains(&first), "the old worker was not ended");
    assert_eq!(
        s.started.last().unwrap(),
        &(second.clone(), HarnessName::new("beta"))
    );
    s.boot(&second);
    assert_eq!(
        opened_seed(&s, &second).unwrap(),
        format!(
            "Continuity seed: this conversation continues from native session native-{first} of alpha (archived read-only). What was said there is read with the `history` tool of the daimon server, when earlier work of this conversation is needed."
        )
    );
    let o = s.obs();
    let conv = &o.conversations[0];
    assert_eq!(
        (
            conv.revision,
            conv.session.as_ref(),
            conv.harness.as_deref()
        ),
        (2, Some(&second), Some("beta"))
    );
    assert_eq!(o.goals[0].objective, "the objective");
    assert_eq!(o.goals[0].session, second);
    assert_eq!(o.goals[0].updated_by, human());
    assert!(
        o.deliveries.iter().any(
            |d| d.text.starts_with("Harness switched from alpha to beta")
                && d.text.ends_with("alpha's quota is exhausted")
        ),
        "the human was not told"
    );
    let id = s.say("c1", "on beta");
    assert!(
        s.take_prepare(&first).is_none(),
        "the archived session got work"
    );
    s.serve(&second, "answered on beta");
    assert_eq!(s.outcome_of(&id), "settled");

    // Back: a third session on alpha, never the archived first one, with
    // the handoff it is given (the return keeps its seed too).
    let handback = "the handoff back to alpha".to_string();
    let third = switch(&mut s, "alpha", "the quota is back", Some(handback.clone()));
    assert!(s.ended.contains(&second));
    assert_ne!(third, first);
    assert_eq!(
        s.started.last().unwrap(),
        &(third.clone(), HarnessName::new("alpha"))
    );
    s.boot(&third);
    assert_eq!(opened_seed(&s, &third), Some(handback));
    let o = s.obs();
    assert_eq!(
        (
            o.conversations[0].revision,
            o.conversations[0].harness.as_deref()
        ),
        (3, Some("alpha"))
    );
    assert_eq!(
        o.goals[0].status,
        daimon_core::model::GoalStatus::Paused,
        "the goal stays paused"
    );
    assert_eq!(o.goals[0].session, third);
    let id = s.say("c1", "back on alpha");
    assert!(s.take_prepare(&first).is_none());
    assert!(s.take_prepare(&second).is_none());
    s.serve(&third, "answered on alpha");
    assert_eq!(s.outcome_of(&id), "settled");

    let switched: Vec<_> = s
        .core
        .store()
        .events_after(0, 10_000)
        .unwrap()
        .into_iter()
        .filter_map(|(_, e)| match e.kind {
            daimon_core::events::EventKind::HarnessSelected {
                previous: Some(previous),
                session,
                by,
                reason,
                ..
            } => Some((previous, session, by, reason)),
            _ => None,
        })
        .collect();
    assert_eq!(
        switched,
        [
            (
                first.clone(),
                second.clone(),
                Some(operator.clone()),
                Some("alpha's quota is exhausted".to_string())
            ),
            (
                second,
                third,
                Some(operator),
                Some("the quota is back".to_string())
            ),
        ]
    );
}

/// Nothing of the queue is lost or stuck on the archived session when a
/// harness is switched (the previous harness out of quota): a human message
/// still queued and a request from another conversation still queued are
/// offered to the new session; a message the previous harness refused for
/// its quota (kept until a reset days away) is offered at once; one of
/// unknown outcome is offered only when the decider names it
/// (`send_again`). Each is offered exactly once, never to the archived
/// session, and the reset passing later offers nothing again. Switching back
/// opens yet another new session, never resuming an archived native one,
/// with nothing queued against an archived session.
#[test]
fn harness_switch_carries_the_queue_exactly_once_and_back() {
    let mut s = Sim::new();
    let first = s.conversation("c1", "alpha");
    // Refused before work for quota: kept until a reset four days away.
    let refused = s.say("c1", "refused for quota");
    let (turn, _) = s.take_prepare(&first).unwrap();
    let reset = Timestamp(s.now + 4 * 24 * 3_600_000);
    s.outcome(
        &first,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: daimon_core::model::RefusalReason::Quota,
            reset: Some(reset),
        },
    );
    assert_eq!(s.outcome_of(&refused), "retained_unsent");
    // Exposed, and the worker died under it: of unknown outcome.
    let unknown = s.say("c1", "exposed, outcome unknown");
    let _ = s.start(&first);
    s.exit(&first);
    // Known only once another worker opened; that one goes away too.
    s.boot(&first);
    s.exit(&first);
    let phase = s.outcome_of(&unknown);
    assert!(
        ["uncertain", "reconciliation"].contains(&phase.as_str()),
        "{phase}"
    );
    // Arrive while no worker serves the session: queued.
    let queued = s.say("c1", "queued human message");
    let request = s.session_request("c1", "a request from another topic");
    assert_eq!(s.outcome_of(&queued), "queued");
    assert_eq!(s.outcome_of(&request), "queued");
    let settled_one = {
        let o = s.obs();
        o.originals
            .iter()
            .find(|o| o.outcome == "settled")
            .map(|o| o.id.clone())
    };
    let switch = |s: &mut Sim, to: &str, again: Vec<daimon_core::ids::OriginalId>| {
        let t = s.t();
        let r = s.core.switch_harness(
            t,
            &c("c1"),
            HarnessName::new(to),
            human(),
            "alpha's quota is exhausted".into(),
            None,
            again,
        );
        s.drain();
        r
    };
    // Only originals of unknown outcome can be sent again: refused whole.
    if let Some(done) = settled_one {
        assert!(switch(&mut s, "beta", vec![unknown.clone(), done]).is_err());
    }
    assert!(switch(&mut s, "beta", vec![queued.clone()]).is_err());
    assert_eq!(s.obs().conversations[0].session.as_ref(), Some(&first));
    let second = switch(&mut s, "beta", vec![unknown.clone()]).unwrap();
    s.boot(&second);
    let mut offered = Vec::new();
    while let Some((turn, inputs)) = s.take_prepare(&second) {
        s.event(&second, AdapterEvent::Prepared { turn: turn.clone() });
        let _ = s.take_request(&second, |r| matches!(r, Request::Commit { .. }));
        for i in &inputs {
            s.event(
                &second,
                AdapterEvent::Accepted {
                    turn: turn.clone(),
                    attempt: i.attempt.clone(),
                },
            );
        }
        offered.extend(inputs.iter().map(|i| i.original.clone()));
        s.complete(&second, &turn, "answered on beta");
    }
    let mut want = vec![
        refused.clone(),
        unknown.clone(),
        queued.clone(),
        request.clone(),
    ];
    want.sort();
    let mut got = offered.clone();
    got.sort();
    assert_eq!(got, want, "each exactly once: {offered:?}");
    assert!(
        s.take_prepare(&first).is_none(),
        "the archived session got work"
    );
    for id in &want {
        assert_eq!(s.outcome_of(id), "settled", "{id}");
    }
    // The old harness's reset passes: nothing is offered again.
    s.advance(5 * 24 * 3_600_000);
    let t = s.t();
    s.core.tick(t).unwrap();
    s.drain();
    assert!(
        s.take_prepare(&second).is_none(),
        "offered again at the reset"
    );
    // A repeated send-again of what is settled now is refused whole.
    assert!(switch(&mut s, "alpha", vec![unknown.clone()]).is_err());
    // Refused while beta's worker runs; once it is seen to end, it goes.
    assert!(switch(&mut s, "alpha", Vec::new()).is_err());
    s.exit(&second);
    // Back to alpha: a new session, a new native one, nothing queued
    // against the archived sessions.
    let third = switch(&mut s, "alpha", Vec::new()).unwrap();
    assert!(third != first && third != second);
    s.boot(&third);
    let resumed = s.resumed.iter().find(|(sid, _)| sid == &third);
    assert_eq!(
        resumed.map(|(_, n)| n.clone()),
        Some(None),
        "an archived native session was resumed"
    );
    let id = s.say("c1", "back on alpha");
    assert!(s.take_prepare(&first).is_none());
    assert!(s.take_prepare(&second).is_none());
    s.serve(&third, "answered on alpha");
    assert_eq!(s.outcome_of(&id), "settled");
    let o = s.obs();
    assert!(
        o.originals
            .iter()
            .all(|x| !["queued", "retained_unsent"].contains(&x.outcome.as_str())),
        "work stayed queued"
    );
}

/// A harness switch needs a bound conversation at rest, a reason and
/// another harness: refused while a turn runs or a stop is still settling,
/// for the harness it is on, without a reason or without a harness. A
/// refused switch changes nothing.
#[test]
fn harness_switch_is_refused_unless_at_rest() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let switch = |s: &mut Sim, to: &str, reason: &str| {
        let t = s.t();
        s.core.switch_harness(
            t,
            &c("c1"),
            HarnessName::new(to),
            human(),
            reason.into(),
            None,
            Vec::new(),
        )
    };
    assert!(matches!(
        switch(&mut s, "beta", " "),
        Err(daimon_core::CoreError::Rejected(_))
    ));
    assert!(matches!(
        switch(&mut s, "alpha", "same harness"),
        Err(daimon_core::CoreError::Rejected(_))
    ));
    s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    assert!(matches!(
        switch(&mut s, "beta", "busy"),
        Err(daimon_core::CoreError::Busy(_))
    ));
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(matches!(
        switch(&mut s, "beta", "stopping"),
        Err(daimon_core::CoreError::StillStopping(..) | daimon_core::CoreError::Busy(_))
    ));
    let o = s.obs();
    assert_eq!(
        (
            o.conversations[0].revision,
            o.conversations[0].session.as_ref(),
            o.conversations[0].harness.as_deref()
        ),
        (1, Some(&sid), Some("alpha"))
    );
    assert!(!s.ended.contains(&sid));
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(daimon_core::model::InterruptCause::Requested),
    );
    // Once at rest (the stop confirmed) and the worker seen to end, it
    // switches.
    assert!(switch(&mut s, "beta", "worker still up").is_err());
    s.exit(&sid);
    let new = switch(&mut s, "beta", "now at rest").unwrap();
    assert_ne!(new, sid);
    let t = s.t();
    s.core
        .create_conversation(
            t,
            daimon_core::engine::NewConversation {
                id: c("bare"),
                owner: "test".into(),
                participants: Vec::new(),
                workspace: "/w/bare".into(),
                embodiment: daimon_core::model::Embodiment {
                    being: "b".into(),
                    embodiment: "e".into(),
                },
                arbiter: false,
            },
        )
        .unwrap();
    let t = s.t();
    assert!(matches!(
        s.core.switch_harness(
            t,
            &c("bare"),
            HarnessName::new("beta"),
            human(),
            "unbound".into(),
            None,
            Vec::new()
        ),
        Err(daimon_core::CoreError::NoHarness(_))
    ));
}

/// The human's `/renew`: while a turn runs nothing changes and the human is
/// told why; at rest it renews with the human's reason (or a default one).
/// Every reply goes to the command's own address, once.
#[test]
fn the_humans_renew_is_told_when_it_cannot_run() {
    let here = || daimon_core::model::ReturnAddress {
        surface: daimon_core::model::Surface::Web,
        conversation: "c1".into(),
        message: Some("cmd".into()),
    };
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    let t = s.t();
    s.core
        .renew_or_tell(t, &c("c1"), human(), "stuck", here())
        .unwrap();
    let o = s.obs();
    assert_eq!(o.conversations[0].session.as_ref(), Some(&sid));
    assert!(
        o.deliveries
            .iter()
            .any(|d| d.text.starts_with("Not renewed: a turn is running")),
        "the human was not told"
    );
    s.complete(&sid, &turn, "done");
    // Its worker runs: the session does not change beside it (the host
    // ends it first, `Host::renew_or_tell`).
    let t = s.t();
    s.core
        .renew_or_tell(t, &c("c1"), human(), "stuck", here())
        .unwrap();
    assert_eq!(s.obs().conversations[0].session.as_ref(), Some(&sid));
    assert!(
        s.obs()
            .deliveries
            .iter()
            .any(|d| d.text.starts_with("Not renewed: the worker of")),
        "the human was not told"
    );
    s.exit(&sid);
    let t = s.t();
    s.core
        .renew_or_tell(t, &c("c1"), human(), "stuck", here())
        .unwrap();
    let renewed = s.obs().conversations[0].session.clone().unwrap();
    s.exit(&renewed);
    let t = s.t();
    s.core
        .renew_or_tell(t, &c("c1"), human(), " ", here())
        .unwrap();
    let o = s.obs();
    assert_eq!(o.conversations[0].revision, 3);
    let told: Vec<_> = o
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with("Session renewed"))
        .map(|d| d.text.clone())
        .collect();
    assert!(
        told.len() == 2
            && told[0].ends_with("Reason: stuck")
            && told[1].ends_with("Reason: the human asked for it"),
        "{told:?}"
    );
    assert!(
        o.deliveries
            .iter()
            .filter(|d| d.text.starts_with("Session renewed") || d.text.starts_with("Not renewed"))
            .all(|d| d.destination == here()),
        "a reply left the command's address"
    );
}

/// C8: the human stops a conversation; the turn is interrupted, the human
/// is told, nothing starts until resume; an adapter without native
/// interrupt is stopped by ending its worker.
#[test]
fn human_keeps_the_brake() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Interrupt { .. }))
            .is_some()
    );
    s.advance(1_500); // no outcome: the grace passes, the worker is ended
    assert!(s.ended.contains(&sid));
    assert_eq!(
        s.outcome_of(&id),
        "in_flight",
        "interrupted before the end was observed"
    );
    s.exit(&sid); // the host observed the end
    assert_eq!(s.outcome_of(&id), "interrupted");
    let _ = turn;
    assert!(
        s.obs()
            .deliveries
            .iter()
            .any(|d| d.text.starts_with("Stopped"))
    );
    s.boot(&sid);
    let held = s.say("c1", "while stopped");
    assert!(s.take_prepare(&sid).is_none());
    assert_eq!(s.outcome_of(&held), "held");
}

/// Recovery: a turn never committed is withdrawn (proven not sent) and its
/// originals are queued again, once.
#[test]
fn recovery_withdraws_uncommitted_turns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "hello");
    assert!(s.take_prepare(&sid).is_some());
    drop(s);
    let mut s = Sim::reopen(&path, CoreConfig { ..config() }, caps(), 100_000);
    s.boot(&sid);
    s.serve(&sid, "once");
    let o = s.original(&id);
    assert_eq!(o.answers, 1);
    assert_eq!(o.attempts[0].state, AttemptState::NotSent);
    let _ = Timestamp(0);
}

/// Review M2-1: a failed commit takes the same recovery as a failed
/// operation. With a write failure injected when `Prepared` is recorded, no
/// `Commit` leaves the core, the store keeps the prior state, and the
/// original is recovered exactly once after the worker is ended.
#[test]
fn commit_failure_sends_nothing_and_recovers_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "hello");
    let (turn, _) = s.take_prepare(&sid).unwrap();
    s.core.inject_commit_failures(1);
    let t = s.t();
    assert!(
        s.core
            .on_adapter(t, &sid, AdapterEvent::Prepared { turn: turn.clone() })
            .is_err()
    );
    s.drain();
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_none(),
        "commit sent after a failed write"
    );
    let o = s.original(&id);
    assert_eq!(
        o.attempts[0].state,
        AttemptState::Pending,
        "the store did not keep the prior state"
    );
    let on_disk: String = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT body FROM docs WHERE kind = 'attempt'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        on_disk.contains("\"state\":\"pending\""),
        "the store holds more than the prior state: {on_disk}"
    );
    // The host ends the worker; once the core commits again it learns of it.
    s.exit(&sid);
    s.boot(&sid);
    s.serve(&sid, "answered once");
    let o = s.original(&id);
    assert_eq!(o.answers, 1);
    assert_eq!(o.attempts.len(), 2);
    assert_eq!(o.attempts[0].state, AttemptState::NotSent);
    assert_eq!(
        o.attempts
            .iter()
            .filter(|a| a.evidence.iter().any(|e| e.kind == EvidenceKind::Exposed))
            .count(),
        1
    );
}

fn stop_state(s: &Sim, conv: &str) -> Option<String> {
    s.obs()
        .conversations
        .into_iter()
        .find(|v| v.id.as_str() == conv)
        .and_then(|v| v.stop_state)
}

fn stopped_notices(s: &Sim) -> usize {
    s.obs()
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with("Stopped"))
        .count()
}

/// Review M2-2: a stop is durable at once, but "stopped" is said only when
/// confirmed. A late `Prepared` after the stop commits nothing; another
/// conversation keeps working meanwhile.
#[test]
fn stop_with_late_prepared_commits_nothing() {
    let mut s = Sim::new();
    let s1 = s.conversation("c1", "alpha");
    let s2 = s.conversation("c2", "alpha");
    let id = s.say("c1", "work");
    let (turn, _) = s.take_prepare(&s1).unwrap();
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(
        s.take_request(&s1, |r| matches!(r, Request::Interrupt { .. }))
            .is_some()
    );
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopping"));
    assert_eq!(
        stopped_notices(&s),
        0,
        "stopped announced before confirmation"
    );
    let other = s.say("c2", "other work");
    s.serve(&s2, "served");
    assert_eq!(s.outcome_of(&other), "settled");
    s.event(&s1, AdapterEvent::Prepared { turn });
    assert!(
        s.take_request(&s1, |r| matches!(r, Request::Commit { .. }))
            .is_none(),
        "commit after the stop"
    );
    assert_eq!(s.outcome_of(&id), "held");
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopped"));
    assert_eq!(stopped_notices(&s), 1);
}

/// Review M2-2: with an adapter slow to confirm its interrupt, the
/// conversation is "stopping" until the outcome arrives, or until the grace
/// passes and its worker is ended.
#[test]
fn stop_is_stopped_only_on_confirmation() {
    let mut s = Sim::new();
    let s1 = s.conversation("c1", "alpha");
    let s2 = s.conversation("c2", "alpha");
    s.say("c1", "work");
    let (turn, _) = s.start(&s1);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopping"));
    assert!(
        s.obs()
            .deliveries
            .iter()
            .any(|d| d.text.starts_with("Stopping"))
    );
    let other = s.say("c2", "meanwhile");
    s.serve(&s2, "ok");
    assert_eq!(s.outcome_of(&other), "settled");
    assert_eq!(stopped_notices(&s), 0);
    s.outcome(
        &s1,
        &turn,
        TurnResult::interrupted(daimon_core::model::InterruptCause::Requested),
    );
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopped"));
    assert_eq!(stopped_notices(&s), 1);
    // A silent adapter: confirmation is the observed end of its worker.
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    s.say("c1", "again");
    s.start(&s1);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.advance(500);
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopping"));
    s.advance(1_000);
    assert!(s.ended.contains(&s1));
    assert_eq!(
        stop_state(&s, "c1").as_deref(),
        Some("stopping"),
        "stopped before the end was observed"
    );
    s.exit(&s1);
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopped"));
}

/// A stop is one state until what was stopped is proven to have ended: a resume
/// before that is refused with what it waits for, and changes nothing.
#[test]
fn a_resume_before_the_stop_is_confirmed_is_refused() {
    let end_caps = daimon_core::contract::Capabilities {
        interrupt: Some(daimon_core::contract::InterruptSupport::EndWorker),
        ..caps()
    };
    let mut s = Sim::with(config(), Store::memory().unwrap(), end_caps);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "work");
    s.start(&sid);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let next = s.say("c1", "and then");
    let refused = |s: &mut Sim, why: &str| {
        let t = s.t();
        let told = s.obs().deliveries.len();
        let refused = s.core.resume(t, &c("c1")).unwrap_err().to_string();
        assert!(refused.contains(why), "{refused}");
        assert_eq!(s.obs().deliveries.len(), told);
        // An entry that cannot answer tells it, once for each time it is asked.
        let t = s.t();
        s.core.resume_or_tell(t, &c("c1"), human(), None).unwrap();
        let last = s.obs().deliveries.into_iter().skip(told);
        let last: Vec<_> = last.map(|d| d.text).collect();
        assert!(
            last.len() == 1 && last[0].starts_with("Not resumed: "),
            "{last:?}"
        );
        assert!(last[0].contains(why), "{last:?}");
        assert_eq!(stop_state(s, "c1").as_deref(), Some("stopping"));
        s.drain();
    };
    refused(&mut s, "the alpha worker was told to end and it has not");
    // The host tried, and could not see all of it end.
    s.core.on_adapter_unended(&sid, 4242);
    refused(&mut s, "worker process 4242 (alpha)");
    s.advance(5_000);
    refused(&mut s, "worker process 4242 (alpha)");
    let late = |s: &Sim| {
        let told = s.obs().deliveries.into_iter().map(|d| d.text);
        told.filter(|t| t.starts_with("Not stopped yet: worker process 4242"))
            .count()
    };
    assert_eq!((late(&s), stopped_notices(&s)), (1, 0));
    s.exit(&sid);
    assert_eq!((late(&s), stopped_notices(&s)), (1, 1));
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    s.boot(&sid);
    s.serve(&sid, "done");
    assert_eq!(s.outcome_of(&next), "settled");
    assert_eq!(stop_state(&s, "c1"), None);
}

/// A worker that ended by itself, and left something that may still run: a
/// stop waits for that too, and nothing is given to the worker meanwhile.
#[test]
fn a_stop_waits_for_what_a_lost_worker_left() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.core.on_adapter_unended(&sid, 4242);
    s.say("c1", "work");
    assert!(
        s.take_prepare(&sid).is_none(),
        "given to a worker that is gone"
    );
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopping"));
    s.exit(&sid);
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopped"));
}

/// Review M2-r2 point 1: when the core ends a worker (an adapter without
/// native interrupt, or the grace passed), the stop is confirmed only after
/// the end of that worker is observed, once, also across a store reopen
/// while the end is still pending.
#[test]
fn stop_confirmed_only_after_the_worker_end_is_observed() {
    // No native interrupt: the proven equivalent.
    let end_caps = daimon_core::contract::Capabilities {
        interrupt: Some(daimon_core::contract::InterruptSupport::EndWorker),
        ..caps()
    };
    let mut s = Sim::with(config(), Store::memory().unwrap(), end_caps);
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "work");
    s.start(&sid);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(s.ended.contains(&sid), "the worker was not asked to end");
    s.advance(5_000); // the host has not ended it yet
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopping"));
    assert_eq!(stopped_notices(&s), 0);
    assert_eq!(
        s.ended.iter().filter(|x| **x == sid).count(),
        1,
        "End asked twice"
    );
    s.exit(&sid);
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopped"));
    assert_eq!(s.outcome_of(&id), "interrupted");
    assert_eq!(stopped_notices(&s), 1);

    // Native interrupt never confirmed: the grace passes, End is pending,
    // and the store is reopened before the end is observed.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "work");
    s.start(&sid);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.advance(1_500);
    assert!(s.ended.contains(&sid));
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopping"));
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    assert_eq!(
        stop_state(&s, "c1").as_deref(),
        Some("stopping"),
        "confirmed by reopening alone"
    );
    assert_eq!(stopped_notices(&s), 0);
    s.boot(&sid); // a new worker: the previous one is observed gone
    assert_eq!(stop_state(&s, "c1").as_deref(), Some("stopped"));
    assert_eq!(s.outcome_of(&id), "interrupted");
    assert_eq!(stopped_notices(&s), 1);
    s.advance(5_000);
    assert_eq!(stopped_notices(&s), 1);
}

/// Review M2-3: an original for whose audience no part of the result is
/// authorized is not "answered": its obligation stays open and visible.
#[test]
fn no_authorized_part_keeps_the_obligation_open() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let id = s.say_as(
        "c1",
        "for nine",
        daimon_core::model::Surface::Web,
        daimon_core::model::InputKind::Text,
        human(),
        daimon_core::model::Audience::Human {
            id: daimon_core::ids::HumanId::new("9"),
        },
    );
    let (turn, _) = s.start(&sid);
    s.outcome(
        &sid,
        &turn,
        TurnResult::Completed {
            parts: vec![ResultPart {
                text: "only for seven".into(),
                audience: Some(daimon_core::model::Audience::Human {
                    id: daimon_core::ids::HumanId::new("7"),
                }),
            }],
            files: Vec::new(),
        },
    );
    let o = s.original(&id);
    assert_eq!(o.outcome, "unanswered");
    assert_eq!(o.answers, 0);
    assert_eq!(
        o.obligation.as_ref().unwrap().state,
        daimon_core::model::ObligationState::Open
    );
    let obs = s.obs();
    assert!(
        !obs.deliveries.iter().any(|d| d.text == "only for seven"),
        "a restricted part reached another audience"
    );
    assert!(
        obs.deliveries
            .iter()
            .any(|d| d.kind == DeliveryKind::Notice && d.covers.contains(&id)),
        "the open obligation is not visible"
    );
    let t = s.t();
    s.core
        .resolve(t, &id, daimon_core::model::ResolveAction::Dismissed)
        .unwrap();
}

/// Review M2-3: a consultation's parts keep their audience: the return
/// carries only what the human original's audience may see.
#[test]
fn consultation_return_keeps_part_audiences() {
    for (audience, expect_private) in [
        (daimon_core::model::Audience::Everyone, false),
        (
            daimon_core::model::Audience::Human {
                id: daimon_core::ids::HumanId::new("200"),
            },
            true,
        ),
    ] {
        let mut s = Sim::new();
        let owner = s.conversation("c1", "alpha");
        let other = s.conversation("c2", "alpha");
        let t = s.t();
        s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
        s.say_as(
            "c1",
            "ask",
            daimon_core::model::Surface::Web,
            daimon_core::model::InputKind::Text,
            human(),
            audience.clone(),
        );
        let (turn, _) = s.start(&owner);
        s.event(
            &owner,
            AdapterEvent::ControllerCall {
                call: RequestId::new("k"),
                turn: Some(turn.clone()),
                op: ControllerOp::Consult {
                    to: c("c2"),
                    question: "q".into(),
                    scope: ConsultScope::Conversation,
                    visibility: Visibility::Private,
                    project: None,
                },
            },
        );
        s.complete(&owner, &turn, "consulting");
        let (ct, _) = s.start(&other);
        s.outcome(
            &other,
            &ct,
            TurnResult::Completed {
                parts: vec![
                    ResultPart {
                        text: "public part".into(),
                        audience: None,
                    },
                    ResultPart {
                        text: "private for 200".into(),
                        audience: Some(daimon_core::model::Audience::Human {
                            id: daimon_core::ids::HumanId::new("200"),
                        }),
                    },
                ],
                files: Vec::new(),
            },
        );
        let (_, inputs) = s.take_prepare(&owner).unwrap();
        let ret = inputs
            .iter()
            .find(|i| i.author.starts_with("conversation:"))
            .unwrap();
        assert!(ret.text.contains("public part"));
        assert_eq!(
            ret.text.contains("private for 200"),
            expect_private,
            "{audience:?}: {}",
            ret.text
        );
        assert_eq!(
            s.obs().consultations[0].result.len(),
            2,
            "the consulted result was not kept"
        );
    }
}

/// Review M2-4: the session opens only as the identity and harness it was
/// asked for; a mismatch leaves its originals queued.
#[test]
fn identity_and_harness_are_checked_at_open() {
    let mut s = Sim::new();
    let t = s.t();
    s.core
        .create_conversation(
            t,
            daimon_core::engine::NewConversation {
                id: c("c1"),
                owner: "t".into(),
                participants: vec![],
                workspace: "/w".into(),
                embodiment: daimon_core::model::Embodiment {
                    being: "b".into(),
                    embodiment: "e".into(),
                },
                arbiter: false,
            },
        )
        .unwrap();
    let t = s.t();
    let sid = s
        .core
        .select_harness(t, &c("c1"), HarnessName::new("alpha"), Some(human()), None)
        .unwrap();
    s.drain();
    let descriptor = |harness: &str| daimon_core::contract::Descriptor {
        contract: daimon_core::contract::CONTRACT_VERSION,
        harness: harness.into(),
        version: "v1".into(),
        profile: "p".into(),
        capabilities: caps(),
    };
    s.event(
        &sid,
        AdapterEvent::Descriptor {
            descriptor: descriptor("alpha"),
        },
    );
    assert!(s.take_open(&sid));
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session: "n".into(),
            identity: daimon_core::contract::IdentityCheck::Readback {
                identity: "someone-else@e".into(),
            },
            recovered: vec![],
        },
    );
    let id = s.say("c1", "hello");
    assert!(s.take_prepare(&sid).is_none(), "served as another identity");
    assert_eq!(s.outcome_of(&id), "queued");
    assert!(
        s.obs().conversations[0]
            .session_state
            .contains("IdentityMismatch")
    );
    // A worker declaring another harness is refused before open.
    let mut s = Sim::new();
    let sid = s.conversation("c2", "alpha");
    s.exit(&sid);
    s.event(
        &sid,
        AdapterEvent::Descriptor {
            descriptor: descriptor("beta"),
        },
    );
    assert!(
        s.obs().conversations[0]
            .session_state
            .contains("HarnessMismatch")
    );
    assert!(!s.take_open(&sid));
}

/// Review M2-4: a receipt is checked against session, turn and attempt
/// before it changes anything; a dissociated one alters no conversation.
#[test]
fn dissociated_receipts_change_nothing() {
    let mut s = Sim::new();
    let s1 = s.conversation("c1", "alpha");
    let s2 = s.conversation("c2", "alpha");
    s.say("c1", "one");
    let (t1, _) = s.take_prepare(&s1).unwrap();
    s.event(&s1, AdapterEvent::Prepared { turn: t1.clone() });
    s.say("c2", "two");
    let (t2, inputs2) = s.take_prepare(&s2).unwrap();
    s.event(&s2, AdapterEvent::Prepared { turn: t2.clone() });
    let before = serde_json::to_string(
        &s.obs()
            .originals
            .iter()
            .filter(|o| o.conversation == c("c2"))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let other_attempt = inputs2[0].attempt.clone();
    // From c1's worker: an acceptance, a steer answer, progress, an outcome
    // and recovered evidence, all naming c2's turn or attempt.
    s.event(
        &s1,
        AdapterEvent::Accepted {
            turn: t2.clone(),
            attempt: other_attempt.clone(),
        },
    );
    s.event(
        &s1,
        AdapterEvent::Accepted {
            turn: t1.clone(),
            attempt: other_attempt.clone(),
        },
    );
    s.event(
        &s1,
        AdapterEvent::Steered {
            attempt: other_attempt.clone(),
            ack: SteerAck::Declined,
            unread: false,
        },
    );
    s.event(
        &s1,
        AdapterEvent::Progress {
            turn: t2.clone(),
            text: "x".into(),
        },
    );
    s.event(
        &s1,
        AdapterEvent::Outcome {
            turn: t2.clone(),
            result: TurnResult::Uncertain,
            ran_tool: None,
            stopped_early: None,
        },
    );
    let after = serde_json::to_string(
        &s.obs()
            .originals
            .iter()
            .filter(|o| o.conversation == c("c2"))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert_eq!(
        before, after,
        "a dissociated receipt changed another conversation"
    );
    let t2v = s.obs().turns.into_iter().find(|t| t.id == t2).unwrap();
    assert_eq!(t2v.state, "running");
    assert!(t2v.progress.is_empty());
}

/// Regression (J16 under parallel load, found by M4): the consulted side
/// returns before the consulting turn finishes. That turn's interim text
/// must not answer the consulted original; it is answered once, by the turn
/// that takes the return (steered into the running turn, or a later one).
#[test]
fn return_before_the_consulting_turn_ends_answers_once() {
    for steer in [true, false] {
        let mut s = Sim::new();
        let owner_caps = daimon_core::contract::Capabilities { steer, ..caps() };
        let t = s.t();
        s.core
            .create_conversation(
                t,
                daimon_core::engine::NewConversation {
                    id: c("c1"),
                    owner: "t".into(),
                    participants: vec![],
                    workspace: "/w".into(),
                    embodiment: daimon_core::model::Embodiment {
                        being: "b".into(),
                        embodiment: "e".into(),
                    },
                    arbiter: false,
                },
            )
            .unwrap();
        let t = s.t();
        let owner = s
            .core
            .select_harness(t, &c("c1"), HarnessName::new("alpha"), Some(human()), None)
            .unwrap();
        s.drain();
        s.caps.insert(owner.clone(), owner_caps);
        s.boot(&owner);
        let arbiter = s.conversation_as("arb", "beta", true);
        let t = s.t();
        s.core.set_reachable(t, &c("c1"), vec![c("arb")]).unwrap();
        let h = s.say("c1", "is it fair?");
        let (turn, _) = s.start(&owner);
        s.event(
            &owner,
            AdapterEvent::ControllerCall {
                call: RequestId::new("k"),
                turn: Some(turn.clone()),
                op: ControllerOp::Consult {
                    to: c("arb"),
                    question: "fair?".into(),
                    scope: ConsultScope::Arbiter,
                    visibility: Visibility::Private,
                    project: None,
                },
            },
        );
        // The arbiter answers while the consulting turn still runs.
        s.serve(&arbiter, "it is fair");
        if steer {
            let Some(Request::Steer { input, .. }) =
                s.take_request(&owner, |r| matches!(r, Request::Steer { .. }))
            else {
                panic!("the return was not offered to the running turn");
            };
            s.event(
                &owner,
                AdapterEvent::Steered {
                    attempt: input.attempt,
                    ack: SteerAck::Incorporated,
                    unread: false,
                },
            );
            s.complete(&owner, &turn, "final answer");
        } else {
            s.complete(&owner, &turn, "asking the arbiter");
            assert_eq!(
                s.outcome_of(&h),
                "in_flight",
                "the interim text answered the consulted original"
            );
            let (rt, inputs) = s.start(&owner);
            assert!(inputs.iter().any(|i| i.author == "conversation:arb"));
            s.complete(&owner, &rt, "final answer");
        }
        assert!(s.take_prepare(&owner).is_none());
        let o = s.original(&h);
        assert_eq!(o.answers, 1, "steer={steer}");
        let finals: Vec<_> = s
            .obs()
            .deliveries
            .into_iter()
            .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&h))
            .collect();
        assert_eq!(finals.len(), 1, "steer={steer}");
        assert_eq!(finals[0].text, "final answer", "steer={steer}");
    }
}

/// Review M2-r2 point 2: a steer acknowledged after its turn ended, with no
/// part of the result authorized for its audience, keeps its obligation open
/// and gets no answer delivery.
#[test]
fn late_steer_ack_without_an_authorized_part_stays_open() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    let (turn, _) = s.start(&sid);
    let steer = s.say("c1", "for everyone");
    let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!()
    };
    s.outcome(
        &sid,
        &turn,
        TurnResult::Completed {
            parts: vec![ResultPart {
                text: "only for 7".into(),
                audience: Some(daimon_core::model::Audience::Human {
                    id: daimon_core::ids::HumanId::new("7"),
                }),
            }],
            files: Vec::new(),
        },
    );
    s.event(
        &sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
    let o = s.original(&steer);
    assert_eq!(o.outcome, "unanswered");
    assert_eq!(o.attempts[0].state, AttemptState::Incorporated);
    assert!(o.receipts.incorporation.is_some());
    assert_eq!(
        o.obligation.unwrap().state,
        daimon_core::model::ObligationState::Open
    );
    assert!(
        !s.obs()
            .deliveries
            .iter()
            .any(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&steer))
    );
}

/// Found by J16 under CI load: the core recorded the exposure and the
/// process died before `commit` reached the adapter. The adapter's native
/// record proves the turn was only prepared, so its originals are proven
/// unsent: the turn is withdrawn and nothing is fenced as uncertain.
#[test]
fn recovered_prepared_only_turn_is_withdrawn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "hello");
    let (turn, inputs) = s.take_prepare(&sid).unwrap();
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_some()
    );
    let now = s.now + 10;
    drop(s); // the commit never reached the adapter
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.event(
        &sid,
        AdapterEvent::Descriptor {
            descriptor: daimon_core::contract::Descriptor {
                contract: daimon_core::contract::CONTRACT_VERSION,
                harness: "alpha".into(),
                version: "v1".into(),
                profile: "sim".into(),
                capabilities: caps(),
            },
        },
    );
    assert!(s.take_open(&sid));
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session: "n".into(),
            identity: daimon_core::contract::IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: vec![RecoveredTurn {
                turn: turn.clone(),
                attempts: vec![(inputs[0].attempt.clone(), SteerAck::Declined)],
                outcome: None,
                stopped_early: None,
                given: None,
            }],
        },
    );
    assert!(
        !s.obs().conversations[0].session_state.starts_with("fenced"),
        "fenced as uncertain"
    );
    s.serve(&sid, "once");
    let o = s.original(&id);
    assert_eq!(o.outcome, "settled");
    assert_eq!(o.answers, 1);
    assert_eq!(o.attempts[0].state, AttemptState::NotSent);
}

/// Review M2-r3 point 1: the return carries the corrections of the consulted
/// question (same author, same place, an audience that may see the answer),
/// never a private or unrelated message received during the wait.
#[test]
fn return_carries_corrections_but_no_private_message() {
    use daimon_core::ids::HumanId;
    use daimon_core::model::{Audience, InputKind, Surface};
    let mut s = Sim::new();
    let owner = s.conversation("c1", "alpha");
    let other = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.caps.insert(
        owner.clone(),
        daimon_core::contract::Capabilities {
            steer: false,
            ..caps()
        },
    );
    s.exit(&owner);
    s.boot(&owner);
    s.say_as(
        "c1",
        "is it fair?",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Everyone,
    );
    let (turn, _) = s.start(&owner);
    s.event(
        &owner,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                to: c("c2"),
                question: "q".into(),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    s.complete(&owner, &turn, "consulting");
    s.say_as(
        "c1",
        "public correction 60/40",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Everyone,
    );
    s.serve(&owner, "noted");
    s.say_as(
        "c1",
        "private secret for 300",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Human {
            id: HumanId::new("300"),
        },
    );
    s.serve(&owner, "private noted");
    s.say_as(
        "c1",
        "from another place",
        Surface::Telegram,
        InputKind::Text,
        human(),
        Audience::Everyone,
    );
    s.serve(&owner, "other place noted");
    s.serve(&other, "the consulted answer");
    let (_, inputs) = s.take_prepare(&owner).unwrap();
    let ret = inputs
        .iter()
        .find(|i| i.author == "conversation:c2")
        .unwrap();
    assert!(ret.text.contains("public correction 60/40"), "{}", ret.text);
    assert!(
        !ret.text.contains("private secret"),
        "a private message entered the return: {}",
        ret.text
    );
    assert!(
        !ret.text.contains("another place"),
        "an unrelated message entered the return: {}",
        ret.text
    );
}

/// Review M2-r3 point 2: a goal continuation that started natively and is
/// recovered without a terminal outcome is uncertain, not withdrawn: an empty
/// list of attempts is no evidence that nothing ran.
#[test]
fn recovered_continuation_without_outcome_is_uncertain() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    // A turn just served: its stop hook asks for the goal's continuation
    // (on an idle conversation the core would start its own at once).
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r"),
            goal_revision: goal.revision,
        },
    );
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn, .. },
        ..
    }) = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
    else {
        panic!("continuation not granted");
    };
    s.event(
        &sid,
        AdapterEvent::Progress {
            turn: turn.clone(),
            text: "native start".into(),
        },
    );
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&sid);
    let t = s.obs().turns.into_iter().find(|x| x.id == turn).unwrap();
    assert_eq!(t.state, "finished");
    assert_eq!(
        t.result,
        Some(TurnResult::Uncertain),
        "no evidence was taken as proof that nothing ran"
    );
}

/// Goal waiting (event-driven continuation): while a goal waits, no
/// continuation request becomes a turn and the core starts none of its own,
/// however often the harness asks and however much time passes, also across
/// a restart; the goal stays active (never paused or completed by a wait),
/// and only an inbound item or its wake ends the wait.
#[test]
fn a_waiting_goal_never_becomes_a_turn_until_woken() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    s.drain();
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(
            t,
            &token,
            ControllerOp::GoalWait {
                reason: "a human review".into(),
                on: daimon_core::contract::WaitCondition::Message,
                deadline_ms: None,
                every_ms: None,
            },
        )
        .unwrap();
    s.drain();
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    let turns = s.obs().turns.len();
    let ask = |s: &mut Sim, n: u32| {
        let goal_revision = s.obs().goals[0].revision;
        s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request: RequestId::new(format!("r{n}")),
                goal_revision,
            },
        );
        match s.take_request(&sid, |r| matches!(r, Request::Continuation { .. })) {
            Some(Request::Continuation { decision, .. }) => decision,
            other => panic!("no decision: {other:?}"),
        }
    };
    for n in 0..50 {
        assert_eq!(
            ask(&mut s, n),
            ContinuationDecision::Refuse {
                reason: ContinuationRefusal::Waiting
            }
        );
        s.advance(60 * 60 * 1000);
    }
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&sid);
    s.advance(24 * 60 * 60 * 1000);
    assert!(
        s.take_prepare(&sid).is_none(),
        "no resume of a waiting goal"
    );
    assert_eq!(s.obs().turns.len(), turns, "no turn while it waits");
    let goal = &s.obs().goals[0];
    assert_eq!(goal.status, GoalStatus::Active);
    assert!(goal.waiting.is_some(), "the wait survived the restart");
    s.say("c1", "reviewed");
    assert!(
        s.obs().goals[0].waiting.is_none(),
        "an inbound item wakes it"
    );
}
