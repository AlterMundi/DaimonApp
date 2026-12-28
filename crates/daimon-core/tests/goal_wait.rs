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

/// The goal of [`with_goal`], as it was set, at work and waiting for nothing.
fn same_goal(s: &Sim) {
    let goals = s.obs().goals;
    let [g] = &goals[..] else {
        panic!("not one goal: {goals:?}");
    };
    let is = (g.objective.as_str(), g.revision, g.status);
    assert_eq!(is, ("ship it", 1, GoalStatus::Active));
    assert!(g.waiting.is_none(), "{g:?}");
}

fn background(s: &mut Sim, sid: &SessionId, tasks: &[&str]) {
    let tasks = tasks.iter().map(|t| (*t).to_string()).collect();
    s.event(
        sid,
        AdapterEvent::Background {
            reading: Vec::new(),
            tasks,
            ids: Vec::new(),
            ended: Vec::new(),
            told: Vec::new(),
        },
    );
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

/// The same from inside the goal's own step, which the core started: no stop
/// hook asks on that harness.
fn wait_in_its_step(s: &mut Sim, sid: &SessionId, on: WaitCondition) {
    let (turn, _) = s.start(sid);
    wait(s, on, None);
    s.complete(sid, &turn, "I wait");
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

/// A harness ends its turn while a background agent runs: the stop hook's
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
         harness's background work (Review the PR (local_agent)) or at 1970-01-01T02:00:01Z \
         or any message",
        "a wait for background work has its deadline"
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
    // That continuation took the place of the core's own. The harness did not
    // say that it told the model of either task: the core does, once each.
    s.advance(200_000);
    let mut read = Vec::new();
    while read.len() < 2 {
        let (turn, inputs) = s.start(&sid);
        read.extend(inputs.into_iter().map(|i| i.text));
        s.complete(&sid, &turn, "read");
        s.advance(1);
    }
    assert_eq!(read.len(), 2, "{read:?}");
    for task in ["Review the PR (local_agent)", "Run the tests (local_bash)"] {
        let named = format!("Your worker «{task}»");
        let told = read.iter().filter(|t| t.contains(&named)).count();
        assert_eq!(told, 1, "each task's own end, once: {read:?}");
    }
    same_goal(&s);
    s.advance(200_000);
    assert!(s.take_prepare(&sid).is_none());
}

/// If nothing reopens the turn after the background work ended, the core
/// tells the end itself once the grace is over, and the goal goes on with that
/// one turn.
#[test]
fn the_core_continues_when_no_notification_reopens_the_turn() {
    let (mut s, sid) = with_goal();
    background(&mut s, &sid, &["build"]);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    background(&mut s, &sid, &[]);
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "the harness has its grace");
    s.advance(61_000);
    let (turn, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("«build»"), "{inputs:?}");
    s.complete(&sid, &turn, "it is built");
    s.advance(200_000);
    assert!(s.take_prepare(&sid).is_none(), "one turn, not two");
    same_goal(&s);
    assert!(ask(&mut s, &sid).is_ok(), "the goal goes on");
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
    let since = s.t();
    s.core.ask_why_a_unit_ended(Box::new(move |unit, from| {
        (unit == "ci-wait.service" && from >= since).then(|| "It ended by expiry".into())
    }));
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
            .contains("unit ci-wait.service is inactive (result success). It ended by expiry")
    );
}

/// A check that could not run is not a wake: it is tried again.
#[test]
fn a_failed_check_is_tried_again() {
    let (mut s, sid) = with_goal();
    wait(
        &mut s,
        WaitCondition::File {
            path: "/run/ci/done".into(),
        },
        None,
    );
    s.advance(1_000);
    let (_, check, watch) = s.watches.pop().unwrap();
    assert!(matches!(watch, Watch::File { path, .. } if path == "/run/ci/done"));
    // Also what the host reports when it has no thread to run the check.
    let t = s.t();
    s.core
        .watched(t, &c("c1"), check, Err("no thread for the check".into()))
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

/// No goal, or arguments out of bounds: refused. A paused goal waits too:
/// the session manages its own goal whatever its state (Nicolás,
/// 2026-12-22), so `goal_wait` resumes it to wait.
#[test]
fn goal_wait_needs_an_active_goal_and_sane_arguments() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), caps());
    s.conversation("c1", "alpha");
    let refused = |r: ControllerReply| match r {
        ControllerReply::Refused { reason } => reason,
        other => panic!("{other:?}"),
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
    let reply = wait(&mut s, WaitCondition::Message, None);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    assert!(waiting(&s).is_some());
    assert_eq!(s.obs().goals[0].paused_by, None);
}

