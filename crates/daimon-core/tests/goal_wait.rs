//! Waiting goals: a goal whose model has nothing to do until something
//! happens waits, as a state, instead of being continued over and over. A
//! continuation request is refused while it waits; something deterministic
//! wakes it: any inbound item, the end of the harness's background work, a
//! time, a deadline, or a condition the host checks for the core (never a
//! model). A continuation that ran no tool backs off, each time longer. The
//! wait is stored with the goal and survives a restart.

mod common;

use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ContinuationRefusal, ControllerOp,
    ControllerRefusal, ControllerReply, Request, TurnInput, WaitCondition,
};
use daimon_core::engine::Watch;
use daimon_core::ids::{RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{GoalStatus, ResultPart, TurnResult, WaitBy, WakeOn};
use daimon_core::{CoreConfig, Store};

const BACKOFF: u64 = 60_000;

fn cfg() -> CoreConfig {
    CoreConfig {
        wait_backoff_ms: BACKOFF,
        wait_backoff_max_ms: 8 * BACKOFF,
        wait_background_grace_ms: 120_000,
        ..config()
    }
}

/// A goal a human set, after one answered human message.
fn with_goal_in(store: Store, caps: Capabilities) -> (Sim, SessionId) {
    let mut s = Sim::with(cfg(), store, caps);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    s.drain();
    (s, sid)
}

fn with_goal() -> (Sim, SessionId) {
    with_goal_in(Store::memory().unwrap(), caps())
}

/// The harness asks to continue the current goal: the turn, or the refusal.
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

fn background(s: &mut Sim, sid: &SessionId, tasks: &[&str]) {
    let tasks = tasks.iter().map(|t| (*t).to_string()).collect();
    s.event(sid, AdapterEvent::Background { tasks });
}

fn wait(s: &mut Sim, on: WaitCondition, deadline_ms: Option<u64>) -> ControllerReply {
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(
            t,
            &token,
            ControllerOp::GoalWait {
                reason: "CI of the PR runs".into(),
                on,
                deadline_ms,
                every_ms: None,
            },
        )
        .unwrap();
    s.drain();
    reply
}

fn waiting(s: &Sim) -> Option<String> {
    s.obs().conversations[0].goal_waiting.clone()
}

fn turns(s: &Sim) -> usize {
    s.obs().turns.len()
}

/// The core's own turn, prepared for the session: its one input.
fn woken(s: &mut Sim, sid: &SessionId) -> Option<(TurnId, TurnInput)> {
    let (turn, mut inputs) = s.take_prepare(sid)?;
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    Some((turn, inputs.remove(0)))
}

fn idle_outcome(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    s.event(
        sid,
        AdapterEvent::Outcome {
            turn: turn.clone(),
            result: TurnResult::Completed {
                parts: vec![ResultPart {
                    text: "sin novedades".into(),
                    audience: None,
                }],
                files: Vec::new(),
            },
            ran_tool: Some(false),
            stopped_early: None,
        },
    );
}

fn prepared_and_committed(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(
            sid,
            |r| matches!(r, Request::Commit { turn: t } if t == turn)
        )
        .is_some()
    );
}

// ---- the harness's background work -------------------------------------

/// Claude Code ends its turn while a background agent runs: the stop hook's
/// continuation request parks the goal instead of opening a turn, however
/// often it asks and however long it waits; the end of the work wakes it,
/// and the next request (the native turn its notification reopened) goes on.
#[test]
fn background_work_parks_the_goal_and_its_end_wakes_it() {
    let (mut s, sid) = with_goal();
    background(&mut s, &sid, &["Review the PR (local_agent)"]);
    let before = turns(&s);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    let line = waiting(&s).expect("the waiting state is shown");
    assert_eq!(
        line,
        "goal waiting: 1 background task of the harness pending, wakes on the end of the \
         harness's background work (Review the PR (local_agent)) or any message"
    );
    let goal = &s.obs().goals[0];
    assert_eq!(goal.status, GoalStatus::Active, "waiting is not paused");
    assert_eq!(goal.waiting.as_ref().map(|w| w.by), Some(WaitBy::Harness));
    for _ in 0..20 {
        assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
        s.advance(30_000);
    }
    assert_eq!(turns(&s), before, "no turn while the goal waits");
    assert!(s.take_prepare(&sid).is_none(), "nor one of the core's own");
    // A second task ends first: still waiting, for the one left.
    background(&mut s, &sid, &["Run the tests (local_bash)"]);
    assert!(waiting(&s).unwrap().contains("Run the tests"));
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    // The last one ends: the harness's notification reopens its turn.
    background(&mut s, &sid, &[]);
    assert_eq!(waiting(&s), None);
    let turn = ask(&mut s, &sid).expect("the woken turn's request goes on");
    s.complete(&sid, &turn, "merged");
    // That continuation took the place of the core's fallback.
    s.advance(200_000);
    assert!(s.take_prepare(&sid).is_none());
}

