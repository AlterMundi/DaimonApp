//! The person pauses everything for a time: the turns are cut, nothing begins
//! by itself, the person is answered, and at its date all goes on with nothing
//! lost, repeated in the dark or held against anybody.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ControllerOp, ControllerReply, Request,
    SteerAck, TurnInput, WaitCondition,
};
use daimon_core::engine::{PauseRow, Paused};
use daimon_core::ids::{OriginalId, RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Author, CommissionState, ConsultScope, GoalStatus, InterruptCause, Phase, TurnResult,
    Visibility,
};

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
    order(s, all, "tg:1", WINDOW)
}

fn order(s: &mut Sim, all: &[&str], key: &str, ms: u64) -> Timestamp {
    let at = s.t();
    let until = at.plus(ms);
    for id in all {
        let now = s.t();
        s.core
            .pause_everything(now, &c(id), key, at, until)
            .unwrap();
    }
    s.drain();
    until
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
    let now = s.t();
    // The door took the order after this was written.
    let before = s.say("c1", "two");
    s.core
        .pause_everything(now, &c("c1"), "tg:1", at, at.plus(WINDOW))
        .unwrap();
    s.drain();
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
    let after = s.obs();
    let stood = after.consultations[0].deadline.0 - deadline.0;
    assert!((WINDOW - 200..=WINDOW).contains(&stood), "{stood}");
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
    let deadline = |s: &Sim| {
        let g = &s.obs().goals[0];
        g.waiting.as_ref().and_then(|w| w.deadline)
    };
    let before = deadline(&s).unwrap();
    let end = pause(&mut s, &["c1"]);
    s.advance(WINDOW / 2);
    assert_eq!(deadline(&s), Some(before), "it waits still");
    until(&mut s, end);
    let after = deadline(&s).expect("it waits still");
    assert!((WINDOW - 100..=WINDOW).contains(&(after.0 - before.0)));
    assert!(s.take_prepare(sid).is_none());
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
    let end = pause(&mut s, &["c1", "c2", "c3"]);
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
    let at = s.t();
    s.core
        .pause_everything(at, &c("c1"), "tg:1", at, end)
        .unwrap();
    s.drain();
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
    let t = s.t();
    s.core
        .pause_everything(t, &c("c1"), "tg:0", Timestamp(1), t)
        .unwrap();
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
    order(&mut s, &["c1"], "tg:2", WINDOW);
    rests(&mut s, &sid, None, &[]);
    let waits = s.module("c1", "an event");
    s.advance(1_000);
    let t = s.t();
    s.core.end_pause(t, &c("c1")).unwrap();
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
        let now = s.t();
        let until = at.plus(WINDOW);
        s.core
            .pause_everything(now, &c(id), "tg:1", at, until)
            .unwrap();
    }
    s.drain();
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
/// the order was read: the step is cut, and the person answered in the pause.
#[test]
fn a_step_that_took_in_a_later_message_is_cut_and_the_message_answered() {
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
    let (now, end) = (s.t(), at.plus(WINDOW));
    s.core
        .pause_everything(now, &c("c1"), "tg:1", at, end)
        .unwrap();
    s.drain();
    cut(&mut s, sid, &turn);
    rests(&mut s, sid, None, &[]);
    let (answer, inputs) = s.start(sid);
    assert_eq!(inputs.len(), 1);
    assert!(text(&inputs).contains("are you there?"));
    s.complete(sid, &answer, "here");
    assert_eq!(phase(&s, &asked), Phase::Answered);
    // Once, and the goal waits for the end.
    s.advance(60_000);
    assert!(s.take_prepare(sid).is_none());
    assert!(step(&mut s, sid).is_none(), "a step in the pause");
    until(&mut s, end);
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
    };
    s.event(&ids[0], background);
    s.say_sent("c1", "and this?", at.plus(5_000));
    s.start(&ids[0]);
    let now = s.t();
    s.core
        .pause_everything(now, &c("c1"), "tg:1", at, at.plus(WINDOW))
        .unwrap();
    s.drain();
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
    let deadline = |s: &Sim| s.obs().consultations[0].deadline.0;
    let before = deadline(&s);
    pause(&mut s, &["c1", "c2"]);
    let t = s.t();
    s.core.resume_as(t, &c("c1"), human()).unwrap();
    s.advance(600_000);
    let end = order(&mut s, &["c1", "c2"], "tg:2", WINDOW);
    until(&mut s, end);
    let stood = deadline(&s) - before;
    assert!(stood >= 600_000 + WINDOW - 500, "{stood}");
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

