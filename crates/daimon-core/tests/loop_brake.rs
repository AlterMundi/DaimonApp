//! #1636: no conversation runs on by itself without end, whatever its
//! harness. Only turns nobody outside asked for are counted, never time; the
//! pause has a stored, visible reason, drops nothing, and is lifted by a
//! human message or a new external result.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ContinuationRefusal, ControllerOp,
    ControllerReply, Request,
};
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{
    ConsultScope, DeliveryKind, GoalStatus, Phase, ResultPart, TurnResult, Visibility,
};
use daimon_core::{CoreConfig, Store};

const LIMIT: u32 = 3;

fn limited() -> CoreConfig {
    CoreConfig {
        automatic_limit: LIMIT,
        human_goal_limit: LIMIT,
        ..config()
    }
}

fn sim(caps: Capabilities) -> Sim {
    Sim::with(limited(), Store::memory().unwrap(), caps)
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

fn consult(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    let reply = op(
        s,
        sid,
        turn,
        ControllerOp::Consult {
            to: c("c2"),
            question: "and now?".into(),
            scope: ConsultScope::Conversation,
            visibility: Visibility::Private,
        },
    );
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

/// The harness asks to continue the current goal; the turn, or the refusal.
fn ask(s: &mut Sim, sid: &SessionId) -> Result<TurnId, ContinuationRefusal> {
    let goal_revision = s.obs().goals[0].revision;
    s.event(
        sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r"),
            goal_revision,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Continuation { .. })) {
        Some(Request::Continuation { decision, .. }) => match decision {
            ContinuationDecision::Continue { turn } => Ok(turn),
            ContinuationDecision::Refuse { reason } => Err(reason),
        },
        other => panic!("no decision: {other:?}"),
    }
}

/// Continues the goal `n` times, each turn with a different answer.
fn continue_times(s: &mut Sim, sid: &SessionId, n: u32) {
    for i in 0..n {
        let turn = ask(s, sid).unwrap_or_else(|r| panic!("continuation {i} refused: {r:?}"));
        s.complete(sid, &turn, &format!("step {i}"));
    }
}

/// Continues the goal `n` times with an adapter that says whether a tool ran.
fn work_times(s: &mut Sim, sid: &SessionId, n: u32, ran_tool: Option<bool>) {
    for i in 0..n {
        let turn = ask(s, sid).unwrap_or_else(|r| panic!("continuation {i} refused: {r:?}"));
        s.event(
            sid,
            AdapterEvent::Outcome {
                turn,
                result: TurnResult::Completed {
                    parts: vec![ResultPart {
                        text: format!("step {i}"),
                        audience: None,
                    }],
                },
                ran_tool,
            },
        );
    }
}

/// The session replaces its goal from outside any turn.
fn set_own_goal(s: &mut Sim) {
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let objective = "my own idea".into();
    s.core
        .controller(t, &token, ControllerOp::GoalSet { objective })
        .unwrap();
    s.drain();
}

fn paused(s: &Sim) -> Option<String> {
    s.obs()
        .conversations
        .into_iter()
        .find(|v| v.id == c("c1"))
        .unwrap()
        .loop_paused
        .map(|p| p.reason)
}

fn notices(s: &Sim) -> usize {
    s.obs()
        .deliveries
        .iter()
        .filter(|d| d.kind == DeliveryKind::Notice && d.text.starts_with("Paused: "))
        .count()
}

/// A goal a human set, after one answered human message.
fn with_goal(s: &mut Sim) -> SessionId {
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    sid
}

/// The session replaces its own goal in every continuation: each revision
/// is new, so a brake per revision never trips. The core's does, once,
/// visibly, with the goal still active.
#[test]
fn a_goal_the_session_keeps_replacing_is_paused() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    for i in 0..LIMIT {
        let turn = ask(&mut s, &sid).unwrap();
        op(
            &mut s,
            &sid,
            &turn,
            ControllerOp::GoalSet {
                objective: format!("write {i}"),
            },
        );
        s.complete(&sid, &turn, &format!("still on it {i}"));
    }
    assert_eq!(paused(&s), None);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert!(paused(&s).unwrap().contains("3 automatic turns"));
    assert_eq!(notices(&s), 1, "told once");
    let goal = s.obs().goals[0].clone();
    assert_eq!(goal.status, GoalStatus::Active);
    assert!(goal.braked.is_some());
}

