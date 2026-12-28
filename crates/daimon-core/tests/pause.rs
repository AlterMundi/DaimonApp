//! The person pauses everything for a time: the turns are cut, nothing begins
//! by itself, the person is answered, and at its date all goes on with nothing
//! lost, repeated in the dark or held against anybody.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, BackgroundSupport, Capabilities, ContinuationDecision, ControllerOp,
    ControllerReply, RecoveredTurn, Request, SteerAck, TurnInput, WaitCondition,
};
use daimon_core::engine::Paused;
use daimon_core::ids::{Order, OriginalId, RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Audience, Author, CommissionState, ConsultScope, GoalStatus, InputKind, InterruptCause, Phase,
    RefusalReason, ResultPart, Surface, TurnResult, Visibility,
};
use serde_json::json;

const WINDOW: u64 = 15 * 60_000;

fn halts() -> Capabilities {
    Capabilities {
        halt: true,
        ..caps()
    }
}

fn sim(caps: Capabilities, all: &[&str]) -> (Sim, Vec<SessionId>) {
    let mut s = Sim::with(config(), Store::memory().unwrap(), caps);
    let ids = all.iter().map(|id| s.conversation(id, "alpha")).collect();
    (s, ids)
}

/// The order, given now, in each of these; its end.
fn pause(s: &mut Sim, all: &[&str]) -> Timestamp {
    order(s, all, WINDOW)
}

fn order(s: &mut Sim, all: &[&str], ms: u64) -> Timestamp {
    let at = s.t();
    let until = at.plus(ms);
    for id in all {
        s.pause(id, core(at), until);
    }
    until
}

/// After all that the core dated until then.
fn core(at: Timestamp) -> Order {
    Order::core(at, u64::MAX)
}

/// Of the date that Telegram gives, the last of that second.
fn telegram(at: Timestamp) -> Order {
    Order::telegram(at, u64::MAX)
}

/// The time comes, with nobody doing anything.
fn until(s: &mut Sim, end: Timestamp) {
    s.advance(end.0.saturating_sub(s.now) + 1);
}

fn cut(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    let asked = |r: &Request| matches!(r, Request::Interrupt { turn: t } if t == turn);
    assert!(s.take_request(sid, asked).is_some(), "asked to end");
    let result = TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    };
    s.outcome(sid, turn, result);
}

fn rests(s: &mut Sim, sid: &SessionId, runs: Option<&str>, background: &[&str]) {
    let order = s.halts.get(sid).copied().unwrap_or_default();
    let background = background.iter().map(ToString::to_string).collect();
    let runs = runs.map(Into::into);
    s.event(
        sid,
        AdapterEvent::Halted {
            order,
            runs,
            background,
        },
    );
}

fn state(s: &Sim, id: &str) -> Option<Paused> {
    s.core.pause_state(&c(id))
}

fn stopped() -> Paused {
    Paused::Stopped {
        background: Vec::new(),
        mute: false,
    }
}

fn answering() -> Paused {
    Paused::Answering {
        background: Vec::new(),
    }
}

fn phase(s: &Sim, o: &OriginalId) -> Phase {
    s.original(o).phase
}

fn let_go(s: &mut Sim, sid: &SessionId) -> bool {
    s.take_request(sid, |r| matches!(r, Request::Halt { on: false, .. }))
        .is_some()
}

fn goal(s: &mut Sim, id: &str) {
    let t = s.t();
    s.core
        .set_goal(t, &c(id), "ship it".into(), human())
        .unwrap();
    s.drain();
}

/// The goal's step: the core's own, or the one its harness asks for.
fn step(s: &mut Sim, sid: &SessionId) -> Option<TurnId> {
    if let Some(turn) = s.take_core_continuation(sid) {
        return Some(turn);
    }
    let goal_revision = s.obs().goals[0].revision;
    let request = RequestId::new("r");
    s.event(
        sid,
        AdapterEvent::ContinuationRequest {
            request,
            goal_revision,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Continuation { .. })) {
        Some(Request::Continuation {
            decision: ContinuationDecision::Continue { turn, .. },
            ..
        }) => Some(turn),
        _ => None,
    }
}

fn call(s: &mut Sim, sid: &SessionId, turn: &TurnId, op: ControllerOp) -> ControllerReply {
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
        other => panic!("no reply: {other:?}"),
    }
}

fn consult(s: &mut Sim, sid: &SessionId, turn: &TurnId, to: &str) {
    let op = ControllerOp::Consult {
        to: c(to),
        question: "is it ready?".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: None,
    };
    let reply = call(s, sid, turn, op);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

fn text(inputs: &[TurnInput]) -> &str {
    &inputs[0].text
}

#[test]
fn a_turn_is_cut_given_again_at_the_end_and_answered_once() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    let sid = &ids[0];
    let asked = s.say("c1", "build it");
    let (turn, _) = s.start(sid);
    let end = pause(&mut s, &["c1"]);
    assert!(matches!(state(&s, "c1"), Some(Paused::Stopping(_))));
    cut(&mut s, sid, &turn);
    assert!(matches!(state(&s, "c1"), Some(Paused::Stopping(_))));
    rests(&mut s, sid, None, &["cargo build"]);
    let named = Paused::Stopped {
        background: vec!["cargo build".into()],
        mute: false,
    };
    assert_eq!(state(&s, "c1"), Some(named));
    // Told once, in the one that was at work.
    let told = |s: &Sim| {
        let all = s.obs().deliveries.into_iter();
        all.filter(|d| d.text.starts_with("Paused with the rest"))
            .count()
    };
    assert_eq!((told(&s), phase(&s, &asked)), (1, Phase::Queued));
    s.advance(WINDOW / 2);
    assert!(s.take_prepare(sid).is_none(), "it waits");
    until(&mut s, end);
    assert!(let_go(&mut s, sid) && state(&s, "c1").is_none());
    let (turn, inputs) = s.start(sid);
    assert!(text(&inputs).contains("paused everything"), "{inputs:?}");
    s.complete(sid, &turn, "built");
    assert_eq!(phase(&s, &asked), Phase::Answered);
    s.advance(WINDOW);
    assert!(s.take_prepare(sid).is_none(), "once");
    assert_eq!(told(&s), 1);
}

