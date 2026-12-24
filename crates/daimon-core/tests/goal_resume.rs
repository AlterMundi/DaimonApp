//! The core resumes an active goal by itself after a restart: no stop hook
//! outlives the process, so without it the goal would wait for a human. It
//! does so once per idle period, through the same pre-continuation check as
//! a stop hook's request (B4), counted by the loop brake, and never beside a
//! continuation the harness asked for.

mod common;

use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ContinuationRefusal, ControllerOp,
    ControllerReply, Request, TurnInput, WaitCondition, continuation_prompt,
};
use daimon_core::engine::{GoalChange, HumanGoal};
use daimon_core::events::EventKind;
use daimon_core::ids::Timestamp;
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{
    DeliveryKind, HoldScope, InterruptCause, RefusalReason, ResultPart, Surface, TurnResult,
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

/// A goal a human set, after one answered human message, on a stored core.
fn with_goal(path: &Path) -> (Sim, SessionId) {
    let mut s = Sim::with(limited(), Store::open(path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    (s, sid)
}

/// The core restarts; the session's new worker opens.
fn restart(s: Sim, path: &Path, sid: &SessionId) -> Sim {
    restart_with(s, path, sid, caps())
}

fn restart_with(s: Sim, path: &Path, sid: &SessionId, caps: Capabilities) -> Sim {
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, limited(), caps, now);
    s.boot(sid);
    s
}

/// The harness asks to continue the current goal; the turn, or the refusal.
fn ask(s: &mut Sim, sid: &SessionId) -> Result<TurnId, ContinuationRefusal> {
    // A goal made eligible on an idle conversation went on in the core's
    // own turn: that is its continuation.
    if let Some(turn) = s.take_core_continuation(sid) {
        return Ok(turn);
    }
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
            ContinuationDecision::Continue { turn, .. } => Ok(turn),
            ContinuationDecision::Refuse { reason } => Err(reason),
        },
        other => panic!("no decision: {other:?}"),
    }
}

/// The core's own continuation, prepared for the session: its one input.
fn resumed(s: &mut Sim, sid: &SessionId) -> Option<(TurnId, TurnInput)> {
    let (turn, mut inputs) = s.take_prepare(sid)?;
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    Some((turn, inputs.remove(0)))
}

fn continuation(s: &Sim, turn: &TurnId) -> bool {
    s.obs()
        .turns
        .iter()
        .any(|t| &t.id == turn && t.continuation)
}

fn resumes(s: &Sim) -> usize {
    s.obs().turns.iter().filter(|t| t.continuation).count()
}

#[test]
fn an_active_goal_is_resumed_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, input) = resumed(&mut s, &sid).expect("the core resumes the goal");
    assert_eq!(input.text, continuation_prompt("write"));
    assert_eq!(input.text, "Continue working on the goal: write");
    assert_eq!(input.author, "core");
    assert_eq!(input.surface, None);
    assert!(continuation(&s, &turn));
    // Two phases, as any turn: committed once prepared.
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(
            &sid,
            |r| matches!(r, Request::Commit { turn: t } if t == &turn)
        )
        .is_some()
    );
    s.complete(&sid, &turn, "step");
    // Its text goes to the conversation's home, as a granted continuation's.
    let home = s.obs().deliveries.into_iter().find(|d| d.text == "step");
    let home = home.expect("the answer is delivered");
    assert_eq!(home.kind, DeliveryKind::Answer);
    assert_eq!(home.destination.surface, Surface::Telegram);
    assert_eq!(home.covers.len(), 0, "{:?}", home.covers);
    // Once: what comes after it is the stop hook's.
    s.advance(5_000);
    assert!(s.take_prepare(&sid).is_none());
    assert!(ask(&mut s, &sid).is_ok());
    let events = s.core.store().events_after(0, 10_000).unwrap();
    assert!(
        events.iter().any(|(_, e)| matches!(
            &e.kind,
            EventKind::ContinuationDecided { decision, .. } if decision == "resume"
        )),
        "the decision is recorded"
    );
}

#[test]
fn a_resume_is_stored_like_any_turn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    // The core restarts again before the harness prepared it: never
    // committed, it is withdrawn, and the goal is resumed again.
    let mut s = restart(s, &path, &sid);
    let withdrawn = s.obs().turns.into_iter().find(|t| t.id == turn).unwrap();
    assert_eq!(withdrawn.state, "withdrawn");
    let (again, _) = resumed(&mut s, &sid).expect("resumed again");
    assert_ne!(again, turn);
    assert!(s.core.indexes_consistent());
}

#[test]
fn a_paused_goal_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
    // Resumed by its human, the goal goes on at once, in the core's own
    // turn: an idle harness has no stop hook left to ask for it.
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    let (_, input) = resumed(&mut s, &sid).expect("the human's resume continues it");
    assert!(input.text == continuation_prompt("write"), "{}", input.text);
}

#[test]
fn a_cleared_goal_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(t, &token, ControllerOp::GoalClear)
        .unwrap();
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.drain();
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
}

