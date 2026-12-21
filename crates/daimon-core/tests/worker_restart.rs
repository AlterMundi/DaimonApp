//! A worker's restart at rest, for a model or an effort a person chose
//! (#1825), and a renewal of the session (`/new`), as the review probed them
//! (#1846): neither ends a worker whose harness may still run, or report on,
//! work of its own in the background; a restart asked while the worker opens
//! is arranged on it, so no message is prepared on the worker it replaces.

mod common;

use common::{Sim, c, config, human};
use daimon_core::CoreError;
use daimon_core::contract::{AdapterEvent, ContinuationDecision, ContinuationRefusal, Request};
use daimon_core::ids::{RequestId, SessionId, TurnId};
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
    s.event(sid, AdapterEvent::Background { tasks });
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