#[test]
fn what_has_no_known_end_is_told_and_not_given_again() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    let sid = &ids[0];
    let asked = s.say("c1", "pay it");
    s.start(sid);
    s.exit(sid);
    let end = pause(&mut s, &["c1"]);
    s.boot(sid);
    rests(&mut s, sid, None, &[]);
    until(&mut s, end);
    s.advance(60_000);
    let was = phase(&s, &asked);
    assert!(matches!(was, Phase::Uncertain { .. }), "{was:?}");
    assert!(s.take_prepare(sid).is_none());
}

#[test]
fn the_person_is_answered_and_the_rest_waits() {
    let (mut s, ids) = sim(halts(), &["c1", "c2"]);
    let sid = &ids[0];
    s.say("c1", "hello");
    s.serve(sid, "hello");
    goal(&mut s, "c1");
    let first = step(&mut s, sid).expect("a step of the goal");
    let end = pause(&mut s, &["c1", "c2"]);
    let beat = s.module("c1", "an alert to look at");
    let other = s.request_from("c1", "a request", Author::Module { name: "m".into() });
    let written = s.say("c1", "what were you doing?");
    assert!(s.take_prepare(sid).is_none(), "it still runs");
    cut(&mut s, sid, &first);
    rests(&mut s, &ids[1], None, &[]);
    rests(&mut s, sid, None, &[]);
    // Let go before it is given the message, which goes alone.
    assert!(let_go(&mut s, sid), "{:?} {:?}", state(&s, "c1"), s.sent);
    let (turn, inputs) = s.start(sid);
    assert_eq!((inputs.len(), text(&inputs)), (1, "what were you doing?"));
    assert_eq!(state(&s, "c1"), Some(answering()));
    // Its harness asks nothing for the goal, and nothing is steered in.
    s.complete(sid, &turn, "building");
    assert_eq!(phase(&s, &written), Phase::Answered);
    let told = s.obs().deliveries.pop().unwrap().text;
    let time = daimon_core::engine::people_time(end);
    assert_eq!(
        told,
        format!("What was here before is paused until {time}.")
    );
    let revision = s.obs().goals[0].revision;
    assert!(step(&mut s, sid).is_none());
    s.advance(WINDOW / 2);
    assert!(s.take_prepare(sid).is_none());
    // The other one was not let go.
    assert_eq!(state(&s, "c2"), Some(stopped()));
    let status = s.obs().goals[0].status;
    assert_eq!(
        (status, s.obs().goals[0].revision),
        (GoalStatus::Active, revision)
    );
    until(&mut s, end);
    let (turn, _) = s.start(sid);
    s.complete(sid, &turn, "done");
    s.advance(5_000);
    while let Some((turn, inputs)) = s.take_prepare(sid) {
        s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
        for i in &inputs {
            let attempt = i.attempt.clone();
            let turn = turn.clone();
            if i.author != "core" {
                s.event(sid, AdapterEvent::Accepted { turn, attempt });
            }
        }
        s.complete(sid, &turn, "done");
        s.advance(5_000);
    }
    assert!(phase(&s, &beat).is_terminal() && phase(&s, &other).is_terminal());
    assert!(step(&mut s, sid).is_some(), "the goal goes on");
}

#[test]
fn what_was_written_before_the_order_waits_and_a_person_not_paired_does_too() {
    let caps = Capabilities {
        steer: false,
        ..caps()
    };
    let (mut s, ids) = sim(caps, &["c1"]);
    let sid = &ids[0];
    s.say("c1", "one");
    let (turn, _) = s.start(sid);
    s.sent.clear();
    let at = Timestamp(s.now + 1_000);
    // The door took the order after this was written.
    let before = s.say("c1", "two");
    s.pause("c1", core(at), at.plus(WINDOW));
    let done = TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    };
    s.outcome(sid, &turn, done);
    s.advance(500);
    assert!(s.take_prepare(sid).is_none());
    let mute = Paused::Stopped {
        background: Vec::new(),
        mute: true,
    };
    assert_eq!(state(&s, "c1"), Some(mute));
    s.advance(1_000);
    let after = s.say("c1", "three");
    let (turn, inputs) = s.start(sid);
    assert_eq!((inputs.len(), text(&inputs)), (1, "three"));
    s.complete(sid, &turn, "ok");
    assert_eq!(phase(&s, &after), Phase::Answered);
    assert!(!phase(&s, &before).is_terminal());
}

#[test]
fn no_clock_runs_against_anybody() {
    let (mut s, ids) = sim(caps(), &["c1", "c2"]);
    let (asker, executor) = (&ids[0], &ids[1]);
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "get a verdict");
    let (turn, _) = s.start(asker);
    consult(&mut s, asker, &turn, "c2");
    s.complete(asker, &turn, "asked");
    goal(&mut s, "c1");
    let step = step(&mut s, asker).unwrap();
    let wait = ControllerOp::GoalWait {
        reason: "the build".into(),
        on: WaitCondition::File {
            path: "/w/done".into(),
        },
        deadline_ms: Some(120_000),
        every_ms: None,
    };
    let reply = call(&mut s, asker, &step, wait);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(asker, &step, "I wait");
    let (request, _) = s.start(executor);
    let before = s.obs();
    let deadline = before.consultations[0].deadline;
    let end = pause(&mut s, &["c1", "c2"]);
    cut(&mut s, executor, &request);
    let done = |s: &Sim| {
        let o = s.obs();
        let m = o.consultations[0].commission.clone().unwrap_or_default();
        (m.checks, m.state == CommissionState::Blocked)
    };
    let mut woken = 0;
    // The person takes the asker out: what it asked is of one still paused.
    let t = s.t();
    s.core.resume_as(t, &c("c1"), human()).unwrap();
    s.out_of_pause("c1");
    s.drain();
    for _ in 0..14 {
        s.advance(60_000);
        assert_eq!(done(&s), (0, false));
        assert!(s.take_prepare(executor).is_none());
        // Its goal's own wait ends: out of the pause, its clocks run.
        if let Some(step) = s.take_core_continuation(asker) {
            s.complete(asker, &step, "I see");
            woken += 1;
        }
    }
    assert_eq!(woken, 1);
    until(&mut s, end);
    assert!(deadline < Timestamp(s.now));
    assert_eq!(done(&s), (0, false));
    // The request is given again and has its one answer.
    let (turn, inputs) = s.start(executor);
    assert!(text(&inputs).contains("paused everything"), "{inputs:?}");
    s.complete(executor, &turn, "yes");
    let (_, inputs) = s.start(asker);
    assert!(inputs.iter().any(|i| i.text.contains("yes")), "{inputs:?}");
}