#[test]
fn a_braked_goal_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    for i in 0..LIMIT {
        let turn = ask(&mut s, &sid).unwrap();
        s.complete(&sid, &turn, &format!("step {i}"));
    }
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
    let paused = s
        .obs()
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with("Paused: "))
        .count();
    assert_eq!(paused, 1, "told once");
}

/// The resume is a continuation for the loop brake: a restart is no way
/// around it.
#[test]
fn a_resume_counts_for_the_loop_brake() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    for i in 0..LIMIT - 1 {
        s.advance(30_000);
        let turn = ask(&mut s, &sid).unwrap();
        s.complete(&sid, &turn, &format!("step {i}"));
    }
    let mut s = restart(s, &path, &sid);
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "resumed");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    // Nor is a further restart.
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
}

#[test]
fn a_held_goal_is_resumed_only_once_the_hold_is_released() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let t = s.t();
    let hold = s
        .core
        .place_hold(
            t,
            &HoldScope::Conversation { id: c("c1") },
            "test".into(),
            "maintenance".into(),
            600_000,
            false,
        )
        .unwrap();
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
    s.advance(1_000);
    assert!(resumed(&mut s, &sid).is_none());
    let t = s.t();
    s.core.release_hold(t, &hold).unwrap();
    s.drain();
    assert!(resumed(&mut s, &sid).is_some());
}

#[test]
fn a_stopped_conversation_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
    // The human's Resume resumes the goal the Stop paused: it goes on.
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let (_, input) = resumed(&mut s, &sid).expect("the Resume resumes the goal the Stop paused");
    assert!(input.text == continuation_prompt("write"), "{}", input.text);
}

/// A human original pending at the restart goes first; the stop hook at the
/// end of its turn asks for the goal's continuation within the grace, so the
/// core does not.
#[test]
fn a_pending_human_original_goes_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.say("c1", "first this");
    s.boot(&sid);
    let (turn, inputs) = s.start(&sid);
    assert!(!continuation(&s, &turn));
    assert_eq!(inputs[0].text, "first this");
    s.complete(&sid, &turn, "done");
    let asked = ask(&mut s, &sid).expect("the stop hook goes on");
    assert!(continuation(&s, &asked));
    s.complete(&sid, &asked, "step");
    s.advance(5_000);
    assert!(
        s.take_prepare(&sid).is_none(),
        "resumed beside the stop hook"
    );
}

/// The stop hook of the new worker asks while the resume runs: refused as
/// busy, never a second turn.
#[test]
fn no_continuation_runs_beside_a_resume() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Busy));
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Busy));
    s.complete(&sid, &turn, "step");
    assert_eq!(resumes(&s), 1);
}

/// A resume the harness refused before any work is tried again later. A
/// continuation its stop hook asked for meanwhile takes its place.
#[test]
fn a_refused_resume_is_tried_again_unless_the_harness_continued() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let refuse = |s: &mut Sim, turn: &TurnId| {
        s.outcome(
            &sid,
            turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
    };
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    assert!(resumed(&mut s, &sid).is_none(), "not at once");
    s.advance(600);
    let (turn, _) = resumed(&mut s, &sid).expect("tried again after the backoff");
    refuse(&mut s, &turn);
    s.advance(600);
    assert!(resumed(&mut s, &sid).is_none(), "each time later");
    // The harness continues by itself before the next try: no resume after.
    let asked = ask(&mut s, &sid).unwrap();
    s.event(
        &sid,
        AdapterEvent::Outcome {
            turn: asked,
            result: TurnResult::Completed {
                parts: vec![ResultPart {
                    text: "went on".into(),
                    audience: None,
                }],
                files: Vec::new(),
            },
            ran_tool: Some(true),
            stopped_early: None,
        },
    );
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none());
}

/// A worker that served and went away on its own took its stop hook with
/// it: the goal is resumed once the next one opened.
#[test]
fn a_goal_is_resumed_after_its_worker_died() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    s.exit(&sid);
    assert!(resumed(&mut s, &sid).is_none(), "not before it opened");
    s.boot(&sid);
    let (turn, input) = resumed(&mut s, &sid).expect("resumed");
    assert_eq!(input.text, continuation_prompt("write"));
    assert!(continuation(&s, &turn));
}

/// A harness with no native goal: no stop hook ever asks (the ACP family,
/// which takes no steer either).
fn hookless() -> Capabilities {
    Capabilities {
        native_goal: None,
        steer: false,
        ..caps()
    }
}

/// A goal a human set there; its first step was served.
fn first_step(path: &Path) -> (Sim, SessionId) {
    let mut s = Sim::with(limited(), Store::open(path).unwrap(), hookless());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    (s, sid)
}