/// A wait is one only once it is taken: one of several that cannot be leaves
/// none, and a goal that the person paused as they left it.
#[test]
fn a_wait_that_is_refused_changes_nothing() {
    let (mut s, _) = with_goal();
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    let before = s.obs().goals[0].clone();
    let unit = || WaitCondition::Unit {
        unit: "fine.service".into(),
        user: true,
    };
    let path = "not/absolute".into();
    let both = WaitCondition::All {
        of: vec![unit(), WaitCondition::File { path }],
    };
    let reply = wait(&mut s, both, None);
    let ControllerReply::Refused { reason } = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(reason, ControllerRefusal::InvalidArguments);
    assert_eq!(s.obs().goals[0], before);
    assert!(s.core.awaited_units().is_empty());
    let reply = wait(&mut s, unit(), None);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    assert_eq!(s.core.awaited_units(), ["fine.service".to_owned()].into());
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
    // The resumed goal goes on in the core's own turn, once the stop hook of
    // the turn just served had its grace (1 s).
    s.advance(1_000);
    let (turn, input) = woken(&mut s, &sid).expect("continued after the resume");
    assert_eq!(
        input.text,
        daimon_core::contract::continuation_prompt("ship it")
    );
    prepared_and_committed(&mut s, &sid, &turn);
    idle_outcome(&mut s, &sid, &turn);
    s.drain();
    wait(&mut s, WaitCondition::Message, None);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    assert_eq!(waiting(&s), None);
    // It goes on in the core's own turn after the grace: no stop hook of an
    // idle harness would ask.
    s.advance(1_000);
    let (_, input) = woken(&mut s, &sid).expect("continued");
    assert!(
        input.text.contains("a person resumed the goal"),
        "{}",
        input.text
    );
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
    wait_in_its_step(&mut s, &sid, WaitCondition::Time { after_ms: 5_000 });
    s.advance(6_000);
    let (_, input) = woken(&mut s, &sid).expect("woken");
    assert!(input.text.contains("its time came"));
}

// ---- the safety net -----------------------------------------------------