#[test]
fn a_wait_does_not_expire_for_the_pause() {
    let (mut s, ids) = sim(caps(), &["c1"]);
    let sid = &ids[0];
    s.say("c1", "hello");
    s.serve(sid, "hello");
    goal(&mut s, "c1");
    let step = step(&mut s, sid).unwrap();
    let wait = ControllerOp::GoalWait {
        reason: "the build".into(),
        on: WaitCondition::File {
            path: "/w/done".into(),
        },
        deadline_ms: Some(120_000),
        every_ms: None,
    };
    call(&mut s, sid, &step, wait);
    s.complete(sid, &step, "I wait");
    let waits = |s: &Sim| s.obs().goals[0].waiting.is_some();
    let end = pause(&mut s, &["c1"]);
    s.advance(WINDOW / 2);
    assert!(waits(&s));
    until(&mut s, end);
    s.advance(115_000);
    assert!(waits(&s) && s.take_prepare(sid).is_none());
    // Nor while it cannot be known how long it stood still.
    let known = s.core.ask_paused(Box::new(|_, _, _| None));
    s.advance(10_000);
    assert!(waits(&s));
    s.core.ask_paused(known.unwrap());
    s.advance(10);
    assert!(!waits(&s));
}

#[test]
fn a_stop_and_a_resume_take_one_out_and_an_order_counts_once() {
    let (mut s, ids) = sim(caps(), &["c1", "c2", "c3"]);
    let t = s.t();
    s.core.stop(t, &c("c3"), &human()).unwrap();
    for (id, sid) in ["c1", "c2"].iter().zip(&ids) {
        s.say(id, "work");
        s.start(sid);
    }
    let at = s.t();
    let end = at.plus(WINDOW);
    for id in ["c1", "c2", "c3"] {
        s.pause(id, core(at), end);
    }
    for (i, id) in ["c1", "c2"].iter().enumerate() {
        let turn = s
            .obs()
            .turns
            .iter()
            .find(|t| t.conversation == c(id))
            .unwrap()
            .id
            .clone();
        cut(&mut s, &ids[i], &turn);
    }
    let t = s.t();
    s.core.resume_as(t, &c("c1"), human()).unwrap();
    s.core.stop(t, &c("c2"), &human()).unwrap();
    s.drain();
    assert_eq!(state(&s, "c1"), Some(Paused::Lifted));
    let (turn, _) = s.start(&ids[0]);
    // The same order again does not cut it.
    s.pause("c1", core(at), end);
    s.complete(&ids[0], &turn, "done");
    until(&mut s, end);
    assert!(s.core.stopped(&c("c2")) && s.core.stopped(&c("c3")));
    assert!(s.take_prepare(&ids[1]).is_none());
    let t = s.t();
    s.core.resume_as(t, &c("c2"), human()).unwrap();
    s.drain();
    // The Stop ended what had been cut: only what is asked now is served.
    assert!(s.take_prepare(&ids[1]).is_none());
    s.say("c2", "and this?");
    s.serve(&ids[1], "done");
    // One that is over is no order.
    let over = s.t();
    s.pause("c1", core(over), over);
    assert!(state(&s, "c1").is_none());
}

#[test]
fn it_ends_early_and_by_its_date_while_nobody_served() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), halts());
    let sid = s.conversation("c1", "alpha");
    let asked = s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    pause(&mut s, &["c1"]);
    cut(&mut s, &sid, &turn);
    rests(&mut s, &sid, None, &[]);
    let now = s.now;
    drop(s);
    // It opens again in the middle: still paused, its new worker is asked.
    let mut s = Sim::reopen(&path, config(), halts(), now + 60_000);
    s.boot(&sid);
    s.advance(0);
    assert!(matches!(state(&s, "c1"), Some(Paused::Stopping(_))));
    rests(&mut s, &sid, None, &[]);
    assert_eq!(state(&s, "c1"), Some(stopped()));
    drop(s);
    // And after its date: nobody had to end it.
    let mut s = Sim::reopen(&path, config(), halts(), now + WINDOW);
    s.boot(&sid);
    s.advance(0);
    s.serve(&sid, "done");
    assert_eq!(phase(&s, &asked), Phase::Answered);
    // Ended early.
    order(&mut s, &["c1"], WINDOW);
    rests(&mut s, &sid, None, &[]);
    let waits = s.module("c1", "an event");
    s.advance(1_000);
    let t = s.t();
    s.core.set_pause(t, &c("c1"), None).unwrap();
    s.drain();
    s.serve(&sid, "seen");
    assert!(phase(&s, &waits).is_terminal());
}

#[test]
fn a_harness_that_works_on_by_itself_is_ended_and_comes_back_for_the_person() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    let sid = &ids[0];
    let end = pause(&mut s, &["c1"]);
    rests(&mut s, sid, Some("a subagent is at work"), &["make"]);
    s.advance(config().interrupt_grace_ms + 1);
    assert_eq!(s.ended, std::slice::from_ref(sid));
    s.started.clear();
    s.exit(sid);
    s.advance(1_000);
    assert!(s.started.is_empty(), "it stays ended");
    assert_eq!(
        state(&s, "c1").map(|p| matches!(p, Paused::Stopped { .. })),
        Some(true)
    );
    let asked = s.say("c1", "are you there?");
    assert_eq!(s.started.len(), 1);
    s.boot(sid);
    s.serve(sid, "yes");
    assert_eq!(phase(&s, &asked), Phase::Answered);
    // What it begins for the person is theirs: it is not asked again.
    s.advance(1_000);
    let on = |r: &Request| matches!(r, Request::Halt { on: true, .. });
    s.take_request(sid, on);
    assert!(s.take_request(sid, on).is_none());
    until(&mut s, end);
    assert!(state(&s, "c1").is_none());
}

