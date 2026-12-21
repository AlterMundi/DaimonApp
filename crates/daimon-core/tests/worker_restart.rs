//! A worker's restart at rest, for a model or an effort a person chose
//! (#1825), and a renewal of the session (`/new`), as the review probed them
//! (#1846): neither ends a worker whose harness may still run, or report on,
//! work of its own in the background; a restart asked while the worker opens
//! is arranged on it, so no message is prepared on the worker it replaces.

mod common;

use common::{Sim, c, config, human};
use daimon_core::CoreError;
use daimon_core::contract::{
    AdapterEvent, ContinuationDecision, ContinuationRefusal, Request, SteerAck,
};
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{RefusalReason, TurnResult};
use daimon_core::{CoreConfig, Store};

fn cfg() -> CoreConfig {
    CoreConfig {
        wait_background_grace_ms: 120_000,
        ..config()
    }
}

/// A goal a human set, after one answered human message.
fn with_goal() -> (Sim, SessionId) {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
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
            ContinuationDecision::Continue { turn, .. } => Ok(turn),
            ContinuationDecision::Refuse { reason } => Err(reason),
        },
        other => panic!("no decision: {other:?}"),
    }
}

fn background(s: &mut Sim, sid: &SessionId, tasks: &[&str]) {
    let tasks = tasks.iter().map(|t| (*t).to_string()).collect();
    s.event(
        sid,
        AdapterEvent::Background {
            tasks,
            outside: false,
        },
    );
}

fn restart(s: &mut Sim) -> Option<String> {
    let t = s.t();
    let waits = s.core.restart_worker_at_rest(t, &c("c1")).unwrap();
    s.drain();
    waits
}

fn ended(s: &Sim, sid: &SessionId) -> bool {
    s.ended.contains(sid)
}

/// The review's first probe: a goal waits for a local agent in the
/// background; the restart is arranged, and the worker is not ended while
/// the task runs, nor once the list is empty while the harness has yet to
/// bring its result back to the native turn. The harness's own turn takes
/// it, once, on the same worker; the worker is ended after it.
#[test]
fn a_restart_waits_for_the_harness_background_work_and_its_report() {
    let (mut s, sid) = with_goal();
    background(&mut s, &sid, &["Review the PR (local_agent)"]);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    let waits = restart(&mut s).expect("the restart waits");
    assert!(waits.contains("Review the PR"), "{waits}");
    assert!(!ended(&s, &sid), "ended under its background work");
    s.advance(60_000);
    assert!(!ended(&s, &sid));
    // The task ended: the list is empty, its result not reported yet.
    background(&mut s, &sid, &[]);
    assert!(
        !ended(&s, &sid),
        "ended before the harness reported the result"
    );
    // The harness's notification reopens the native turn, on this worker.
    let turn = ask(&mut s, &sid).expect("the woken turn goes on");
    s.complete(&sid, &turn, "reviewed");
    assert!(ended(&s, &sid), "the worker is ended once at rest");
}

/// With background work and no goal waiting for it, the reported list
/// alone holds the restart, and a person's message waits for the next
/// worker; once the list is empty and the harness had its grace to report
/// the result, the worker is ended and the next one runs the message.
#[test]
fn a_reported_background_list_holds_the_restart() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    background(&mut s, &sid, &["build (local_bash)"]);
    assert!(s.core.background_work(&c("c1")).is_some());
    assert!(restart(&mut s).is_some());
    assert!(!ended(&s, &sid));
    s.say("c1", "after the choice");
    assert!(s.take_prepare(&sid).is_none(), "prepared on the old worker");
    background(&mut s, &sid, &[]);
    assert!(
        s.core.background_work(&c("c1")).is_some(),
        "its report is due"
    );
    assert!(!ended(&s, &sid));
    s.advance(121_000);
    assert!(s.core.background_work(&c("c1")).is_none());
    assert!(ended(&s, &sid), "ended once nothing runs or reports");
    s.exit(&sid);
    s.boot(&sid);
    let (_, inputs) = s.take_prepare(&sid).expect("the next worker runs it");
    assert!(inputs.iter().any(|i| i.text.contains("after the choice")));
}