fn stand(s: &mut Sim, id: &str, all: &[(&str, u64, u64)]) {
    let rows: Vec<PauseRow> = all
        .iter()
        .map(|(order, since, end)| PauseRow {
            order: (*order).into(),
            at: Timestamp(*since),
            since: Timestamp(*since),
            end: Timestamp(*end),
        })
        .collect();
    let now = s.t();
    s.core.take_pauses(now, &c(id), &rows).unwrap();
    s.drain();
}

fn resumed(s: &mut Sim, id: &str, asked: Timestamp) {
    let now = s.t();
    s.core.resume_or_tell(now, &c(id), human(), asked).unwrap();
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
    let end = order(&mut s, &["c1"], "tg:1", 5_000);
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
    s.complete(sid, &turn, "built");
    assert_eq!(phase(&s, &cut_one), Phase::Answered);
    s.advance(60_000);
    assert!(s.take_prepare(sid).is_none(), "once");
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
            resumed(&mut s, "c1", t);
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

/// The entry was down for a part of the pause or for all of it: what counts is
/// how long that stood, once.
#[test]
fn the_time_that_a_pause_stood_counts_also_with_nobody_serving() {
    let min = 60_000;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&sid, "hello");
    goal(&mut s, "c1");
    let turn = step(&mut s, &sid).unwrap();
    let wait = ControllerOp::GoalWait {
        reason: "the build".into(),
        on: WaitCondition::File {
            path: "/w/done".into(),
        },
        deadline_ms: Some(60 * min),
        every_ms: None,
    };
    call(&mut s, &sid, &turn, wait);
    s.complete(&sid, &turn, "I wait");
    let deadline = |s: &Sim| {
        let g = &s.obs().goals[0];
        g.waiting.as_ref().and_then(|w| w.deadline).unwrap().0
    };
    let (first, begin) = (deadline(&s), s.now);
    let at = |m: u64| begin + m * min;
    // Placed here; it ended early, two minutes later, with nobody here.
    stand(&mut s, "c1", &[("tg:1", at(0), at(15))]);
    assert!(s.core.paused(&c("c1")));
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), at(16));
    let one = ("tg:1", at(0), at(2));
    stand(&mut s, "c1", &[one]);
    assert!(!s.core.paused(&c("c1")));
    assert_eq!(deadline(&s) - first, 2 * min);
    drop(s);
    // A whole one passed, and one was replaced by another that still stands.
    let mut s = Sim::reopen(&path, config(), caps(), at(30));
    let all = [
        one,
        ("tg:2", at(17), at(18)),
        ("tg:3", at(20), at(25)),
        ("tg:4", at(25), at(40)),
    ];
    for _ in 0..2 {
        stand(&mut s, "c1", &all);
    }
    assert!(s.core.paused(&c("c1")));
    assert_eq!(deadline(&s) - first, (2 + 1 + 5) * min);
    drop(s);
    // The last one was replaced too, while nobody was here, and that is over.
    let mut s = Sim::reopen(&path, config(), caps(), at(50));
    let mut all = all.to_vec();
    all[3].2 = at(32);
    all.push(("tg:5", at(32), at(45)));
    stand(&mut s, "c1", &all);
    assert!(!s.core.paused(&c("c1")));
    assert_eq!(deadline(&s) - first, (2 + 1 + 5 + 20) * min);
    s.boot(&sid);
    s.advance(min);
    assert_eq!(deadline(&s) - first, (2 + 1 + 5 + 20) * min);
}