/// It is the same crash as just before the order: nobody saw the end.
#[test]
fn a_crash_after_the_order_leaves_it_uncertain_and_told() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), halts());
    let sid = s.conversation("c1", "alpha");
    let asked = s.say("c1", "pay it");
    s.start(&sid);
    let end = pause(&mut s, &["c1"]);
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, config(), halts(), now + 5_000);
    s.boot(&sid);
    rests(&mut s, &sid, None, &[]);
    let uncertain = |s: &Sim| matches!(phase(s, &asked), Phase::Uncertain { .. });
    assert!(uncertain(&s), "{:?}", phase(&s, &asked));
    let told = |d: &daimon_core::model::Delivery| d.covers.contains(&asked);
    assert!(s.obs().deliveries.iter().any(told), "it is told");
    until(&mut s, end);
    s.advance(60_000);
    assert!(s.take_prepare(&sid).is_none() && uncertain(&s));
}

/// The worker of a harness that cannot take its session up again.
#[test]
fn a_worker_that_dies_by_itself_after_the_order_leaves_it_uncertain() {
    let caps = Capabilities {
        resume: false,
        ..halts()
    };
    let (mut s, ids) = sim(caps, &["c1"]);
    let asked = s.say("c1", "pay it");
    s.start(&ids[0]);
    pause(&mut s, &["c1"]);
    s.exit(&ids[0]);
    let was = phase(&s, &asked);
    assert!(matches!(was, Phase::Uncertain { .. }), "{was:?}");
}

/// The order is read late: what counts is when each message was sent.
#[test]
fn an_order_read_late_holds_only_what_was_sent_before_it() {
    let caps = Capabilities {
        steer: false,
        ..halts()
    };
    let (mut s, ids) = sim(caps, &["c1", "c2", "c3"]);
    s.advance(400_000);
    let at = Timestamp(s.now / 1_000 * 1_000 - 100_000);
    let (before, after) = (Timestamp(at.0 - 5_000), at.plus(5_000));
    // One it wrote after the order is being answered: it goes on.
    let answers = s.say_sent("c1", "and this?", after);
    let (turn, _) = s.start(&ids[0]);
    // Another waits behind a turn from before, which is cut.
    let old = s.say_sent("c2", "build it", before);
    let (built, _) = s.start(&ids[1]);
    let waits = s.say_sent("c2", "are you there?", after);
    for id in ["c1", "c2", "c3"] {
        s.pause(id, telegram(at), at.plus(WINDOW));
    }
    let asked = |r: &Request| matches!(r, Request::Interrupt { .. });
    assert!(s.take_request(&ids[0], asked).is_none(), "it was cut");
    s.complete(&ids[0], &turn, "yes");
    assert_eq!(phase(&s, &answers), Phase::Answered);
    cut(&mut s, &ids[1], &built);
    rests(&mut s, &ids[1], None, &[]);
    let (turn, inputs) = s.start(&ids[1]);
    assert_eq!((inputs.len(), text(&inputs)), (1, "are you there?"));
    s.complete(&ids[1], &turn, "here");
    assert_eq!(
        (phase(&s, &waits), phase(&s, &old)),
        (Phase::Answered, Phase::Queued)
    );
    // One sent before that is read only now waits.
    rests(&mut s, &ids[2], None, &[]);
    s.say_sent("c3", "start the chain", before);
    s.advance(1_000);
    assert!(s.take_prepare(&ids[2]).is_none());
}

/// A step of the goal took in what the person wrote after the order, before
/// the order was read: nothing that was cut goes on before the end, nor that.
#[test]
fn a_step_that_took_in_a_later_message_waits_whole_for_the_end() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    let sid = &ids[0];
    s.advance(400_000);
    let at = Timestamp(s.now / 1_000 * 1_000 - 100_000);
    goal(&mut s, "c1");
    let turn = step(&mut s, sid).expect("a step");
    let asked = s.say_sent("c1", "are you there?", at.plus(50_000));
    let steer = s.take_request(sid, |r| matches!(r, Request::Steer { .. }));
    let Some(Request::Steer { input, .. }) = steer else {
        panic!("it was not steered: {steer:?}");
    };
    s.event(
        sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
    let end = at.plus(WINDOW);
    s.pause("c1", telegram(at), end);
    cut(&mut s, sid, &turn);
    rests(&mut s, sid, None, &[]);
    s.advance(60_000);
    assert!(s.take_prepare(sid).is_none());
    assert!(step(&mut s, sid).is_none(), "a step in the pause");
    until(&mut s, end);
    let (answer, inputs) = s.start(sid);
    assert_eq!(inputs.len(), 1);
    assert!(text(&inputs).contains("are you there?"));
    s.complete(sid, &answer, "here");
    assert_eq!(phase(&s, &asked), Phase::Answered);
    assert!(step(&mut s, sid).is_some(), "the goal goes on");
    assert_eq!(phase(&s, &asked), Phase::Answered);
}

/// What the harness already ran beside a turn that is not cut goes on.
#[test]
fn what_runs_beside_an_answer_is_named() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    s.advance(400_000);
    let at = Timestamp(s.now / 1_000 * 1_000 - 100_000);
    let background = AdapterEvent::Background {
        tasks: vec!["review the docs".into()],
        ids: Vec::new(),
        ended: Vec::new(),
        told: Vec::new(),
        reading: Vec::new(),
    };
    s.event(&ids[0], background);
    s.say_sent("c1", "and this?", at.plus(5_000));
    s.start(&ids[0]);
    s.pause("c1", telegram(at), at.plus(WINDOW));
    let background = vec!["review the docs".to_string()];
    assert_eq!(state(&s, "c1"), Some(Paused::Answering { background }));
}