/// A human message, or a module's event, starts the count again and lifts
/// the pause.
#[test]
fn a_human_message_or_an_external_event_lifts_the_pause() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    for input in ["human", "module"] {
        continue_times(&mut s, &sid, LIMIT);
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        assert!(paused(&s).is_some());
        if input == "human" {
            s.say("c1", "go on");
        } else {
            s.module("c1", "CI finished: green");
        }
        assert_eq!(paused(&s), None, "{input}");
        assert!(s.obs().goals[0].braked.is_none());
        s.serve(&sid, "ok");
    }
    continue_times(&mut s, &sid, LIMIT);
}

/// The adapter's own verdict (a repeated answer) is the same pause: a new
/// revision by the session does not lift it, a human message does.
#[test]
fn the_adapters_brake_is_lifted_by_a_human_message() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    let goal_revision = s.obs().goals[0].revision;
    s.event(
        &sid,
        AdapterEvent::ContinuationBraked {
            goal_revision,
            reason: "same answer twice".into(),
        },
    );
    assert_eq!(paused(&s).as_deref(), Some("same answer twice"));
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    s.say("c1", "go on");
    s.serve(&sid, "ok");
    continue_times(&mut s, &sid, 1);
}

/// The human resumes a braked goal, as a decision on the goal itself.
#[test]
fn resuming_the_goal_lifts_the_pause() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let before = s.obs().goals[0].revision;
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    assert_eq!(s.obs().goals[0].revision, before + 1);
    continue_times(&mut s, &sid, LIMIT);
}

/// A long wait runs no turn, so it is never counted: the goal is parked for
/// a day, the event arrives, and the goal goes on.
#[test]
fn a_wait_that_runs_no_turn_is_never_cut() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT - 1);
    for _ in 0..24 {
        s.advance(3_600_000);
    }
    assert_eq!(paused(&s), None);
    assert_eq!(notices(&s), 0);
    continue_times(&mut s, &sid, 1);
}

/// The count and the pause are stored: a restart neither forgets nor
/// repeats them.
#[test]
fn the_pause_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(limited(), Store::open(&path).unwrap(), caps());
    let sid = with_goal(&mut s);
    continue_times(&mut s, &sid, LIMIT);
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.boot(&sid);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.boot(&sid);
    assert!(paused(&s).is_some());
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert_eq!(notices(&s), 1);
}

/// A harness with no native goal (the ACP family) loops only by consulting
/// again from each return. At the bound the return waits in the queue,
/// nothing is dropped, and a human message takes both.
#[test]
fn a_chain_that_feeds_itself_is_paused_on_a_harness_without_goals() {
    let mut s = sim(Capabilities {
        native_goal: None,
        ..caps()
    });
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "sort it out with c2");
    let (mut turn, _) = s.start(&alpha);
    for i in 0..=LIMIT {
        consult(&mut s, &alpha, &turn);
        s.complete(&alpha, &turn, "asked");
        s.serve(&beta, &format!("thought {i}"));
        if i < LIMIT {
            turn = s.start(&alpha).0;
        }
    }
    assert!(s.take_prepare(&alpha).is_none(), "the chain went on");
    s.advance(1_000);
    assert!(paused(&s).is_some());
    assert_eq!(notices(&s), 1);
    let held: Vec<_> = s
        .obs()
        .originals
        .into_iter()
        .filter(|o| o.conversation == c("c1") && o.phase == Phase::Queued)
        .collect();
    assert_eq!(held.len(), 1);
    s.say("c1", "what do you have so far?");
    assert_eq!(paused(&s), None);
    let (_, inputs) = s.start(&alpha);
    assert_eq!(inputs.len(), 2, "the held return and the human's message");
}