/// If nothing reopens the turn after the background work ended, the core
/// continues the goal itself once the grace is over.
#[test]
fn the_core_continues_when_no_notification_reopens_the_turn() {
    let (mut s, sid) = with_goal();
    background(&mut s, &sid, &["build"]);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    background(&mut s, &sid, &[]);
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "the harness has its grace");
    s.advance(61_000);
    let (_, input) = woken(&mut s, &sid).expect("the core continues");
    assert!(
        input.text.contains("background work ended"),
        "{}",
        input.text
    );
    assert!(input.text.contains("Continue working on the goal: ship it"));
}

/// Any inbound item wakes a waiting goal: its own turn comes first.
#[test]
fn a_message_wakes_a_waiting_goal() {
    let (mut s, sid) = with_goal();
    background(&mut s, &sid, &["agent"]);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    s.say("c1", "how is it going?");
    assert_eq!(waiting(&s), None);
    s.serve(&sid, "still running");
    // At that turn's end the work is still pending: it waits again.
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    assert!(waiting(&s).is_some());
    // A session request and a module's event are inbound items too.
    s.session_request("c1", "status?");
    assert_eq!(waiting(&s), None);
}

// ---- goal_wait ------------------------------------------------------------

/// The model parks its goal until a time: no continuation before it, then
/// exactly one turn of the core's own that says what woke it.
#[test]
fn goal_wait_until_a_time_wakes_once() {
    let (mut s, sid) = with_goal();
    let reply = wait(&mut s, WaitCondition::Time { after_ms: 90_000 }, None);
    let ControllerReply::Ok { goal: Some(g), .. } = reply else {
        panic!("{reply:?}");
    };
    let line = g.waiting.expect("the reply shows the wait");
    assert!(
        line.starts_with("goal waiting: CI of the PR runs, wakes on time "),
        "{line}"
    );
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none());
    s.advance(31_000);
    let (turn, input) = woken(&mut s, &sid).expect("its time came");
    assert!(
        input
            .text
            .starts_with("[core] The goal's wait is over: its time came")
    );
    assert!(input.text.contains("It waited because: CI of the PR runs."));
    assert!(input.text.contains("Continue working on the goal: ship it"));
    assert!(input.text.contains("goal_wait"));
    assert_eq!(waiting(&s), None);
    prepared_and_committed(&mut s, &sid, &turn);
    s.complete(&sid, &turn, "CI is green");
    s.advance(600_000);
    assert!(s.take_prepare(&sid).is_none(), "once");
}

/// A unit's state is checked by the host for the core, at the wait's pace,
/// one check at a time; a report of another check is not taken.
#[test]
fn goal_wait_on_a_unit_is_checked_by_the_host() {
    let (mut s, sid) = with_goal();
    wait(
        &mut s,
        WaitCondition::Unit {
            unit: "ci-wait.service".into(),
            user: true,
        },
        None,
    );
    s.advance(1_000);
    let (conv, check, watch) = s.watches.pop().expect("the host is asked to check");
    assert_eq!(conv, c("c1"));
    assert_eq!(
        watch,
        Watch::Unit {
            unit: "ci-wait.service".into(),
            user: true
        }
    );
    s.advance(60_000);
    assert!(s.watches.is_empty(), "one check out at a time");
    let t = s.t();
    s.core.watched(t, &c("c1"), check, Ok(None)).unwrap();
    s.drain();
    assert!(s.take_prepare(&sid).is_none());
    s.advance(10_000);
    assert!(s.watches.is_empty(), "not again before its interval");
    s.advance(25_000);
    let (_, check, _) = s.watches.pop().expect("checked again");
    let t = s.t();
    s.core
        .watched(t, &c("c1"), check + 100, Ok(Some("stale".into())))
        .unwrap();
    s.drain();
    assert!(waiting(&s).is_some(), "another check's report is not taken");
    let t = s.t();
    s.core
        .watched(
            t,
            &c("c1"),
            check,
            Ok(Some(
                "unit ci-wait.service is inactive (result success)".into(),
            )),
        )
        .unwrap();
    s.drain();
    assert_eq!(waiting(&s), None);
    let (_, input) = woken(&mut s, &sid).expect("the condition held");
    assert!(
        input
            .text
            .contains("unit ci-wait.service is inactive (result success)")
    );
}