/// The remedy that the order's answer gives for a chain that ran away.
#[test]
fn a_stop_in_the_pause_ends_what_was_cut_for_good() {
    for still_ending in [false, true] {
        let (mut s, ids) = sim(halts(), &["c1"]);
        let sid = &ids[0];
        let asked = s.say("c1", "run away");
        let (turn, _) = s.start(sid);
        let end = pause(&mut s, &["c1"]);
        if !still_ending {
            cut(&mut s, sid, &turn);
        }
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        if still_ending {
            cut(&mut s, sid, &turn);
        }
        rests(&mut s, sid, None, &[]);
        until(&mut s, end);
        let t = s.t();
        s.core.resume_as(t, &c("c1"), human()).unwrap();
        s.drain();
        s.advance(60_000);
        assert_eq!(phase(&s, &asked), Phase::Interrupted, "{still_ending}");
        assert!(s.take_prepare(sid).is_none(), "{still_ending}");
    }
}

#[test]
fn a_clock_set_back_does_not_lengthen_it() {
    let (mut s, _) = sim(halts(), &["c1"]);
    s.advance(200_000_000);
    pause(&mut s, &["c1"]);
    assert!(s.core.paused(&c("c1")));
    s.now -= 86_400_000;
    let t = s.t();
    s.core.tick(t).unwrap();
    assert!(!s.core.paused(&c("c1")));
}

#[test]
fn no_check_is_spent_with_a_resume_between_two_orders() {
    let (mut s, ids) = sim(caps(), &["c1", "c2"]);
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "get a verdict");
    let (turn, _) = s.start(&ids[0]);
    consult(&mut s, &ids[0], &turn, "c2");
    s.complete(&ids[0], &turn, "asked");
    pause(&mut s, &["c1", "c2"]);
    let t = s.t();
    s.core.resume_as(t, &c("c1"), human()).unwrap();
    s.advance(600_000);
    let end = order(&mut s, &["c1", "c2"], WINDOW);
    until(&mut s, end);
    let spent = s.obs().consultations[0].commission.clone();
    assert_eq!(spent.map_or(0, |m| m.checks), 0);
}

/// While a release is tried, that one is not a session that fails to open.
#[test]
fn one_whose_harness_the_pause_ended_stands_alone() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    pause(&mut s, &["c1"]);
    rests(&mut s, &ids[0], Some("a subagent is at work"), &[]);
    s.advance(config().interrupt_grace_ms + 1);
    s.exit(&ids[0]);
    s.advance(1_000);
    assert_eq!(s.core.stands(&c("c1")), daimon_core::engine::Stands::Alone);
}

fn resumed(s: &mut Sim, id: &str, asked: Order) {
    let now = s.t();
    s.core
        .resume_or_tell(now, &c(id), human(), Some(asked))
        .unwrap();
    s.drain();
}

fn steered(s: &mut Sim, sid: &SessionId, input: &TurnInput) {
    s.event(
        sid,
        AdapterEvent::Steered {
            attempt: input.attempt.clone(),
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
}

fn steer(s: &mut Sim, sid: &SessionId) -> Option<TurnInput> {
    match s.take_request(sid, |r| matches!(r, Request::Steer { .. })) {
        Some(Request::Steer { input, .. }) => Some(input),
        _ => None,
    }
}

/// The pause ends while the person is being answered: what it had cut is no
/// new order for that answer.
#[test]
fn what_was_cut_is_given_in_its_own_turn_not_into_an_answer() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    let sid = &ids[0];
    let cut_one = s.say("c1", "build it");
    let (turn, _) = s.start(sid);
    let end = order(&mut s, &["c1"], 5_000);
    cut(&mut s, sid, &turn);
    rests(&mut s, sid, None, &[]);
    s.advance(1_000);
    s.say("c1", "how far is it?");
    let (answer, inputs) = s.start(sid);
    assert_eq!((inputs.len(), text(&inputs)), (1, "how far is it?"));
    until(&mut s, end);
    s.advance(1_000);
    let given = steer(&mut s, sid);
    assert!(given.is_none(), "into another turn: {given:?}");
    s.complete(sid, &answer, "half");
    let (turn, inputs) = s.start(sid);
    assert_eq!(inputs.len(), 1);
    assert!(text(&inputs).contains("paused everything"), "{inputs:?}");
    // It was read before that question: there is no order to tell.
    assert!(!text(&inputs).contains("how far"), "{inputs:?}");
    s.complete(sid, &turn, "built");
    assert_eq!(phase(&s, &cut_one), Phase::Answered);
    s.advance(60_000);
    assert!(s.take_prepare(sid).is_none(), "once");
}

/// What waits for its own answer when a cut turn goes on is not steered into
/// that one, however the pause ended, nor where the entry starts again before
/// that turn is committed or while it runs: it has its own.
#[test]
fn a_new_message_never_shares_the_answer_of_what_was_cut() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Restart {
        No,
        BeforeItIsCommitted,
        AsItRuns,
    }
    let dir = tempfile::tempdir().unwrap();
    let restarts = [Restart::No, Restart::BeforeItIsCommitted, Restart::AsItRuns];
    let all = (restarts.into_iter()).flat_map(|r| [(true, r), (false, r)]);
    for (n, case) in all.enumerate() {
        let (by_date, restart) = case;
        let path = dir.path().join(n.to_string());
        let again = |s: Sim| {
            let now = s.now;
            drop(s);
            Sim::reopen(&path, config(), halts(), now)
        };
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), halts());
        let sid = s.conversation("c1", "alpha");
        let second = Timestamp(s.now / 1_000 * 1_000);
        let old = s.say_update("c1", "build it", second, 19);
        let (turn, _) = s.start(&sid);
        let end = s.t().plus(300);
        s.pause("c1", Order::telegram(second, 20), end);
        s.advance(50);
        let new = s.say_update("c1", "and the weather?", second, 21);
        if by_date {
            until(&mut s, end);
        } else {
            resumed(&mut s, "c1", Order::telegram(second, 22));
        }
        cut(&mut s, &sid, &turn);
        rests(&mut s, &sid, None, &[]);
        if restart == Restart::BeforeItIsCommitted {
            s = again(s);
            s.boot(&sid);
        }
        let (goes_on, inputs) = s.start(&sid);
        assert_eq!(inputs.len(), 1, "{case:?}: {inputs:?}");
        assert_eq!(inputs[0].original, old, "{case:?}");
        assert!(text(&inputs).contains("paused everything"), "{inputs:?}");
        s.advance(1_000);
        let given = steer(&mut s, &sid);
        assert!(given.is_none(), "{case:?}, into what goes on: {given:?}");
        assert_eq!(phase(&s, &new), Phase::Queued, "{case:?}");
        if restart == Restart::AsItRuns {
            s = again(s);
            s.advance(1_000);
            assert_eq!(phase(&s, &new), Phase::Queued, "{case:?}");
            // Its harness ended it meanwhile.
            let recovered = RecoveredTurn {
                turn: goes_on,
                attempts: vec![(inputs[0].attempt.clone(), SteerAck::Incorporated)],
                outcome: Some(TurnResult::completed(vec![ResultPart {
                    text: "built".into(),
                    audience: None,
                }])),
                stopped_early: None,
                given: None,
            };
            s.boot_with(&sid, vec![recovered]);
            let given = steer(&mut s, &sid);
            assert!(given.is_none(), "{case:?}, into what goes on: {given:?}");
        } else {
            s.complete(&sid, &goes_on, "built");
        }
        assert_eq!(phase(&s, &old), Phase::Answered, "{case:?}");
        assert_ne!(phase(&s, &new), Phase::Answered, "{case:?}");
        let (own, inputs) = s.start(&sid);
        let given = (inputs.len(), text(&inputs));
        assert_eq!(given, (1, "and the weather?"), "{case:?}");
        // That one takes messages in, as any.
        let now = s.t();
        s.say_update("c1", "in Rome", now, 23);
        assert!(steer(&mut s, &sid).is_some(), "{case:?}: an ordinary turn");
        s.complete(&sid, &own, "sunny");
        assert_eq!(phase(&s, &new), Phase::Answered, "{case:?}");
    }
}