/// A continuation that ran no tool and says the same again ("sin
/// novedades") does not get another one at once: the goal waits, twice as
/// long after each one in a row, capped. The first one, and one that says
/// something new, go on as before (the absence of tools is a weak signal).
#[test]
fn a_repeated_idle_continuation_backs_off_exponentially() {
    let (mut s, sid) = with_goal();
    let turn = ask(&mut s, &sid).expect("granted");
    idle_outcome(&mut s, &sid, &turn);
    assert!(s.obs().goals[0].waiting.is_none(), "one alone says nothing");
    let turn = ask(&mut s, &sid).expect("granted");
    idle_outcome(&mut s, &sid, &turn);
    let w = s.obs().goals[0]
        .waiting
        .clone()
        .expect("the same again: it waits");
    assert_eq!(w.by, WaitBy::Core);
    assert_eq!(
        w.reason,
        "the last 2 continuations ran no tool and said nothing new"
    );
    assert_eq!(
        w.on,
        WakeOn::Time {
            at: Timestamp(s.now + BACKOFF)
        }
    );
    // The stop hook asks right after: refused, no turn.
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    let mut expected = BACKOFF;
    for n in 3..=4u32 {
        s.advance(expected - 1_000);
        assert!(s.take_prepare(&sid).is_none(), "not before {expected} ms");
        s.advance(1_000);
        let (turn, input) = woken(&mut s, &sid).expect("re-checked");
        assert!(input.text.contains("said nothing new"), "{}", input.text);
        prepared_and_committed(&mut s, &sid, &turn);
        idle_outcome(&mut s, &sid, &turn);
        let w = s.obs().goals[0].waiting.clone().expect("it waits again");
        assert_eq!(
            w.reason,
            format!("the last {n} continuations ran no tool and said nothing new")
        );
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

/// Decision (a): continuations that run no tool but say something new each
/// time are treated as before the back-off: granted at once, and paused only
/// by the loop brake's idle bound.
#[test]
fn text_only_steps_are_not_slowed_by_the_back_off() {
    let (mut s, sid) = with_goal();
    for n in 1..=5 {
        let turn = ask(&mut s, &sid).unwrap_or_else(|r| panic!("step {n} refused: {r:?}"));
        s.event(
            &sid,
            AdapterEvent::Outcome {
                turn,
                result: TurnResult::Completed {
                    parts: vec![ResultPart {
                        text: format!("Section {} drafted: {}", n, "abcdefgh".get(..n).unwrap()),
                        audience: None,
                    }],
                    files: Vec::new(),
                },
                ran_tool: Some(false),
                stopped_early: None,
            },
        );
        assert!(s.obs().goals[0].waiting.is_none(), "step {n} was slowed");
        s.advance(30_000);
    }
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
/// would report its end, so the core tells it, and the goal goes on.
#[test]
fn a_background_wait_ends_with_the_worker_that_ran_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal_in(Store::open(&path).unwrap(), caps());
    background(&mut s, &sid, &["agent"]);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    let mut s = restart(s, &path, &sid);
    assert!(waiting(&s).unwrap().contains("background"));
    s.advance(1_000);
    assert_eq!(waiting(&s), None);
    let (_, input) = woken(&mut s, &sid).expect("told at once");
    assert!(
        input.text.contains("«agent»") && input.text.contains("is gone"),
        "{}",
        input.text
    );
    same_goal(&s);
}

// ---- review round 3 (#1798): the wake is durable and bound to its revision ----

/// Finding 1: a wake is bound to the goal revision it woke at. The goal is
/// replaced while a hold keeps the wake's turn from starting: no turn ever
/// carries the old goal's evidence or objective.
#[test]
fn a_replaced_goal_never_receives_the_old_wake() {
    let (mut s, sid) = with_goal();
    wait(&mut s, WaitCondition::Time { after_ms: 5_000 }, None);
    let t = s.t();
    let hold = s
        .core
        .place_hold(
            t,
            &daimon_core::model::HoldScope::Conversation { id: c("c1") },
            "test".into(),
            "test".into(),
            600_000,
            false,
        )
        .unwrap();
    s.advance(6_000);
    assert!(s.obs().goals[0].woken.is_some(), "the wake is stored");
    assert!(s.take_prepare(&sid).is_none(), "held");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write the docs".into(), human())
        .unwrap();
    s.drain();
    let t = s.t();
    s.core.release_hold(t, &hold).unwrap();
    s.drain();
    s.advance(60_000);
    while let Some((_, inputs)) = s.take_prepare(&sid) {
        for input in inputs {
            assert!(!input.text.contains("CI of the PR runs"), "{}", input.text);
            assert!(!input.text.contains("ship it"), "{}", input.text);
        }
    }
    // The old wake is void; the new goal's own (armed when it was set) is
    // all that is left, carried by its continuation.
    let g = &s.obs().goals[0];
    assert!(
        g.woken
            .as_ref()
            .is_none_or(|w| w.eligible && w.revision == g.revision),
        "the old wake is void: {:?}",
        g.woken
    );
}

/// Finding 2: a pause between the wake turn's Prepare and its Prepared:
/// the turn is withdrawn, nothing is committed.
#[test]
fn a_pause_before_commit_withdraws_the_wake_turn() {
    let (mut s, sid) = with_goal();
    wait(&mut s, WaitCondition::Time { after_ms: 5_000 }, None);
    s.advance(6_000);
    let (turn, _) = woken(&mut s, &sid).expect("prepared");
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_none(),
        "nothing committed for a paused goal"
    );
    assert!(
        s.take_request(
            &sid,
            |r| matches!(r, Request::Interrupt { turn: t } if t == &turn)
        )
        .is_some(),
        "the adapter drops what it prepared"
    );
    let t = s.obs().turns.into_iter().find(|t| t.id == turn).unwrap();
    assert_eq!(t.state, "withdrawn", "{t:?}");
}

/// Finding 2, same piece: a goal replaced between Prepare and Prepared.
#[test]
fn a_new_goal_before_commit_withdraws_the_continuation() {
    let (mut s, sid) = with_goal();
    wait(&mut s, WaitCondition::Time { after_ms: 5_000 }, None);
    s.advance(6_000);
    let (turn, _) = woken(&mut s, &sid).expect("prepared");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "something else".into(), human())
        .unwrap();
    s.drain();
    s.event(&sid, AdapterEvent::Prepared { turn });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_none()
    );
}