/// A check that could not run is not a wake: it is tried again.
#[test]
fn a_failed_check_is_tried_again() {
    let (mut s, sid) = with_goal();
    wait(
        &mut s,
        WaitCondition::Command {
            argv: vec!["gh".into(), "pr".into(), "checks".into()],
        },
        None,
    );
    s.advance(1_000);
    let (_, check, watch) = s.watches.pop().unwrap();
    assert!(matches!(watch, Watch::Command { workspace, .. } if workspace == "/w/c1"));
    let t = s.t();
    s.core
        .watched(t, &c("c1"), check, Err("gh: not found".into()))
        .unwrap();
    s.drain();
    assert!(waiting(&s).is_some());
    assert!(s.take_prepare(&sid).is_none());
    s.advance(31_000);
    assert_eq!(s.watches.len(), 1);
}

/// A deadline wakes a wait whose condition never held.
#[test]
fn a_deadline_wakes_a_wait_anyway() {
    let (mut s, sid) = with_goal();
    wait(&mut s, WaitCondition::Message, Some(120_000));
    assert!(waiting(&s).unwrap().contains(" or at "));
    s.advance(100_000);
    assert!(s.take_prepare(&sid).is_none());
    s.advance(21_000);
    let (_, input) = woken(&mut s, &sid).expect("the deadline");
    assert!(
        input.text.contains("its deadline was reached"),
        "{}",
        input.text
    );
}

/// No active goal, a paused one, or arguments out of bounds: refused.
#[test]
fn goal_wait_needs_an_active_goal_and_sane_arguments() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), caps());
    s.conversation("c1", "alpha");
    let refused = |r: ControllerReply| match r {
        ControllerReply::Refused { reason } => reason,
        ok @ ControllerReply::Ok { .. } => panic!("{ok:?}"),
    };
    assert_eq!(
        refused(wait(&mut s, WaitCondition::Message, None)),
        ControllerRefusal::NoGoal
    );
    let (mut s, _) = with_goal();
    for on in [
        WaitCondition::Time { after_ms: 10 },
        WaitCondition::Unit {
            unit: "--all".into(),
            user: false,
        },
        WaitCondition::File {
            path: "relative/path".into(),
        },
        WaitCondition::Command { argv: Vec::new() },
    ] {
        assert_eq!(
            refused(wait(&mut s, on, None)),
            ControllerRefusal::InvalidArguments
        );
    }
    assert_eq!(waiting(&s), None);
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(
        refused(wait(&mut s, WaitCondition::Message, None)),
        ControllerRefusal::Paused
    );
}

/// A pause ends the wait (the human decides what comes next); so does the
/// human's resume of a waiting goal, which goes on at once.
#[test]
fn a_pause_or_a_human_resume_ends_the_wait() {
    let (mut s, sid) = with_goal();
    wait(&mut s, WaitCondition::Message, None);
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(s.obs().goals[0].waiting.is_none());
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    wait(&mut s, WaitCondition::Message, None);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    assert_eq!(waiting(&s), None);
    assert!(ask(&mut s, &sid).is_ok());
}

/// A harness with no native goal (no stop hook asks) is still woken by a
/// wait it asked for: the wake is the core's, for every harness.
#[test]
fn a_wait_wakes_a_harness_without_a_native_goal() {
    let plain = Capabilities {
        native_goal: None,
        ..caps()
    };
    let (mut s, sid) = with_goal_in(Store::memory().unwrap(), plain);
    wait(&mut s, WaitCondition::Time { after_ms: 5_000 }, None);
    s.advance(6_000);
    let (_, input) = woken(&mut s, &sid).expect("woken");
    assert!(input.text.contains("its time came"));
}

// ---- the safety net -----------------------------------------------------