/// A pause cuts a turn that took in a correction past a message for another
/// place: at the end both are given again together, as they were, and then the
/// one that waited, told of the correction.
#[test]
fn a_cut_turn_keeps_its_correction_past_one_that_waits() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    let sid = &ids[0];
    let app = |s: &mut Sim, text: &str| {
        let (kind, everyone) = (InputKind::Text, Audience::Everyone);
        s.say_as("c1", text, Surface::Web, kind, human(), everyone)
    };
    let asked = app(&mut s, "paint it");
    let (turn, _) = s.start(sid);
    let waits = s.say("c1", "how far is it?");
    let correction = app(&mut s, "in blue");
    let given = steer(&mut s, sid).expect("it passes the one that waits");
    assert_eq!(given.original, correction);
    steered(&mut s, sid, &given);
    let end = pause(&mut s, &["c1"]);
    cut(&mut s, sid, &turn);
    rests(&mut s, sid, None, &[]);
    until(&mut s, end);
    let_go(&mut s, sid);
    let (turn, inputs) = s.start(sid);
    let read: Vec<_> = inputs.iter().map(|i| i.original.clone()).collect();
    assert_eq!(read, [asked, correction]);
    s.complete(sid, &turn, "painted");
    let (_, inputs) = s.start(sid);
    assert_eq!((inputs.len(), &inputs[0].original), (1, &waits));
    assert!(text(&inputs).ends_with("\n> in blue"), "{inputs:?}");
}

/// The goal's step after one that a pause cut gives no message again: whoever
/// writes is heard in it, as in any.
#[test]
fn the_step_after_a_cut_one_hears_who_writes() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    let sid = &ids[0];
    goal(&mut s, "c1");
    let turn = step(&mut s, sid).expect("a step");
    let end = order(&mut s, &["c1"], 5_000);
    cut(&mut s, sid, &turn);
    rests(&mut s, sid, None, &[]);
    until(&mut s, end);
    s.advance(60_000);
    let turn = step(&mut s, sid).expect("it goes on");
    let asked = s.say("c1", "how far is it?");
    let input = steer(&mut s, sid).expect("it is heard");
    steered(&mut s, sid, &input);
    s.complete(sid, &turn, "half");
    assert_eq!(phase(&s, &asked), Phase::Answered);
}

/// The harness says only after its turn was cut that it had taken a message in.
#[test]
fn a_late_receipt_leads_to_one_continuation_or_none() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Then {
        Nothing,
        Stopped,
        NoQuota,
        Silence,
    }
    for then in [Then::Nothing, Then::Stopped, Then::NoQuota, Then::Silence] {
        let (mut s, ids) = sim(halts(), &["c1"]);
        let sid = &ids[0];
        s.say("c1", "build it");
        let (turn, _) = s.start(sid);
        let late = s.say("c1", "and pay for it");
        let input = steer(&mut s, sid).expect("it is steered");
        let end = pause(&mut s, &["c1"]);
        let cause = if then == Then::NoQuota {
            InterruptCause::QuotaAfterWork { observed_spend: 1 }
        } else {
            InterruptCause::Requested
        };
        let parts = Vec::new();
        s.outcome(sid, &turn, TurnResult::Interrupted { cause, parts });
        match then {
            Then::Stopped => {
                let t = s.t();
                s.core.stop(t, &c("c1"), &human()).unwrap();
                s.drain();
            }
            Then::Silence => {
                for _ in 0..5 {
                    s.advance(60_000);
                }
                s.exit(sid);
                s.boot(sid);
                s.advance(60_000);
                let was = phase(&s, &late);
                assert!(matches!(was, Phase::Uncertain { .. }), "{was:?}");
            }
            _ => {}
        }
        steered(&mut s, sid, &input);
        rests(&mut s, sid, None, &[]);
        until(&mut s, end);
        if then == Then::Stopped {
            let t = s.t();
            resumed(&mut s, "c1", core(t));
        }
        let mut given = 0;
        for _ in 0..4 {
            s.advance(5_000);
            let Some((turn, inputs)) = s.take_prepare(sid) else {
                continue;
            };
            for i in inputs.iter().filter(|i| i.original == late) {
                assert!(i.text.contains("paused everything"), "{i:?}");
                given += 1;
            }
            s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
            for i in inputs {
                let (turn, attempt) = (turn.clone(), i.attempt);
                s.event(sid, AdapterEvent::Accepted { turn, attempt });
            }
            s.complete(sid, &turn, "done");
        }
        let was = phase(&s, &late);
        assert_eq!(
            given,
            usize::from(then == Then::Nothing),
            "{then:?} {was:?}"
        );
        let right = match then {
            Then::Nothing => was == Phase::Answered,
            Then::Stopped => was == Phase::Interrupted,
            Then::NoQuota => matches!(was, Phase::Reconciliation { .. }),
            Then::Silence => matches!(was, Phase::Uncertain { .. }),
        };
        assert!(right, "{then:?} {was:?}");
    }
}