/// The core takes the goal's next step after each completed turn, one per
/// turn, until the goal is done.
#[test]
fn a_harness_without_a_native_goal_gets_one_continuation_per_completed_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid) = first_step(&dir.path().join("core.db"));
    for n in 1..LIMIT as usize {
        s.advance(30_000);
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs[0].text, continuation_prompt("write"));
        s.advance(5_000);
        assert!(s.take_prepare(&sid).is_none(), "a second one beside it");
        assert_eq!(resumes(&s), n);
        s.complete(&sid, &turn, &format!("step {n}"));
    }
    // A person's message takes the place of the next step, and it follows.
    let (turn, _) = s.start(&sid);
    s.say("c1", "and this");
    s.complete(&sid, &turn, "step");
    let (turn, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, "and this");
    s.complete(&sid, &turn, "done that");
    let (turn, _) = s.start(&sid);
    assert!(continuation(&s, &turn));
    // The session ends its goal in this turn: nothing follows.
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    s.core
        .controller(t, &token, ControllerOp::GoalClear)
        .unwrap();
    s.drain();
    s.complete(&sid, &turn, "all of it");
    s.advance(600_000);
    assert!(s.take_prepare(&sid).is_none());
}

#[test]
fn a_harness_without_a_native_goal_is_resumed_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = first_step(&path);
    let mut s = restart_with(s, &path, &sid, hookless());
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "step");
    assert!(resumed(&mut s, &sid).is_some());
}

/// The goal as an earlier release kept it, which never ran it there.
fn kept_by_an_earlier_release(path: &Path) {
    let db = rusqlite::Connection::open(path).unwrap();
    let changed = db
        .execute(
            "UPDATE docs SET body = json_remove(body, '$.decided_at') WHERE kind = 'goal'",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
}

/// A new release starts no old goal by itself where nothing ran it: not as
/// it opens nor after a person's turn, only once it is set or resumed.
#[test]
fn an_old_goal_nobody_ran_starts_only_when_somebody_resumes_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = first_step(&path);
    kept_by_an_earlier_release(&path);
    let mut s = restart_with(s, &path, &sid, hookless());
    s.advance(600_000);
    assert!(resumed(&mut s, &sid).is_none(), "as it opened");
    s.say("c1", "hello");
    s.serve(&sid, "hello");
    s.advance(600_000);
    assert!(resumed(&mut s, &sid).is_none(), "after a person's turn");
    let t = s.t();
    let shown = s
        .core
        .human_goal(t, &c("c1"), HumanGoal::Show, human())
        .unwrap();
    assert!(shown.dormant && !shown.goes_on);
    let t = s.t();
    let done = s
        .core
        .human_goal(t, &c("c1"), HumanGoal::Resume, human())
        .unwrap();
    assert!(done.goes_on && !done.dormant, "{done:?}");
    s.drain();
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "step");
    assert!(resumed(&mut s, &sid).is_some(), "and it goes on");
}

/// With no worker to tell whether it was going on, a person's resume is taken
/// all the same, and has its effect once one is back, on either harness.
#[test]
fn an_old_goal_resumed_with_no_worker_goes_on_once_one_is_back() {
    for caps in [hookless(), caps()] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (s, sid) = first_step(&path);
        kept_by_an_earlier_release(&path);
        let now = s.now + 10;
        drop(s);
        let mut s = Sim::reopen(&path, limited(), caps, now);
        let mut goal = |op| {
            let t = s.t();
            s.core.human_goal(t, &c("c1"), op, human()).unwrap()
        };
        let shown = goal(HumanGoal::Show);
        assert!(shown.away && !shown.dormant, "{shown:?}");
        let done = goal(HumanGoal::Resume);
        assert_eq!(done.change, GoalChange::Resumed);
        assert!(done.away && done.goes_on, "{done:?}");
        // Asked again it is only told so.
        assert_eq!(goal(HumanGoal::Resume).change, GoalChange::NotPaused);
        s.boot(&sid);
        s.advance(600_000);
        let (turn, _) = s.start(&sid);
        assert!(continuation(&s, &turn), "it goes on with the worker back");
    }
}

/// Where the harness asks for the next step, an old goal goes on as it did.
#[test]
fn an_old_goal_goes_on_where_a_stop_hook_ran_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    kept_by_an_earlier_release(&path);
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_some());
}

/// The loop there meets the same limits as a stop hook's.
#[test]
fn the_loop_brake_ends_the_core_s_own_loop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = first_step(&path);
    for n in 0..LIMIT {
        s.advance(30_000);
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, &format!("step {n}"));
    }
    s.advance(600_000);
    assert!(resumed(&mut s, &sid).is_none(), "braked");
    let paused = |s: &Sim| {
        let told = s.obs().deliveries;
        told.iter()
            .filter(|d| d.text.starts_with("Paused: "))
            .count()
    };
    assert_eq!(paused(&s), 1, "told once");
    let mut s = restart_with(s, &path, &sid, hookless());
    assert!(resumed(&mut s, &sid).is_none(), "nor after a restart");
    assert_eq!(paused(&s), 1);
}