/// The review's second probe: a renewal (`/new`) beside background work is
/// refused, and the old worker is not ended.
#[test]
fn a_renewal_is_refused_beside_background_work() {
    let (mut s, sid) = with_goal();
    background(&mut s, &sid, &["Review the PR (local_agent)"]);
    let t = s.t();
    let renewed = s
        .core
        .renew_session(t, &c("c1"), human(), "the person asked".into(), None);
    assert!(
        matches!(renewed, Err(CoreError::BackgroundWork(..))),
        "{renewed:?}"
    );
    s.drain();
    assert!(!ended(&s, &sid));
    assert_eq!(s.obs().conversations[0].session.as_ref(), Some(&sid));
    background(&mut s, &sid, &[]);
    s.advance(121_000);
    let t = s.t();
    let renewed = s
        .core
        .renew_session(t, &c("c1"), human(), "the person asked".into(), None);
    assert!(renewed.is_ok(), "{renewed:?}");
}

/// The review's opening race: the restart is asked after `open` was sent and
/// before `opened`. It is arranged on the opening worker, which is ended as
/// soon as it opens, before any message is prepared on it; the next worker
/// takes the message.
#[test]
fn a_restart_asked_while_the_worker_opens_goes_before_the_next_message() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    // A worker that went away; the next one announces itself.
    s.exit(&sid);
    s.ended.clear();
    assert!(s.announce(&sid), "open was sent");
    assert_eq!(restart(&mut s), None);
    s.say("c1", "after the choice");
    s.opened(&sid);
    assert!(s.take_prepare(&sid).is_none(), "prepared on the old worker");
    assert!(ended(&s, &sid), "ended as soon as it opened");
    s.exit(&sid);
    s.boot(&sid);
    let (_, inputs) = s.take_prepare(&sid).expect("the next worker runs it");
    assert!(inputs.iter().any(|i| i.text.contains("after the choice")));
}

/// An idle open worker is ended at once, and a Stop is still taken while a
/// restart waits for background work.
#[test]
fn an_idle_worker_restarts_at_once_and_a_stop_still_works() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    assert_eq!(restart(&mut s), None);
    assert!(ended(&s, &sid));
    s.exit(&sid);
    s.boot(&sid);
    s.ended.clear();
    background(&mut s, &sid, &["build"]);
    assert!(restart(&mut s).is_some());
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(s.obs().conversations[0].stopped);
}

// ---- round 2 ------------------------------------------------------------

fn outside(s: &mut Sim, sid: &SessionId, outside: bool) {
    s.event(
        sid,
        AdapterEvent::Background {
            tasks: Vec::new(),
            outside,
        },
    );
}

fn late(s: &mut Sim, sid: &SessionId, turn: &TurnId, text: &str) {
    s.event(
        sid,
        AdapterEvent::LateText {
            id: format!("late-{text}"),
            turn: Some(turn.clone()),
            text: text.into(),
        },
    );
}

/// The review's first probe: a restart arranged during the foreground turn,
/// a task reported, the turn finished, the list emptied, then the native
/// session's first text outside any turn ("checking the output"). The
/// worker is kept through that text, and through a tool after it, until
/// the adapter says its native turn ended (`outside` false).
#[test]
fn partial_text_of_the_background_report_keeps_the_worker() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start the review");
    let (turn, _) = s.start(&sid);
    assert!(restart(&mut s).is_some(), "a turn runs");
    background(&mut s, &sid, &["Review the PR (local_agent)"]);
    s.complete(&sid, &turn, "started it");
    assert!(!ended(&s, &sid), "ended under its background work");
    // The task ends; the harness wakes on it.
    background(&mut s, &sid, &[]);
    outside(&mut s, &sid, true);
    late(&mut s, &sid, &turn, "checking the output");
    assert!(!ended(&s, &sid), "ended after a partial text");
    s.advance(120_000);
    assert!(
        !ended(&s, &sid),
        "a known running native turn is not timed out"
    );
    late(&mut s, &sid, &turn, "the review found two issues");
    outside(&mut s, &sid, false);
    assert!(ended(&s, &sid), "ended once the native turn ended");
}