fn plain() -> Capabilities {
    Capabilities {
        native_goal: None,
        ..caps()
    }
}

/// Finding 3 (i): the core restarts between the wake turn's Prepare and its
/// Commit, on a harness without a native goal: the wake is not lost.
#[test]
fn a_wake_survives_a_restart_before_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal_in(Store::open(&path).unwrap(), plain());
    wait_in_its_step(&mut s, &sid, WaitCondition::Time { after_ms: 5_000 });
    s.advance(6_000);
    assert!(woken(&mut s, &sid).is_some(), "prepared, never committed");
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, cfg(), plain(), now);
    s.boot(&sid);
    s.advance(10_000);
    let (_, input) = woken(&mut s, &sid).expect("the wake is carried again");
    assert!(input.text.contains("its time came"), "{}", input.text);
}

/// Finding 3 (ii): the wake turn is refused before any work (busy, quota):
/// the next one carries the wake, on a harness without a native goal.
#[test]
fn a_wake_refused_before_work_is_carried_again() {
    let (mut s, sid) = with_goal_in(Store::memory().unwrap(), plain());
    wait_in_its_step(&mut s, &sid, WaitCondition::Time { after_ms: 5_000 });
    s.advance(6_000);
    let (turn, _) = woken(&mut s, &sid).unwrap();
    prepared_and_committed(&mut s, &sid, &turn);
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: daimon_core::model::RefusalReason::Busy,
            reset: None,
        },
    );
    assert!(s.obs().goals[0].woken.is_some(), "not taken");
    s.advance(10 * 60 * 1000);
    let (turn, input) = woken(&mut s, &sid).expect("carried again");
    assert!(input.text.contains("its time came"));
    prepared_and_committed(&mut s, &sid, &turn);
    s.complete(&sid, &turn, "done");
    assert!(s.obs().goals[0].woken.is_none(), "taken once it ran");
    // The goal's next step is an ordinary one.
    let (_, input) = woken(&mut s, &sid).expect("the goal goes on");
    assert!(!input.text.contains("its time came"), "{}", input.text);
}

/// Finding 3 (iii): a person resumes a waiting goal on a harness without a
/// native goal (no stop hook would ask): the core continues it.
#[test]
fn a_person_resuming_a_waiting_goal_continues_it_on_every_harness() {
    let (mut s, sid) = with_goal_in(Store::memory().unwrap(), plain());
    wait_in_its_step(&mut s, &sid, WaitCondition::Message);
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    let (_, input) = woken(&mut s, &sid).expect("continued");
    assert!(
        input.text.contains("a person resumed the goal"),
        "{}",
        input.text
    );
}

/// Finding 4: a stop with a check out is not confirmed until the check
/// ends; the check is cancelled and its report not taken.
#[test]
fn a_stop_waits_for_and_cancels_a_check_out() {
    let (mut s, _) = with_goal();
    wait(
        &mut s,
        WaitCondition::Unit {
            unit: "ci.service".into(),
            user: false,
        },
        None,
    );
    s.advance(1_000);
    let (_, check, _) = s.watches.pop().expect("a check out");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(s.unwatched, vec![check], "the host is told to cancel it");
    let state = |s: &Sim| s.obs().conversations[0].stop_state.clone();
    assert_eq!(state(&s).as_deref(), Some("stopping"));
    let t = s.t();
    s.core
        .watched(
            t,
            &c("c1"),
            check,
            Ok(Some("unit ci.service is inactive".into())),
        )
        .unwrap();
    s.drain();
    assert_eq!(state(&s).as_deref(), Some("stopped"));
    assert!(
        s.obs().goals[0].woken.is_none(),
        "a cancelled check wakes nothing"
    );
}