#[test]
fn a_pause_and_a_stop_end_the_core_s_own_loop() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid) = first_step(&dir.path().join("core.db"));
    let (turn, _) = s.start(&sid);
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.complete(&sid, &turn, "step");
    s.advance(600_000);
    assert!(resumed(&mut s, &sid).is_none(), "paused");
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    let (turn, _) = s.start(&sid);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    // It ended by itself before the interrupt reached it.
    s.complete(&sid, &turn, "step");
    s.advance(600_000);
    assert!(resumed(&mut s, &sid).is_none(), "stopped");
}

/// Only a completed turn is followed as it was: a quota waits for its reset,
/// and after a cut the goal waits for a new worker and is told of it.
#[test]
fn a_turn_that_did_not_complete_is_not_followed_by_the_goal() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid) = first_step(&dir.path().join("core.db"));
    let (turn, _) = s.start(&sid);
    let reset = Timestamp(s.now + 600_000);
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Quota,
            reset: Some(reset),
        },
    );
    s.advance(500_000);
    assert!(resumed(&mut s, &sid).is_none(), "before the reset");
    s.advance(110_000);
    let (turn, _) = s.start(&sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    s.advance(600_000);
    assert!(
        resumed(&mut s, &sid).is_none(),
        "the native turn may still run"
    );
    s.exit(&sid);
    s.boot(&sid);
    after_a_cut(&mut s, &sid);
}

/// Prepared and committed: the resume turn runs.
fn commit(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
    let committed = s.take_request(
        sid,
        |r| matches!(r, Request::Commit { turn: t } if t == turn),
    );
    assert!(committed.is_some(), "committed");
}

fn state_of(s: &Sim, turn: &TurnId) -> String {
    s.obs()
        .turns
        .into_iter()
        .find(|t| &t.id == turn)
        .unwrap()
        .state
}

/// The goal paused between Prepare and Commit: the old prompt is withdrawn,
/// never committed, and the goal is not resumed again.
#[test]
fn a_goal_paused_before_commit_withdraws_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_none(),
        "no commit"
    );
    assert_eq!(state_of(&s, &turn), "withdrawn");
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none());
}

/// The goal changed between Prepare and Commit: the prompt of the old
/// objective is withdrawn; what comes next is the human's.
#[test]
fn a_goal_changed_before_commit_withdraws_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "rewrite".into(), human())
        .unwrap();
    s.drain();
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_none(),
        "no commit"
    );
    assert_eq!(state_of(&s, &turn), "withdrawn");
}

/// The notices that begin so, or say so.
fn told(s: &Sim, words: &str) -> usize {
    let all = s.obs().deliveries;
    all.iter().filter(|d| d.text.contains(words)).count()
}

/// The worker that may still run the cut turn is replaced.
fn replaced(s: &mut Sim, sid: &SessionId) {
    s.exit(sid);
    s.boot(sid);
}

/// The goal's one turn after a cut: a new input of the core's that says it.
fn after_a_cut(s: &mut Sim, sid: &SessionId) -> TurnId {
    s.advance(5_000);
    let (turn, input) = resumed(s, sid).expect("the goal goes on");
    assert!(input.text.starts_with(&continuation_prompt("write")));
    assert!(input.text.contains("was cut") && input.text.contains("check before"));
    assert_eq!(input.author, "core");
    commit(s, sid, &turn);
    turn
}

/// [`restart`] with the bounds of the loop brake far away.
fn reopened(s: Sim, path: &Path, sid: &SessionId) -> Sim {
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, config(), caps(), now);
    s.boot(sid);
    s
}

/// One rule after a cut, whoever asked for the turn (2026-12-24):
/// nothing is repeated, the person is told, and the goal goes on once in a new
/// turn that says so. A second cut with no step finished stops it, told once;
/// nothing but a person lets it go on.
#[test]
fn a_cut_turn_is_followed_once_and_two_in_a_row_stop_the_goal() {
    for (step, crash) in [(true, false), (true, true), (false, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (s, sid) = with_goal(&path);
        let mut s = reopened(s, &path, &sid);
        let (mut turn, _) = resumed(&mut s, &sid).unwrap();
        commit(&mut s, &sid, &turn);
        if !step {
            s.complete(&sid, &turn, "a step");
            s.say("c1", "Paint the hull");
            (turn, _) = s.start(&sid);
        }
        let cut = |mut s: Sim, turn: &TurnId| {
            if crash {
                reopened(s, &path, &sid)
            } else {
                s.outcome(&sid, turn, TurnResult::Uncertain);
                assert!(resumed(&mut s, &sid).is_none(), "beside the native turn");
                replaced(&mut s, &sid);
                s
            }
        };
        let mut s = cut(s, &turn);
        assert_eq!((told(&s, "cannot confirm"), told(&s, "Paused: ")), (1, 0));
        assert_eq!(told(&s, "The goal goes on by itself"), usize::from(step));
        // A finished step: the next one is as always, and the count begins anew.
        turn = after_a_cut(&mut s, &sid);
        s.complete(&sid, &turn, "checked, and went on");
        let turn = ask(&mut s, &sid).expect("its own hook goes on");
        let mut s = cut(s, &turn);
        let turn = after_a_cut(&mut s, &sid);
        // The second in a row.
        let mut s = cut(s, &turn);
        let stopped = |s: &mut Sim, when: &str| {
            s.advance(600_000);
            assert!(resumed(s, &sid).is_none(), "{when}");
            assert_eq!(told(s, "Paused: 2 turns in a row were cut"), 1, "{when}");
            assert_eq!(told(s, "cannot confirm"), 3, "{when}");
            assert_eq!(told(s, "The goal goes on by itself"), 1 + usize::from(step));
        };
        stopped(&mut s, "after two cuts");
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
        routine_turn(&mut s, &sid);
        s.module("c1", "[watch] the disk is full");
        s.serve(&sid, "seen");
        stopped(&mut s, "after what came by itself");
        let mut s = reopened(s, &path, &sid);
        stopped(&mut s, "after a restart");
        s.say("c1", "go on");
        s.serve(&sid, "Yes");
        assert!(ask(&mut s, &sid).is_ok(), "a person lets it go on");
    }
}

/// What happens to the goal during the step that is then cut.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    Nothing,
    Replaced,
    ClearedAndSet,
    Waits,
    Paused,
    Stopped,
}

