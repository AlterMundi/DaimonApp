//! A worker's restart at rest, for a model or an effort that a person chose
//! (#1825): before the next turn, in the same native session, and never under
//! the harness's own work in the background.

mod common;

use common::{Sim, c, caps, config};
use daimon_core::Store;
use daimon_core::contract::{AdapterEvent, BackgroundSupport, Capabilities};
use daimon_core::ids::SessionId;

const TASK: &str = "Review the change (local_agent)";

/// A conversation that answered one message, on a harness that wakes its
/// session when a task ends.
fn idle() -> (Sim, SessionId) {
    let caps = Capabilities {
        background: Some(BackgroundSupport { wakes: true }),
        ..caps()
    };
    let mut s = Sim::with(config(), Store::memory().unwrap(), caps);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    (s, sid)
}

fn restart(s: &mut Sim) -> Option<String> {
    let t = s.t();
    let waits = s.core.restart_at_rest(t, &c("c1")).unwrap();
    s.drain();
    waits
}

fn ends(s: &Sim, sid: &SessionId) -> usize {
    s.ended.iter().filter(|e| *e == sid).count()
}

fn background(s: &mut Sim, sid: &SessionId, on: bool, told: bool) {
    let one = |yes: bool, what: &str| yes.then(|| what.to_string()).into_iter().collect();
    s.event(
        sid,
        AdapterEvent::Background {
            reading: Vec::new(),
            tasks: one(on, TASK),
            ids: one(on, "t1"),
            ended: Vec::new(),
            told: one(told, "t1"),
        },
    );
}

#[test]
fn at_rest_the_worker_is_replaced_once_and_the_next_message_runs_on_the_new_one() {
    let (mut s, sid) = idle();
    assert_eq!(restart(&mut s), None);
    assert_eq!(ends(&s, &sid), 1);
    s.say("c1", "after the choice");
    assert!(s.take_prepare(&sid).is_none(), "prepared on the old worker");
    s.exit(&sid);
    s.boot(&sid);
    let (_, native) = s.resumed.last().unwrap();
    assert_eq!(native.as_deref(), Some(&*format!("native-{sid}")));
    s.serve(&sid, "answered");
    assert_eq!(ends(&s, &sid), 1, "the new worker was replaced too");
}

#[test]
fn a_running_turn_ends_first_and_a_queued_message_waits_for_the_new_worker() {
    let (mut s, sid) = idle();
    s.say("c1", "long");
    let (turn, _) = s.start(&sid);
    assert!(restart(&mut s).unwrap().contains("turn"));
    assert_eq!(ends(&s, &sid), 0, "it cut the turn");
    s.complete(&sid, &turn, "done");
    assert_eq!(ends(&s, &sid), 1);
    s.say("c1", "after");
    assert!(s.take_prepare(&sid).is_none(), "prepared on the old worker");
}

/// The first review of #1846: the list is empty before the harness has
/// brought the result back, and that result was lost with the worker.
#[test]
fn background_work_is_not_cut_nor_is_its_result_and_messages_are_served_meanwhile() {
    let (mut s, sid) = idle();
    background(&mut s, &sid, true, false);
    assert!(restart(&mut s).unwrap().contains(TASK));
    s.say("c1", "meanwhile");
    s.serve(&sid, "answered meanwhile");
    assert_eq!(ends(&s, &sid), 0, "it cut background work");
    background(&mut s, &sid, false, false);
    s.advance(60_000);
    assert_eq!(ends(&s, &sid), 0, "ended before the result was told");
    background(&mut s, &sid, false, true);
    assert_eq!(ends(&s, &sid), 1);
}

#[test]
fn a_worker_that_still_opens_is_replaced_before_its_first_turn() {
    let (mut s, sid) = idle();
    s.exit(&sid);
    restart(&mut s);
    s.say("c1", "after the choice");
    s.boot(&sid);
    assert!(s.take_prepare(&sid).is_none(), "prepared on the old worker");
    assert_eq!(ends(&s, &sid), 1);
}

#[test]
fn a_stopped_conversation_restarts_when_it_is_resumed() {
    let (mut s, sid) = idle();
    let t = s.t();
    s.core.stop(t, &c("c1"), &common::human()).unwrap();
    s.drain();
    restart(&mut s);
    assert_eq!(ends(&s, &sid), 0, "a stopped conversation needs no worker");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    s.say("c1", "go on");
    assert_eq!(ends(&s, &sid), 1);
    assert!(s.take_prepare(&sid).is_none());
}

/// The stop hook that asks for the goal's next continuation goes with the
/// worker: the core asks in its place once the new one serves.
#[test]
fn an_active_goal_goes_on_with_the_new_worker() {
    let (mut s, sid) = idle();
    s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it".into(), common::human())
        .unwrap();
    restart(&mut s);
    s.complete(&sid, &turn, "one step");
    assert_eq!(ends(&s, &sid), 1);
    s.exit(&sid);
    s.boot(&sid);
    s.advance(60_000);
    assert!(s.take_core_continuation(&sid).is_some(), "the goal stopped");
}