/// "In 90 seconds" is as far away when the pause ends as when it began, alone
/// or beside another condition.
#[test]
fn a_time_that_is_waited_for_keeps_what_was_left_of_it() {
    let time = || WaitCondition::Time { after_ms: 90_000 };
    let file = WaitCondition::File {
        path: "/w/done".into(),
    };
    let any = WaitCondition::Any {
        of: vec![file, time()],
    };
    for on in [time(), any] {
        let (mut s, ids) = sim(caps(), &["c1"]);
        let sid = &ids[0];
        s.say("c1", "hello");
        s.serve(sid, "hello");
        goal(&mut s, "c1");
        let turn = step(&mut s, sid).unwrap();
        let wait = ControllerOp::GoalWait {
            reason: "the build".into(),
            on: on.clone(),
            deadline_ms: None,
            every_ms: None,
        };
        call(&mut s, sid, &turn, wait);
        s.complete(sid, &turn, "I wait");
        s.advance(30_000);
        let end = pause(&mut s, &["c1"]);
        until(&mut s, end);
        s.advance(50_000);
        let waits = |s: &Sim| s.obs().goals[0].waiting.is_some();
        assert!(waits(&s), "it came early: {on:?}");
        s.advance(15_000);
        assert!(!waits(&s), "it never came: {on:?}");
    }
}

/// Asked again while work is still seen running, a Resume that waits counts
/// for all that was ordered until then: a newer pause does not hold it.
#[test]
fn a_second_resume_counts_against_a_newer_pause_while_work_runs() {
    let (mut s, ids) = sim(halts(), &["c1"]);
    let sid = &ids[0];
    s.say("c1", "Hello");
    s.serve(sid, "hello");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    rests(&mut s, sid, None, &[]);
    s.exit(sid);
    s.boot(sid);
    let ask = |s: &mut Sim| {
        let t = s.t();
        let core = &mut s.core;
        core.resume_or_tell(t, &c("c1"), human(), None).unwrap();
        s.drain();
    };
    ask(&mut s);
    rests(&mut s, sid, Some("a late wake"), &[]);
    pause(&mut s, &["c1"]);
    assert!(s.core.resume_kept(&c("c1")) && s.core.paused(&c("c1")));
    ask(&mut s);
    let last = s.obs().deliveries.pop().unwrap().text;
    assert!(last.contains("You already asked"), "{last}");
    assert!(s.core.resume_kept(&c("c1")) && !s.core.paused(&c("c1")));
    let o = s.say("c1", "Go on");
    rests(&mut s, sid, None, &[]);
    s.serve(sid, "done");
    assert_eq!(phase(&s, &o), Phase::Answered);
}

fn reports(s: &mut Sim, sid: &SessionId, mut report: serde_json::Value) {
    report["event"] = json!("background");
    s.event(sid, serde_json::from_value(report).unwrap());
}

fn told_tasks() -> Capabilities {
    Capabilities {
        background: Some(BackgroundSupport { wakes: true }),
        ..caps()
    }
}

/// The harness is given its time to tell the end of a task, and its own run
/// that reads it the longest that a turn may last: neither has it in a pause.
#[test]
fn what_the_harness_has_to_tell_is_given_its_time_without_the_pause() {
    let (grace, limit) = (config().wait_background_grace_ms, config().turn_max_ms);
    for reading in [false, true] {
        let (mut s, ids) = sim(told_tasks(), &["c1"]);
        let sid = &ids[0];
        s.say("c1", "review it");
        let (turn, _) = s.start(sid);
        reports(&mut s, sid, json!({ "tasks": ["review"], "ids": ["t1"] }));
        s.complete(sid, &turn, "a subagent reviews it");
        let end = json!({ "task": "review", "id": "t1", "status": "done" });
        reports(&mut s, sid, json!({ "tasks": [], "ended": [end] }));
        let had = if reading { limit } else { grace };
        if reading {
            reports(&mut s, sid, json!({ "tasks": [], "reading": ["t1"] }));
            s.advance(grace);
        }
        let came = |s: &mut Sim| {
            let all = s.obs().deliveries;
            let stalled = all.iter().any(|d| d.text.contains("has not finished"));
            (stalled, s.take_prepare(sid).is_some())
        };
        s.advance(had / 2);
        let end = order(&mut s, &["c1"], had);
        until(&mut s, end);
        assert_eq!(came(&mut s), (false, false), "reading {reading}");
        s.advance(had / 2 - 1_000);
        assert_eq!(came(&mut s), (false, false), "reading {reading}");
        s.advance(2_000);
        assert_eq!(came(&mut s), (reading, !reading));
    }
}