/// A continuation that ran no tool does not get another one at once: the
/// goal waits, twice as long after each one in a row, capped. A turn that
/// works ends the streak.
#[test]
fn an_idle_continuation_backs_off_exponentially() {
    let (mut s, sid) = with_goal();
    let turn = ask(&mut s, &sid).expect("granted");
    idle_outcome(&mut s, &sid, &turn);
    let w = s.obs().goals[0].waiting.clone().expect("it waits");
    assert_eq!(w.by, WaitBy::Core);
    assert_eq!(w.reason, "the last continuation ran no tool");
    assert_eq!(
        w.on,
        WakeOn::Time {
            at: Timestamp(s.now + BACKOFF)
        }
    );
    // The stop hook asks right after: refused, no turn.
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    let mut expected = BACKOFF;
    for n in 2..=4u32 {
        s.advance(expected - 1_000);
        assert!(s.take_prepare(&sid).is_none(), "not before {expected} ms");
        s.advance(1_000);
        let (turn, input) = woken(&mut s, &sid).expect("re-checked");
        assert!(input.text.contains("ran no tool"), "{}", input.text);
        prepared_and_committed(&mut s, &sid, &turn);
        idle_outcome(&mut s, &sid, &turn);
        let w = s.obs().goals[0].waiting.clone().expect("it waits again");
        assert_eq!(w.reason, format!("the last {n} continuations ran no tool"));
        expected *= 2;
        assert_eq!(
            w.on,
            WakeOn::Time {
                at: Timestamp(s.now + expected)
            }
        );
    }
    // The fifth idle one meets the loop brake, the last resort.
    s.advance(expected);
    let (turn, _) = woken(&mut s, &sid).expect("re-checked");
    prepared_and_committed(&mut s, &sid, &turn);
    idle_outcome(&mut s, &sid, &turn);
    assert!(s.obs().goals[0].waiting.is_none());
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
}

/// A continuation that ran a tool, or whose adapter does not say, is not
/// backed off.
#[test]
fn a_working_continuation_is_not_backed_off() {
    let (mut s, sid) = with_goal();
    let turn = ask(&mut s, &sid).unwrap();
    s.complete(&sid, &turn, "unknown");
    assert!(s.obs().goals[0].waiting.is_none());
    let turn = ask(&mut s, &sid).unwrap();
    s.event(
        &sid,
        AdapterEvent::Outcome {
            turn,
            result: TurnResult::Completed {
                parts: Vec::new(),
                files: Vec::new(),
            },
            ran_tool: Some(true),
            stopped_early: None,
        },
    );
    assert!(s.obs().goals[0].waiting.is_none());
    assert!(ask(&mut s, &sid).is_ok());
}

// ---- restart --------------------------------------------------------------

fn restart(s: Sim, path: &Path, sid: &SessionId) -> Sim {
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, cfg(), caps(), now);
    s.boot(sid);
    s
}

/// A waiting goal resumes as waiting after a restart: not as an active goal
/// the core continues by itself.
#[test]
fn a_waiting_goal_stays_waiting_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal_in(Store::open(&path).unwrap(), caps());
    wait(&mut s, WaitCondition::Time { after_ms: 300_000 }, None);
    let line = waiting(&s);
    let mut s = restart(s, &path, &sid);
    assert_eq!(waiting(&s), line, "the wait is stored");
    s.advance(5_000);
    assert!(
        s.take_prepare(&sid).is_none(),
        "no resume of a waiting goal"
    );
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    // Its time is the stored one.
    s.advance(300_000);
    let (_, input) = woken(&mut s, &sid).expect("woken at its stored time");
    assert!(input.text.contains("its time came"));
}

/// Background work ends with the worker that ran it: after a restart nothing
/// would report its end, so the wait becomes a timed re-check.
#[test]
fn a_background_wait_becomes_a_timed_recheck_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal_in(Store::open(&path).unwrap(), caps());
    background(&mut s, &sid, &["agent"]);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    let mut s = restart(s, &path, &sid);
    assert!(waiting(&s).unwrap().contains("background"));
    s.advance(1_000);
    let w = s.obs().goals[0].waiting.clone().expect("still waiting");
    assert!(matches!(w.on, WakeOn::Time { .. }), "{w:?}");
    assert!(w.reason.contains("ended with the worker"), "{}", w.reason);
    s.advance(BACKOFF);
    assert!(woken(&mut s, &sid).is_some(), "checked again");
}