/// Finding 4: a wait replaced while its check is out: no second check runs
/// beside it, and the old one's report is not taken.
#[test]
fn a_replaced_wait_never_runs_two_checks_at_once() {
    let (mut s, sid) = with_goal();
    wait(
        &mut s,
        WaitCondition::Unit {
            unit: "a.service".into(),
            user: false,
        },
        None,
    );
    s.advance(1_000);
    let (_, first, _) = s.watches.pop().unwrap();
    wait(
        &mut s,
        WaitCondition::File {
            path: "/run/b".into(),
        },
        None,
    );
    assert_eq!(s.unwatched, vec![first]);
    s.advance(60_000);
    assert!(s.watches.is_empty(), "not beside the one out");
    let t = s.t();
    s.core
        .watched(t, &c("c1"), first, Ok(Some("a is inactive".into())))
        .unwrap();
    s.drain();
    assert!(
        waiting(&s).unwrap().contains("/run/b"),
        "the old report is not taken"
    );
    assert!(s.take_prepare(&sid).is_none());
    s.advance(1_000);
    let (_, _, watch) = s.watches.pop().expect("the new wait is checked");
    assert!(matches!(watch, Watch::File { .. }));
}

/// Finding 5: a wait for background work always has a deadline: if the harness
/// died without its worker and nothing reports the end, the goal is checked
/// again then.
#[test]
fn a_background_wait_is_timeboxed() {
    let mut config = cfg();
    config.wait_background_max_ms = 30 * 60 * 1000;
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    s.drain();
    background(&mut s, &sid, &["agent"]);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    assert!(waiting(&s).unwrap().contains(" or at "));
    s.advance(29 * 60 * 1000);
    assert!(s.take_prepare(&sid).is_none());
    s.advance(61_000);
    let (_, input) = woken(&mut s, &sid).expect("checked again at its deadline");
    assert!(input.text.contains("deadline"), "{}", input.text);
}

// ---- review of #1798, round 4 ---------------------------------------------

/// A host clock the test moves.
#[derive(Clone)]
struct TestClock(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl daimon_core::ids::Clock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }
}

impl TestClock {
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, std::sync::atomic::Ordering::Relaxed);
    }
}

struct NoAdapter;

impl daimon_core::host::Launcher for NoAdapter {
    fn command(
        &self,
        _: &SessionId,
        _: &daimon_core::ids::HarnessName,
    ) -> Option<std::process::Command> {
        None
    }
}

/// A goal waiting for a file that is already there, in a real host whose
/// check of it is out: the host and its clock.
fn host_with_check_out(dir: &Path) -> (daimon_core::host::Host, TestClock) {
    let (mut s, _) = with_goal();
    let path = dir.join("done");
    std::fs::write(&path, b"done").unwrap();
    wait(
        &mut s,
        WaitCondition::File {
            path: path.display().to_string(),
        },
        None,
    );
    assert!(s.watches.is_empty(), "no check out before the host's");
    let clock = TestClock(std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
        s.now + 1_000,
    )));
    let mut host =
        daimon_core::host::Host::new(s.core, Box::new(NoAdapter), Box::new(clock.clone()));
    host.step(std::time::Duration::ZERO).unwrap();
    assert_eq!(checks_started(&host), 1, "{:?}", host.trace);
    (host, clock)
}

fn checks_started(host: &daimon_core::host::Host) -> usize {
    host.trace
        .iter()
        .filter(|l| l.starts_with("?? c1 watch"))
        .count()
}

/// The check's thread has reported: its end waits on the host's queue.
fn let_the_check_end() {
    std::thread::sleep(std::time::Duration::from_millis(300));
}

/// Steps the host through ten simulated minutes.
fn ten_minutes(host: &mut daimon_core::host::Host, clock: &TestClock) {
    for _ in 0..20 {
        clock.advance(30_000);
        host.step(std::time::Duration::from_millis(5)).unwrap();
    }
}