/// What is read of a task that has no record here holds a goal as long as a
/// turn may last, not counting a pause.
#[test]
fn a_goal_waits_for_what_is_read_without_counting_the_pause() {
    let limit = config().turn_max_ms;
    let (mut s, ids) = sim(told_tasks(), &["c1"]);
    let sid = &ids[0];
    goal(&mut s, "c1");
    let first = step(&mut s, sid).unwrap();
    reports(&mut s, sid, json!({ "tasks": ["build"], "ids": ["t1"] }));
    s.complete(sid, &first, "it builds");
    assert!(step(&mut s, sid).is_none(), "it waits for the build");
    let read = json!({ "tasks": [], "told": ["t1"], "reading": ["t9"] });
    reports(&mut s, sid, read);
    s.advance(config().wait_background_grace_ms + limit / 2);
    assert!(s.take_prepare(sid).is_none());
    let end = order(&mut s, &["c1"], limit);
    until(&mut s, end);
    assert!(s.take_prepare(sid).is_none(), "the pause is not counted");
    s.advance(limit);
    assert!(s.take_core_continuation(sid).is_some());
}

/// A provider's reset keeps its date through a pause, and what is read then
/// holds the goal as long as a turn may last from that date, not counting the
/// pause.
#[test]
fn a_goal_that_was_refused_waits_for_what_is_read_without_counting_the_pause() {
    let limit = config().turn_max_ms;
    let (mut s, ids) = sim(told_tasks(), &["c1"]);
    let sid = &ids[0];
    goal(&mut s, "c1");
    let first = step(&mut s, sid).unwrap();
    reports(&mut s, sid, json!({ "tasks": ["build"], "ids": ["t1"] }));
    s.complete(sid, &first, "it builds");
    assert!(step(&mut s, sid).is_none(), "it waits for the build");
    reports(&mut s, sid, json!({ "tasks": [], "told": ["t1"] }));
    s.advance(config().wait_background_grace_ms + 2_000);
    let next = s.take_core_continuation(sid).expect("it goes on");
    let reset = Timestamp(s.now + 60_000);
    let refused = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Quota,
        reset: Some(reset),
    };
    s.outcome(sid, &next, refused);
    let read = json!({ "tasks": [], "reading": ["t9"] });
    reports(&mut s, sid, read);
    s.advance(60_000 + limit / 2);
    assert!(s.take_core_continuation(sid).is_none(), "it is read");
    let end = order(&mut s, &["c1"], limit);
    until(&mut s, end);
    s.advance(1_000);
    let went = s.take_core_continuation(sid);
    assert!(went.is_none(), "the pause is not counted");
    s.advance(limit / 2);
    assert!(s.take_core_continuation(sid).is_some());
}

/// What ended after a pause is told when it is due: a grace that nobody gave
/// did not begin in the pause.
#[test]
fn an_end_that_has_no_grace_is_told_at_once_after_a_pause() {
    for (wakes, untold) in [(true, true), (false, false)] {
        let caps = Capabilities {
            background: Some(BackgroundSupport { wakes }),
            ..caps()
        };
        let (mut s, ids) = sim(caps, &["c1"]);
        let sid = &ids[0];
        let end = pause(&mut s, &["c1"]);
        until(&mut s, end);
        s.say("c1", "review it");
        let (turn, _) = s.start(sid);
        reports(&mut s, sid, json!({ "tasks": ["review"], "ids": ["t1"] }));
        s.complete(sid, &turn, "a subagent reviews it");
        let end = json!({ "task": "review", "id": "t1", "status": "done", "untold": untold });
        reports(&mut s, sid, json!({ "tasks": [], "ended": [end] }));
        s.advance(1_000);
        assert!(s.take_prepare(sid).is_some(), "wakes {wakes}");
    }
}

/// The harness has the grace and then the longest that a turn may last: a
/// pause in the first takes nothing from the second.
#[test]
fn a_pause_in_the_grace_is_not_of_the_run_that_reads() {
    let (grace, limit) = (config().wait_background_grace_ms, config().turn_max_ms);
    let (mut s, ids) = sim(told_tasks(), &["c1"]);
    let sid = &ids[0];
    s.say("c1", "review it");
    let (turn, _) = s.start(sid);
    reports(&mut s, sid, json!({ "tasks": ["review"], "ids": ["t1"] }));
    s.complete(sid, &turn, "a subagent reviews it");
    let end = json!({ "task": "review", "id": "t1", "status": "done" });
    reports(&mut s, sid, json!({ "tasks": [], "ended": [end] }));
    reports(&mut s, sid, json!({ "tasks": [], "reading": ["t1"] }));
    s.advance(grace / 2);
    let end = pause(&mut s, &["c1"]);
    until(&mut s, end);
    let stalled = |s: &Sim| {
        let all = s.obs().deliveries;
        all.iter().any(|d| d.text.contains("has not finished"))
    };
    s.advance(limit + 1_000);
    assert!(!stalled(&s), "nearly half of the grace is left");
    s.advance(grace / 2);
    assert!(stalled(&s));
}

/// Opening a session gives no work: a worker that could not is replaced in a
/// pause as at any time, and under a Stop at the pace of the Stop.
#[test]
fn a_session_that_did_not_open_is_tried_again_in_a_pause() {
    for stop in [false, true] {
        let (mut s, ids) = sim(caps(), &["c1"]);
        let sid = &ids[0];
        s.say("c1", "Hello");
        s.serve(sid, "hello");
        s.exit(sid);
        let late = s.say("c1", "And now");
        s.advance(1_000);
        let end = pause(&mut s, &["c1"]);
        if stop {
            let t = s.t();
            s.core.stop(t, &c("c1"), &human()).unwrap();
            s.drain();
        }
        s.started.clear();
        s.ended.clear();
        s.describe(sid);
        assert!(s.take_open(sid));
        let gave_up = json!({ "event": "open_failed", "reason": "locked" });
        s.event(sid, serde_json::from_value(gave_up).unwrap());
        s.exit(sid);
        for _ in 0..40 {
            s.advance(1_000);
        }
        let again = !s.started.is_empty();
        assert_eq!(again, !stop, "stop {stop}");
        if stop {
            let t = s.t();
            s.core.resume(t, &c("c1")).unwrap();
            s.drain();
            s.advance(10_000);
        }
        s.boot(sid);
        assert!(stop || s.take_prepare(sid).is_none(), "it waits");
        until(&mut s, end);
        s.serve(sid, "served");
        assert_eq!(phase(&s, &late), Phase::Answered, "stop {stop}");
    }
}