/// The notice names the goal that the cut step was for, not the one that took
/// its place, and says that a goal goes on by itself only when it does; the
/// rollback notes name that goal, and only while it is so.
#[test]
fn the_notice_of_a_cut_step_names_its_goal_and_promises_only_what_happens() {
    use Meanwhile as M;
    let all = [
        M::Nothing,
        M::Replaced,
        M::ClearedAndSet,
        M::Waits,
        M::Paused,
        M::Stopped,
    ];
    for (what, crash) in all.into_iter().flat_map(|m| [(m, false), (m, true)]) {
        let case = format!("{what:?}, crash {crash}");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (s, sid) = with_goal(&path);
        let mut s = reopened(s, &path, &sid);
        let (turn, _) = resumed(&mut s, &sid).unwrap();
        commit(&mut s, &sid, &turn);
        let t = s.t();
        let set = |s: &mut Sim| {
            let t = s.t();
            (s.core.set_goal(t, &c("c1"), "paint".into(), human())).unwrap();
        };
        match what {
            M::Nothing => {}
            M::Replaced => set(&mut s),
            M::ClearedAndSet => {
                let token = s.core.controller_token(&c("c1")).unwrap();
                let op = ControllerOp::GoalClear;
                s.core.controller(t, &token, op).unwrap();
                set(&mut s);
            }
            M::Waits => {
                let token = s.core.controller_token(&c("c1")).unwrap();
                let op = ControllerOp::GoalWait {
                    reason: "the CI runs".into(),
                    on: WaitCondition::Message,
                    deadline_ms: None,
                    every_ms: None,
                };
                let reply = s.core.controller(t, &token, op).unwrap();
                assert!(s.obs().goals[0].waiting.is_some(), "{case}: {reply:?}");
            }
            M::Paused => {
                s.core.pause_goal(t, &c("c1"), &human()).unwrap();
            }
            M::Stopped => s.core.stop(t, &c("c1"), &human()).unwrap(),
        }
        s.drain();
        let mut s = if crash {
            reopened(s, &path, &sid)
        } else {
            s.outcome(&sid, &turn, TurnResult::Uncertain);
            replaced(&mut s, &sid);
            s
        };
        let new = matches!(what, M::Replaced | M::ClearedAndSet);
        let goes_on = new || what == M::Nothing;
        // A crash is how a turn that was asked to stop ends: the Stop tells it.
        let lost = usize::from((what, crash) != (M::Stopped, true));
        assert_eq!(told(&s, "cannot confirm"), lost, "{case}");
        assert_eq!(told(&s, "paint"), 0, "{case}: not the goal set since");
        let named = "A step of the goal (\u{201c}write\u{201d}) was cut";
        assert_eq!(told(&s, named), lost, "{case}: {:?}", s.obs().deliveries);
        assert_eq!(
            told(&s, "goes on by itself"),
            usize::from(goes_on),
            "{case}"
        );
        assert_eq!(
            told(&s, "The goal set since goes"),
            usize::from(new),
            "{case}"
        );
        let noted = s.core.goals_after_a_cut_step();
        assert_eq!(noted.len(), usize::from(goes_on), "{case}");
        s.advance(5_000);
        let next = resumed(&mut s, &sid);
        assert_eq!(next.is_some(), goes_on, "{case}: the notice kept its word");
        if let Some((turn, input)) = next {
            let goal = if new { "paint" } else { "write" };
            assert!(input.text.starts_with(&continuation_prompt(goal)), "{case}");
            commit(&mut s, &sid, &turn);
            s.complete(&sid, &turn, "checked");
            assert!(s.core.goals_after_a_cut_step().is_empty(), "{case}");
        }
    }
}

