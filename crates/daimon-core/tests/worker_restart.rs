//! A worker's restart at rest, for a model or an effort that a person chose
//! (#1825): before the next turn, in the same native session, and never under
//! the harness's own work: a worker is ended on its adapter's word that it
//! runs nothing, and on nothing else.

mod common;

use common::{Sim, c, caps, config};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, BackgroundSupport, Capabilities, ContractVersion, Request,
};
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

/// What the entry does for as long as it sees a body no longer in use.
fn unasked(s: &mut Sim) {
    let t = s.t();
    s.core.restart_unasked(t, &c("c1")).unwrap();
    s.drain();
}

/// The adapter is asked whether its harness rests, and says what it runs.
fn rests(s: &mut Sim, sid: &SessionId, runs: Option<&str>) {
    let asked = s.take_request(sid, |r| matches!(r, Request::Rest));
    assert!(asked.is_some(), "it was not asked");
    let runs = runs.map(String::from);
    s.event(sid, AdapterEvent::Rests { runs });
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
    s.say("c1", "after the choice");
    assert!(s.take_prepare(&sid).is_none(), "prepared on the old worker");
    assert_eq!(ends(&s, &sid), 0, "ended before its adapter said anything");
    rests(&mut s, &sid, None);
    assert_eq!(ends(&s, &sid), 1);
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
    rests(&mut s, &sid, None);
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
    rests(&mut s, &sid, None);
    assert_eq!(ends(&s, &sid), 1);
}

fn told(s: &Sim) -> Vec<String> {
    let all = s.obs().deliveries.into_iter().map(|d| d.text);
    all.filter(|t| t.contains("What you chose")).collect()
}

/// A terminal of which the core has no list: only its adapter knows it, when
/// it is asked. Messages are served meanwhile, and the person is told once.
#[test]
fn what_only_the_adapter_knows_is_not_cut() {
    let (mut s, sid) = idle();
    assert_eq!(restart(&mut s), None);
    rests(&mut s, &sid, Some("background work: sleep 600"));
    assert_eq!(told(&s).len(), 1, "{:?}", told(&s));
    assert!(told(&s)[0].contains("sleep 600"));
    for n in 0..3 {
        s.say("c1", "meanwhile");
        s.serve(&sid, "answered meanwhile");
        s.advance(61_000);
        assert_eq!(ends(&s, &sid), 0, "it was cut, time {n}");
        rests(&mut s, &sid, Some("background work: sleep 600"));
    }
    s.advance(61_000);
    rests(&mut s, &sid, None);
    assert_eq!(ends(&s, &sid), 1);
    assert_eq!(told(&s).len(), 1);
}

/// The entry asks every two seconds while the harness has a body that is no
/// longer in use. The person read 26 times in one night that what they chose
/// waited, and had chosen nothing.
#[test]
fn a_restart_nobody_chose_is_asked_once_and_told_to_nobody() {
    let own = "a turn that the harness opened by itself";
    let (mut s, sid) = idle();
    unasked(&mut s);
    rests(&mut s, &sid, Some(own));
    for _ in 0..20 {
        s.advance(2_000);
        unasked(&mut s);
        if s.take_request(&sid, |r| matches!(r, Request::Rest))
            .is_some()
        {
            let runs = Some(own.to_string());
            s.event(&sid, AdapterEvent::Rests { runs });
        }
    }
    assert_eq!(told(&s), Vec::<String>::new());
    assert_eq!(ends(&s, &sid), 0, "it was cut");
    s.advance(61_000);
    rests(&mut s, &sid, None);
    assert_eq!(ends(&s, &sid), 1);
}

/// What a person chose is still told once, and the entry's own asking neither
/// repeats that nor silences it.
#[test]
fn what_a_person_chose_is_told_once_though_the_entry_asks_too() {
    let (mut s, sid) = idle();
    assert_eq!(restart(&mut s), None);
    unasked(&mut s);
    rests(&mut s, &sid, Some("background work: sleep 600"));
    for _ in 0..5 {
        s.advance(61_000);
        unasked(&mut s);
        rests(&mut s, &sid, Some("background work: sleep 600"));
    }
    assert_eq!(told(&s).len(), 1, "{:?}", told(&s));
}

/// What it says holds for that moment: one that moves after it is asked again.
#[test]
fn a_rest_that_is_over_ends_nothing() {
    let (mut s, sid) = idle();
    background(&mut s, &sid, true, false);
    restart(&mut s);
    background(&mut s, &sid, false, true);
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Rest))
            .is_some()
    );
    // The answer crosses with what it began meanwhile.
    background(&mut s, &sid, true, false);
    s.event(&sid, AdapterEvent::Rests { runs: None });
    assert_eq!(ends(&s, &sid), 0);
    background(&mut s, &sid, false, true);
    assert_eq!(ends(&s, &sid), 0, "ended on a word of before");
    rests(&mut s, &sid, None);
    assert_eq!(ends(&s, &sid), 1);
}

/// No answer is no rest, nor is an adapter from before the question (1.27):
/// it is not ended, it serves, and the person is told what holds the choice.
#[test]
fn one_that_does_not_say_whether_it_rests_goes_on_and_that_is_told() {
    for knows in [true, false] {
        let (mut s, sid) = idle();
        if !knows {
            s.exit(&sid);
            s.contract = ContractVersion {
                major: 1,
                minor: 26,
            };
            s.boot(&sid);
        }
        restart(&mut s);
        s.say("c1", "after the choice");
        let asks = |s: &mut Sim| {
            s.take_request(&sid, |r| matches!(r, Request::Rest))
                .is_some()
        };
        assert_eq!(asks(&mut s), knows);
        // It waits no longer than an answer may take, and only once.
        s.advance(if knows { 21_000 } else { 10 });
        s.serve(&sid, "answered");
        for _ in 0..30 {
            s.advance(61_000);
            asks(&mut s);
            s.say("c1", "again");
            s.serve(&sid, "answered at once");
        }
        assert_eq!(ends(&s, &sid), 0, "it was ended on no word");
        assert_eq!(told(&s).len(), 1, "{:?}", told(&s));
        assert!(told(&s)[0].contains("does not say"), "{:?}", told(&s));
    }
}

#[test]
fn a_worker_that_still_opens_is_replaced_before_its_first_turn() {
    let (mut s, sid) = idle();
    s.exit(&sid);
    restart(&mut s);
    s.say("c1", "after the choice");
    s.boot(&sid);
    assert!(s.take_prepare(&sid).is_none(), "prepared on the old worker");
    rests(&mut s, &sid, None);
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
    rests(&mut s, &sid, None);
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
    rests(&mut s, &sid, None);
    assert_eq!(ends(&s, &sid), 1);
    s.exit(&sid);
    s.boot(&sid);
    s.advance(60_000);
    assert!(s.take_core_continuation(&sid).is_some(), "the goal stopped");
}