/// Finding 1 (review of #1798, round 4): a check in flight, a Stop that cancels
/// it, and the record of its end fails. The host already let the check go;
/// the core rolled back and still counts it out. The end is held and its
/// record retried, so the Stop is confirmed, and the check is never run
/// again for it.
#[test]
fn a_failed_record_of_a_check_end_never_blocks_a_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (mut host, clock) = host_with_check_out(dir.path());
    let t = host.now();
    host.core.stop(t, &c("c1"), &human()).unwrap();
    host.apply();
    let state = |h: &daimon_core::host::Host| h.core.observe().conversations[0].stop_state.clone();
    assert_eq!(state(&host).as_deref(), Some("stopping"));
    let_the_check_end();
    host.core.inject_commit_failures(1);
    host.step(std::time::Duration::from_millis(500)).unwrap();
    ten_minutes(&mut host, &clock);
    assert_eq!(state(&host).as_deref(), Some("stopped"), "{:?}", host.trace);
    assert_eq!(checks_started(&host), 1, "the check is not repeated");
}

/// Finding 1, without a Stop: the condition held, the record of that failed.
/// The held end is recorded on a later step and wakes the goal; the check is
/// not run again.
#[test]
fn a_failed_record_of_a_held_condition_still_wakes_the_goal() {
    let dir = tempfile::tempdir().unwrap();
    let (mut host, clock) = host_with_check_out(dir.path());
    let_the_check_end();
    host.core.inject_commit_failures(1);
    host.step(std::time::Duration::from_millis(500)).unwrap();
    ten_minutes(&mut host, &clock);
    let obs = host.core.observe();
    assert_eq!(obs.conversations[0].goal_waiting, None, "{:?}", host.trace);
    assert_eq!(checks_started(&host), 1, "the check is not repeated");
}

/// Finding 2 (review of #1798, round 4): a continuation of objective A runs; a
/// person replaces it with B; from A's turn the model calls
/// `goal_wait(message)`. It is refused (`goal_changed`): B does not wait for
/// A's task, and the next continuation of B is not refused as waiting.
#[test]
fn an_older_continuation_never_parks_a_new_objective() {
    let (mut s, sid) = with_goal();
    let turn = ask(&mut s, &sid).expect("a continuation of A");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "new objective".into(), human())
        .unwrap();
    s.drain();
    let reply = wait(&mut s, WaitCondition::Message, None);
    assert_eq!(
        reply,
        ControllerReply::Refused {
            reason: ControllerRefusal::GoalChanged
        }
    );
    assert_eq!(waiting(&s), None, "B does not wait for A's task");
    for op in [
        ControllerOp::GoalSet {
            objective: "A again".into(),
        },
        ControllerOp::GoalClear,
    ] {
        let token = s.core.controller_token(&c("c1")).unwrap();
        let t = s.t();
        let reply = s.core.controller(t, &token, op).unwrap();
        assert_eq!(
            reply,
            ControllerReply::Refused {
                reason: ControllerRefusal::GoalChanged
            }
        );
    }
    assert_eq!(s.obs().goals[0].objective, "new objective");
    idle_outcome(&mut s, &sid, &turn);
    assert_eq!(waiting(&s), None, "A's end parks nothing of B");
    assert!(ask(&mut s, &sid).is_ok(), "B continues");
}

/// A continuation that changes its own goal works for it from then on: it
/// can still park it.
#[test]
fn a_continuation_that_sets_its_goal_can_park_it() {
    let (mut s, sid) = with_goal();
    let _turn = ask(&mut s, &sid).expect("a continuation");
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(
            t,
            &token,
            ControllerOp::GoalSet {
                objective: "ship it, then the docs".into(),
            },
        )
        .unwrap();
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    let reply = wait(&mut s, WaitCondition::Message, None);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    assert!(waiting(&s).is_some());
}

// ---- a handover keeps a goal's wait (#1823 review) --------------------------

fn spaced(space: &str) -> CoreConfig {
    CoreConfig {
        id_space: space.into(),
        ..cfg()
    }
}