/// A stop hook that asks after a cut would go on with nothing said: the core's
/// own turn comes first, also when routine attention ran in between.
#[test]
fn no_hook_goes_on_past_a_cut_that_was_not_told() {
    for routine in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (s, sid) = with_goal(&path);
        let mut s = reopened(s, &path, &sid);
        let (turn, _) = resumed(&mut s, &sid).unwrap();
        commit(&mut s, &sid, &turn);
        s.outcome(&sid, &turn, TurnResult::Uncertain);
        if routine {
            s.routine("c1", "[attention] incidents changed");
        }
        s.exit(&sid);
        s.boot(&sid);
        if routine {
            let (turn, inputs) = s.start(&sid);
            assert!(inputs[0].text.contains("was cut"), "{inputs:?}");
            let goal_revision = s.obs().goals[0].revision;
            s.complete(&sid, &turn, "noted");
            let request = RequestId::new("r");
            s.event(
                &sid,
                AdapterEvent::ContinuationRequest {
                    request,
                    goal_revision,
                },
            );
            let granted = s.take_request(&sid, |r| {
                matches!(
                    r,
                    Request::Continuation {
                        decision: ContinuationDecision::Continue { .. },
                        ..
                    }
                )
            });
            assert!(granted.is_none(), "{granted:?}");
        }
        after_a_cut(&mut s, &sid);
    }
}

/// A resume cut by the quota after work started is kept for
/// reconciliation: the core does not repeat it, even after a restart.
#[test]
fn a_resume_under_reconciliation_is_not_repeated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    commit(&mut s, &sid, &turn);
    s.outcome(
        &sid,
        &turn,
        TurnResult::Interrupted {
            cause: InterruptCause::QuotaAfterWork { observed_spend: 5 },
            parts: Vec::new(),
        },
    );
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none());
    let mut s = restart(s, &path, &sid);
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none(), "not after a restart");
}

/// A resume refused for a quota with a reset is tried again at the reset,
/// not before: neither a restart nor a new worker brings it forward, and
/// no early try counts for the loop brake.
#[test]
fn a_quota_reset_survives_a_restart_and_a_new_worker() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    let reset = s.now + 3_600_000;
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Quota,
            reset: Some(Timestamp(reset)),
        },
    );
    let before = resumes(&s);
    let mut s = restart(s, &path, &sid);
    s.advance(60_000);
    assert!(
        resumed(&mut s, &sid).is_none(),
        "not before the reset after a restart"
    );
    s.exit(&sid);
    s.boot(&sid);
    s.advance(60_000);
    assert!(resumed(&mut s, &sid).is_none(), "nor after a new worker");
    assert_eq!(resumes(&s), before, "no early try");
    let wait = reset.saturating_sub(s.now) + 1;
    s.advance(wait);
    assert!(resumed(&mut s, &sid).is_some(), "tried again at the reset");
}

// ---- routine attention preserves the goal's wait (#1823, design §10.1) ----

/// The ways a goal waits after a resume.
#[derive(Clone, Copy, Debug)]
enum Wait {
    /// The quota cut it after work: kept for reconciliation.
    QuotaAfterWork,
    /// The provider refused it before work, with a reset an hour away.
    Reset,
}

const WAITS: [Wait; 2] = [Wait::QuotaAfterWork, Wait::Reset];

/// A goal resumed after a restart whose resume ended in `wait`.
fn waiting(path: &Path, wait: Wait) -> (Sim, SessionId) {
    let (s, sid) = with_goal(path);
    let mut s = restart(s, path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    match wait {
        Wait::QuotaAfterWork => {
            commit(&mut s, &sid, &turn);
            s.outcome(
                &sid,
                &turn,
                TurnResult::Interrupted {
                    cause: InterruptCause::QuotaAfterWork { observed_spend: 5 },
                    parts: Vec::new(),
                },
            );
        }
        Wait::Reset => {
            let reset = Timestamp(s.now + 3_600_000);
            s.outcome(
                &sid,
                &turn,
                TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Quota,
                    reset: Some(reset),
                },
            );
        }
    }
    if !matches!(wait, Wait::Reset) {
        s.exit(&sid);
        s.boot(&sid);
    }
    (s, sid)
}

/// Routine attention arrives and is served as its own turn (not the goal's).
fn routine_turn(s: &mut Sim, sid: &SessionId) {
    s.routine("c1", "[attention] incidents changed");
    let (turn, inputs) = s.start(sid);
    assert!(!continuation(s, &turn), "the attention is its own turn");
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0].text.contains("incidents changed"));
    s.complete(sid, &turn, "noted");
}

/// Routine attention, then a restart: the goal still waits, for every kind
/// of wait (review r2: a completed routine turn hid the wait).
#[test]
fn a_routine_turn_then_a_restart_never_resumes_a_waiting_goal() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        let before = resumes(&s);
        routine_turn(&mut s, &sid);
        s.advance(5_000);
        assert!(resumed(&mut s, &sid).is_none(), "{wait:?}: after the turn");
        let mut s = restart(s, &path, &sid);
        s.advance(60_000);
        assert!(resumed(&mut s, &sid).is_none(), "{wait:?}: after a restart");
        assert_eq!(resumes(&s), before, "{wait:?}: no goal turn");
    }
}