/// Without the adapter's `outside`, a text alone does not end the report
/// either: the grace does.
#[test]
fn a_late_text_alone_does_not_end_the_report() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    let (turn, _) = s.start(&sid);
    background(&mut s, &sid, &["build"]);
    s.complete(&sid, &turn, "started");
    background(&mut s, &sid, &[]);
    assert!(restart(&mut s).is_some());
    late(&mut s, &sid, &turn, "checking the output");
    assert!(!ended(&s, &sid), "ended on a partial text");
    s.advance(61_000);
    assert!(ended(&s, &sid), "the grace ends it");
}

/// The review's second probe: with no goal, a task reported and ended; an
/// unrelated human turn runs, the restart is asked meanwhile, and that turn
/// is refused (busy). It took no report: the worker is kept.
#[test]
fn a_refused_unrelated_turn_does_not_take_the_report() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    let (turn, _) = s.start(&sid);
    background(&mut s, &sid, &["build"]);
    s.complete(&sid, &turn, "started");
    background(&mut s, &sid, &[]);
    s.say("c1", "unrelated");
    let (other, _) = s.start(&sid);
    assert!(restart(&mut s).is_some());
    s.outcome(
        &sid,
        &other,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
    );
    assert!(!ended(&s, &sid), "a refused turn took the report");
}

/// The review's renewal probe: a steer taken and not answered, the
/// foreground turn completed, then a renewal: refused while the answer is
/// owed, the follow-up kept in flight; after the answer (taken or declined)
/// it goes on.
#[test]
fn a_renewal_waits_for_an_undecided_steer() {
    for ack in [SteerAck::Incorporated, SteerAck::Declined] {
        let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "first");
        let (turn, _) = s.start(&sid);
        let follow = s.say("c1", "follow-up");
        let Some(Request::Steer { input, .. }) =
            s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
        else {
            panic!("no steer");
        };
        s.complete(&sid, &turn, "done");
        let t = s.t();
        let renewed = s
            .core
            .renew_session(t, &c("c1"), human(), "the person asked".into(), None);
        assert!(matches!(renewed, Err(CoreError::Busy(_))), "{renewed:?}");
        s.drain();
        assert!(!ended(&s, &sid));
        assert_ne!(s.outcome_of(&follow), "uncertain");
        s.event(
            &sid,
            AdapterEvent::Steered {
                attempt: input.attempt,
                ack,
                unread: false,
            },
        );
        if ack == SteerAck::Declined {
            s.serve(&sid, "answered the follow-up");
        }
        assert_ne!(s.outcome_of(&follow), "uncertain");
        let t = s.t();
        let renewed = s
            .core
            .renew_session(t, &c("c1"), human(), "the person asked".into(), None);
        assert!(renewed.is_ok(), "{ack:?}: {renewed:?}");
    }
}

/// A worker that is gone owes no answer: the renewal is the way out.
#[test]
fn a_lost_worker_with_an_unanswered_steer_can_be_renewed() {
    let mut s = Sim::with(cfg(), Store::memory().unwrap(), common::caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "first");
    let (turn, _) = s.start(&sid);
    s.say("c1", "follow-up");
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_some()
    );
    s.complete(&sid, &turn, "done");
    s.exit(&sid);
    let t = s.t();
    let renewed = s
        .core
        .renew_session(t, &c("c1"), human(), "the worker is lost".into(), None);
    assert!(renewed.is_ok(), "{renewed:?}");
}