/// A goal parked on a future time, after a settled human message and a
/// routine original, moves to an empty core: the import restores history
/// and wakes nothing (a clean verify, the same wait, no wake); fresh
/// evidence on the new core wakes it once.
#[test]
fn an_import_keeps_a_goal_wait_and_fresh_evidence_wakes_it_once() {
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let sid = a.conversation("c1", "alpha");
    a.say("c1", "start");
    a.serve(&sid, "started");
    let t = a.t();
    a.core
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    a.drain();
    wait(
        &mut a,
        WaitCondition::Time {
            after_ms: 3_600_000,
        },
        None,
    );
    a.routine("c1", "[attention] incidents changed");
    let (turn, _) = a.start(&sid);
    a.complete(&sid, &turn, "noted");
    let parked = a.obs().goals[0].waiting.clone();
    assert!(parked.is_some(), "routine attention left the wait");
    let t = a.t();
    a.core.hold_for_handover(t, &c("c1"), "test").unwrap();
    let bundle = a.core.export_conversation(&c("c1")).unwrap();

    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    b.drain();
    assert!(
        b.core.verify_conversation(&bundle).unwrap().is_empty(),
        "the import changed nothing (the goal's wait included)"
    );
    let goal = b.obs().goals[0].clone();
    assert_eq!(goal.waiting, parked, "the wait is the same");
    assert!(goal.woken.is_none(), "no false wake");

    let t = a.t();
    a.core.retire_conversation(t, &c("c1"), "moved").unwrap();
    let t = b.t();
    b.core.activate_conversation(t, &c("c1"), "test").unwrap();
    b.drain();
    b.boot(&sid);
    b.advance(60_000);
    assert!(
        b.take_prepare(&sid).is_none(),
        "nothing runs: it still waits"
    );
    assert_eq!(b.obs().goals[0].waiting, parked);
    // Fresh evidence on the new core (past the imported dedup keys): the
    // one real wake.
    b.seq = 1_000;
    b.say("c1", "CI is green");
    assert!(b.obs().goals[0].waiting.is_none(), "evidence ends the wait");
    let (turn, inputs) = b.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].text, "CI is green");
    b.complete(&sid, &turn, "merging");
}

/// Review of #1881, round 2 (follow-up): a goal the session sets during a
/// turn that leaves background work pending, the hook silent: the core's own
/// continuation parks it as a hook's request would, and the work's end wakes
/// it, once.
#[test]
fn the_cores_continuation_parks_behind_background_work() {
    let (mut s, sid) = with_goal();
    let first = ask(&mut s, &sid).unwrap();
    s.complete(&sid, &first, "step");
    s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    s.event(
        &sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op: ControllerOp::GoalSet {
                objective: "ship the build".into(),
            },
        },
    );
    let _ = s.take_request(&sid, |r| matches!(r, Request::Controller { .. }));
    background(&mut s, &sid, &["build"]);
    s.complete(&sid, &turn, "building");
    s.advance(10_000);
    assert!(s.take_prepare(&sid).is_none(), "not beside the build");
    assert!(waiting(&s).is_some(), "parked behind the build");
    background(&mut s, &sid, &[]);
    // After the harness's grace for its own notification (as above).
    s.advance(121_000);
    assert!(woken(&mut s, &sid).is_some(), "its end wakes it");
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none(), "once");
}

/// The person edits the goal while a continuation of it runs: what that one
/// says is of the former goal, and the first of the new one, in the same
/// words, is not a repetition.
#[test]
fn what_the_former_goal_said_does_not_make_an_edited_one_wait() {
    let (mut s, sid) = with_goal();
    let turn = ask(&mut s, &sid).expect("granted");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it in Spanish".into(), human())
        .unwrap();
    s.drain();
    idle_outcome(&mut s, &sid, &turn);
    let turn = ask(&mut s, &sid).expect("the edited goal goes on");
    idle_outcome(&mut s, &sid, &turn);
    assert!(s.obs().goals[0].waiting.is_none(), "one alone says nothing");
    let turn = ask(&mut s, &sid).expect("granted");
    idle_outcome(&mut s, &sid, &turn);
    assert!(s.obs().goals[0].waiting.is_some(), "the same again");
}