/// Routine attention, then the native stop hook: refused as waiting, for
/// every kind of wait; nothing runs.
#[test]
fn a_routine_turn_then_a_hook_is_refused_as_waiting() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        routine_turn(&mut s, &sid);
        assert_eq!(
            ask(&mut s, &sid),
            Err(ContinuationRefusal::Waiting),
            "{wait:?}"
        );
        let mut s = restart(s, &path, &sid);
        assert_eq!(
            ask(&mut s, &sid),
            Err(ContinuationRefusal::Waiting),
            "{wait:?}: after a restart"
        );
    }
}

/// The wait binds the hook with no routine turn in between too: a human or
/// reconciliation wait, and an explicit future reset.
#[test]
fn a_binding_wait_refuses_the_hook() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        assert_eq!(
            ask(&mut s, &sid),
            Err(ContinuationRefusal::Waiting),
            "{wait:?}"
        );
    }
}

/// A human message still ends every wait, after routine attention too.
#[test]
fn a_human_message_ends_the_wait_after_routine_attention() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        routine_turn(&mut s, &sid);
        s.say("c1", "go on");
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs[0].text, "go on", "{wait:?}");
        s.complete(&sid, &turn, "going");
        assert!(ask(&mut s, &sid).is_ok(), "{wait:?}: the goal goes on");
    }
}

/// Evidence behaves as before the class existed: it ends the wait.
#[test]
fn evidence_ends_the_wait_as_before() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        s.module("c1", "CI finished: green");
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, "seen");
        assert!(ask(&mut s, &sid).is_ok(), "{wait:?}");
    }
}

/// The counterpart of the Busy takeover above: two refusals without a
/// reset, then routine attention. The hook does not take over before the
/// backoff (routine work never authorizes an early retry); the core's own
/// retry runs when it is due.
#[test]
fn routine_attention_never_brings_an_automatic_retry_forward() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let refuse = |s: &mut Sim, turn: &TurnId| {
        s.outcome(
            &sid,
            turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
    };
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    s.advance(600);
    let (turn, _) = resumed(&mut s, &sid).expect("tried again after the backoff");
    refuse(&mut s, &turn);
    routine_turn(&mut s, &sid);
    s.advance(10);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    assert!(resumed(&mut s, &sid).is_none(), "not before the backoff");
    s.advance(5_000);
    assert!(
        resumed(&mut s, &sid).is_some(),
        "the core's retry runs when it is due"
    );
}

/// A reset wait resumes when the reset comes, with routine attention in
/// between and a restart.
#[test]
fn a_reset_wait_resumes_when_due_after_routine_attention() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = waiting(&path, Wait::Reset);
    routine_turn(&mut s, &sid);
    let mut s = restart(s, &path, &sid);
    s.advance(60_000);
    assert!(resumed(&mut s, &sid).is_none(), "not before the reset");
    s.advance(3_600_000);
    assert!(resumed(&mut s, &sid).is_some(), "resumed at the reset");
}

/// A provider's reset moves with the conversation to an engine that is
/// already running (no recovery there): the hook is refused until the
/// reset, and the retry is scheduled on the new engine, running at the
/// reset with no restart and no hook (#1823 review).
#[test]
fn a_reset_wait_moves_to_a_running_engine_and_resumes_there_when_due() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut a, sid) = waiting(&path, Wait::Reset);
    routine_turn(&mut a, &sid);
    let t = a.t();
    a.core
        .hold_for_handover(t, &daimon_core::ids::ConversationId::new("c1"), "test")
        .unwrap();
    let bundle = a.core.export_conversation(&c("c1")).unwrap();

    let mut b = Sim::with(
        CoreConfig {
            id_space: "b".into(),
            ..limited()
        },
        Store::memory().unwrap(),
        caps(),
    );
    b.now = a.now;
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    assert!(b.core.verify_conversation(&bundle).unwrap().is_empty());
    let t = a.t();
    a.core.retire_conversation(t, &c("c1"), "moved").unwrap();
    let t = b.t();
    b.core.activate_conversation(t, &c("c1"), "test").unwrap();
    b.drain();
    b.boot(&sid);
    assert_eq!(ask(&mut b, &sid), Err(ContinuationRefusal::Waiting));
    b.advance(60_000);
    assert!(resumed(&mut b, &sid).is_none(), "not before the reset");
    b.advance(3_600_000);
    let (turn, _) = resumed(&mut b, &sid).expect("resumed on the new engine at the reset");
    assert!(continuation(&b, &turn));
}