/// One that stands and is replaced while nobody is here does not end first.
#[test]
fn a_pause_that_another_replaced_while_nobody_served_counts_once() {
    let min = 60_000;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    s.conversation("c1", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.conversation("c2", "alpha");
    let sid = s.obs().conversations[0].session.clone().unwrap();
    s.say("c1", "get a verdict");
    let (turn, _) = s.start(&sid);
    consult(&mut s, &sid, &turn, "c2");
    let deadline = |s: &Sim| s.obs().consultations[0].deadline.0;
    let (first, begin) = (deadline(&s), s.now);
    let at = |m: u64| begin + m * min;
    stand(&mut s, "c1", &[("tg:1", at(0), at(15))]);
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), at(17));
    let all = [("tg:1", at(0), at(5)), ("tg:2", at(5), at(20))];
    stand(&mut s, "c1", &all);
    assert!(s.core.paused(&c("c1")));
    let end = at(20) - s.now;
    s.advance(end);
    assert_eq!(deadline(&s) - first, 20 * min);
}

/// A Resume that waits for a Stop to be seen through is of when it was asked:
/// it does not end a pause ordered after it, also across a restart.
#[test]
fn a_resume_that_was_kept_does_not_end_a_later_pause() {
    for restarts in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), halts());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "hello");
        s.serve(&sid, "hello");
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        rests(&mut s, &sid, None, &[]);
        s.exit(&sid);
        s.boot(&sid);
        let t = s.t();
        resumed(&mut s, "c1", t);
        assert!(s.core.stopped(&c("c1")) && s.core.resume_kept(&c("c1")));
        s.advance(500);
        let end = pause(&mut s, &["c1"]);
        if restarts {
            let now = s.now;
            drop(s);
            s = Sim::reopen(&path, config(), halts(), now + 500);
            s.boot(&sid);
        }
        let waits = s.module("c1", "an event");
        rests(&mut s, &sid, None, &[]);
        assert!(!s.core.stopped(&c("c1")), "the Stop is over, as asked");
        assert!(s.core.paused(&c("c1")), "the later order stands");
        s.advance(5_000);
        assert!(s.take_prepare(&sid).is_none());
        rests(&mut s, &sid, None, &[]);
        until(&mut s, end);
        s.serve(&sid, "seen");
        assert!(phase(&s, &waits).is_terminal());
    }
}

/// What the person wrote last counts, in whatever order it is read here.
#[test]
fn a_resume_and_an_order_count_by_when_they_were_written() {
    let (mut s, ids) = sim(halts(), &["c1", "c2"]);
    s.advance(400_000);
    let at = Timestamp(s.now / 1_000 * 1_000 - 10_000);
    let (before, after) = (Timestamp(at.0 - 5_000), at.plus(5_000));
    let place = |s: &mut Sim, id: &str| {
        let now = s.t();
        s.core
            .pause_everything(now, &c(id), "tg:1", at, at.plus(WINDOW))
            .unwrap();
        s.drain();
    };
    place(&mut s, "c1");
    resumed(&mut s, "c1", before);
    assert!(s.core.paused(&c("c1")), "an earlier Resume ended it");
    resumed(&mut s, "c1", after);
    assert_eq!(state(&s, "c1"), Some(Paused::Lifted));
    // Here the Resume was read first, with nothing to resume yet.
    s.say("c2", "work");
    let (turn, _) = s.start(&ids[1]);
    resumed(&mut s, "c2", after);
    place(&mut s, "c2");
    assert_eq!(state(&s, "c2"), Some(Paused::Lifted));
    let asked = |r: &Request| matches!(r, Request::Interrupt { .. });
    assert!(s.take_request(&ids[1], asked).is_none(), "it was cut");
    s.complete(&ids[1], &turn, "done");
}