/// Several consultations from one human turn are one request, not a loop:
/// every return is served.
#[test]
fn a_fan_out_is_not_a_loop() {
    let mut s = sim(Capabilities {
        steer: false,
        ..caps()
    });
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "ask many things");
    let (turn, _) = s.start(&alpha);
    for _ in 0..LIMIT * 2 {
        consult(&mut s, &alpha, &turn);
    }
    s.complete(&alpha, &turn, "asked");
    while s
        .sent
        .iter()
        .any(|(_, r)| matches!(r, Request::Prepare { .. }))
    {
        for sid in [&beta, &alpha] {
            if s.sent
                .iter()
                .any(|(x, r)| x == sid && matches!(r, Request::Prepare { .. }))
            {
                s.serve(sid, "done");
            }
        }
    }
    assert_eq!(paused(&s), None);
    assert!(
        s.obs().originals.iter().all(|o| o.phase != Phase::Queued),
        "a return was held"
    );
}

/// A consultation's new answer is a new result for a goal that waited for
/// it; the same answer again is not.
#[test]
fn a_new_return_lets_the_goal_go_on_and_a_repeated_one_does_not() {
    let mut s = sim(caps());
    let sid = with_goal(&mut s);
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    for (answer, lifted) in [("the build is red", true), ("the build is red", false)] {
        let turn = ask(&mut s, &sid).unwrap();
        consult(&mut s, &sid, &turn);
        s.complete(&sid, &turn, "asked");
        continue_times(&mut s, &sid, LIMIT - 1);
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        s.serve(&beta, answer);
        s.serve(&sid, "noted");
        assert_eq!(paused(&s).is_none(), lifted, "{answer}");
    }
}

/// A human leaves a goal working overnight: continuations that run tools go
/// far past 50, also when one now and then only talks. The backstop is 500.
#[test]
fn a_human_goal_that_works_goes_on_past_fifty() {
    let mut s = Sim::new();
    let sid = with_goal(&mut s);
    for _ in 0..100 {
        work_times(&mut s, &sid, 1, Some(true));
        work_times(&mut s, &sid, 4, Some(false));
    }
    assert_eq!(paused(&s), None);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert!(paused(&s).unwrap().starts_with("500 automatic turns"));
}

/// Five continuations in a row with no tool are idle, whoever set the goal.
#[test]
fn an_idle_goal_is_paused_after_five() {
    for own in [false, true] {
        let mut s = Sim::new();
        let sid = with_goal(&mut s);
        if own {
            set_own_goal(&mut s);
        }
        work_times(&mut s, &sid, 4, Some(false));
        work_times(&mut s, &sid, 1, Some(true));
        work_times(&mut s, &sid, 5, Some(false));
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        let reason = paused(&s).unwrap();
        assert!(reason.contains("ran no tool"), "{reason}");
        assert_eq!(notices(&s), 1);
        s.say("c1", "go on");
        s.serve(&sid, "ok");
        work_times(&mut s, &sid, 5, Some(false));
    }
}

/// An adapter that does not say whether a tool ran is unknown, not idle: it
/// neither adds to the streak nor ends it, and only the backstop applies.
#[test]
fn unknown_is_never_idle() {
    let mut s = Sim::new();
    let sid = with_goal(&mut s);
    work_times(&mut s, &sid, 4, Some(false));
    work_times(&mut s, &sid, 100, None);
    assert_eq!(paused(&s), None);
    work_times(&mut s, &sid, 1, Some(false));
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
}

/// A goal the session set itself stops at 50 even while it works, and the
/// turns it ran for the human's goal before that are not held against it.
#[test]
fn a_goal_the_session_set_itself_is_paused_at_fifty() {
    let mut s = Sim::new();
    let sid = with_goal(&mut s);
    work_times(&mut s, &sid, 60, Some(true));
    for _ in 0..50 {
        set_own_goal(&mut s);
        work_times(&mut s, &sid, 1, Some(true));
    }
    assert_eq!(paused(&s), None);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    assert!(paused(&s).unwrap().starts_with("50 automatic turns"));
}