/// The rollback gate (#1823 review): a binary without the wake class stops
/// at a routine turn and would resume these goals at once, so they are
/// named until the wait no longer sits behind routine attention.
#[test]
fn goals_whose_wait_sits_behind_routine_attention_are_named_for_a_rollback() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        assert!(
            s.core.goals_waiting_behind_routine().is_empty(),
            "{wait:?}: an old binary reads this history the same way"
        );
        routine_turn(&mut s, &sid);
        assert_eq!(
            s.core.goals_waiting_behind_routine(),
            vec![c("c1")],
            "{wait:?}"
        );
        s.say("c1", "go on");
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, "going");
        assert!(
            s.core.goals_waiting_behind_routine().is_empty(),
            "{wait:?}: a human's message ended the wait"
        );
    }
}

/// Review r2 of #1840: routine attention inside a refusal streak. The
/// parent binary stops its scan at the routine turn and counts one refusal
/// (a shorter backoff) where this one counts two: it would resume earlier,
/// so the goal is named, and no longer once this binary's retry is due (the
/// due-time control). With `ROLLBACK_SNAPSHOTS=DIR` the store at the
/// checked instant is copied to `DIR/routine-in-streak.db` (with its
/// simulated time in `.json`) for a run of the previous release's own core.
#[test]
fn a_routine_turn_inside_a_refusal_streak_is_named_for_a_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let refuse = |s: &mut Sim, turn: &TurnId| {
        s.outcome(
            &sid,
            turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
    };
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    routine_turn(&mut s, &sid);
    // After the routine turn's stop hook had its grace (1 s).
    s.advance(1_000);
    let (turn, _) = resumed(&mut s, &sid).expect("tried again after the backoff");
    refuse(&mut s, &turn);
    s.advance(600);
    assert!(
        resumed(&mut s, &sid).is_none(),
        "this binary's backoff runs"
    );
    assert_eq!(
        s.core.goals_waiting_behind_routine(),
        vec![c("c1")],
        "the parent's backoff (one refusal) has already run out"
    );
    // A complete snapshot: the store is closed (its WAL checkpointed)
    // before it is copied, then reopened at the same instant (review r3).
    let now = s.now;
    drop(s);
    let snapshot = dir.path().join("snapshot.db");
    std::fs::copy(&path, &snapshot).unwrap();
    {
        // Its contents: the human's turn, both refusals and the routine turn.
        let check = dir.path().join("check.db");
        std::fs::copy(&snapshot, &check).unwrap();
        let s = Sim::reopen(&check, limited(), caps(), now);
        let obs = s.obs();
        assert_eq!(obs.turns.len(), 4, "{:?}", obs.turns);
        assert_eq!(obs.originals.len(), 2);
        assert_eq!(s.core.goals_waiting_behind_routine(), vec![c("c1")]);
    }
    if let Some(out) = std::env::var_os("ROLLBACK_SNAPSHOTS") {
        let out = Path::new(&out);
        std::fs::create_dir_all(out).unwrap();
        std::fs::copy(&snapshot, out.join("routine-in-streak.db")).unwrap();
        std::fs::write(
            out.join("routine-in-streak.json"),
            format!(r#"{{"now":{now},"session":"{}"}}"#, sid.as_str()),
        )
        .unwrap();
    }
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.boot(&sid);
    assert!(
        resumed(&mut s, &sid).is_none(),
        "still within this binary's backoff"
    );
    // The due-time control: once this binary's retry is due, both binaries
    // resume, and the gate names nothing.
    s.advance(1_000);
    assert!(s.core.goals_waiting_behind_routine().is_empty());
    assert!(resumed(&mut s, &sid).is_some(), "resumed when due");
}

/// The gate does not name a goal whose wait both binaries read alike: two
/// refusals in a row with no routine turn between them.
#[test]
fn a_refusal_streak_without_routine_attention_is_not_named() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let refuse = |s: &mut Sim, turn: &TurnId| {
        s.outcome(
            &sid,
            turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
    };
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    s.advance(600);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    s.advance(10);
    assert!(s.core.goals_waiting_behind_routine().is_empty());
}

/// Review r3 of #1840: a routine original still queued when the
/// conversation is at rest moves with the store; the parent would take its
/// turn for an ordinary one and end the provider wait it hides. The gate
/// names a goal with a binding wait and routine work not yet run, and
/// nothing once the queue is empty or the wait is due.
#[test]
fn a_queued_routine_original_at_rest_is_named_for_a_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = waiting(&path, Wait::Reset);
    assert!(
        s.core.goals_waiting_behind_routine().is_empty(),
        "empty queue"
    );
    let t = s.t();
    s.core.hold_for_handover(t, &c("c1"), "test").unwrap();
    s.routine("c1", "an incident");
    s.drain();
    let rest = s.core.rest(&c("c1")).unwrap();
    assert!(!rest.running_turn && !rest.in_flight, "{rest:?}");
    assert!(
        s.obs()
            .originals
            .iter()
            .any(|o| o.outcome == "queued" || o.outcome == "held"),
        "the routine original waits in the queue"
    );
    assert_eq!(s.core.goals_waiting_behind_routine(), vec![c("c1")]);
    // The deadline control: once the reset is due, nothing is named.
    s.advance(3_700_000);
    assert!(s.core.goals_waiting_behind_routine().is_empty());
    let _ = sid;
}
