//! Leaving for another version of the core at rest: the adapter says whether
//! it is, no answer is not rest, and the goal's continuation the harness is
//! refused meanwhile has one owner, the goal's stored wake: one turn takes
//! it, here or in the next process, a person's message first and never under
//! a Stop, a pause, a wait or the brake.

mod common;

use std::path::{Path, PathBuf};

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, CloseAnswer, ContinuationDecision, ControllerOp, ControllerReply,
    RecoveredTurn, Request, WaitCondition,
};
use daimon_core::ids::{RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{Phase, ResolveAction, ResultPart, TurnResult};
use daimon_core::{CoreConfig, CoreError, Store};

const LIMIT: u32 = 3;

fn leaves() -> Capabilities {
    Capabilities {
        close_at_rest: true,
        // A message that comes while a turn runs waits for its own.
        steer: false,
        ..caps()
    }
}

fn gated() -> CoreConfig {
    CoreConfig {
        automatic_limit: LIMIT,
        human_goal_limit: LIMIT,
        turn_deadline_ms: 600_000,
        ingress_gate: true,
        ..config()
    }
}

fn update(s: &mut Sim, to: Option<&str>) {
    let t = s.t();
    s.core.update_to(t, to.map(String::from)).unwrap();
    s.drain();
}

fn asked(s: &mut Sim, sid: &SessionId) -> bool {
    s.take_request(sid, |r| *r == Request::CloseAtRest)
        .is_some()
}

fn answer(s: &mut Sim, sid: &SessionId, answer: CloseAnswer) {
    s.event(sid, AdapterEvent::Close { answer });
}

fn stays(why: &str) -> CloseAnswer {
    CloseAnswer::Stays {
        why: why.into(),
        shut: false,
    }
}

/// Asked, it says that it is at rest: the moment to leave at.
fn rests(s: &mut Sim, sid: &SessionId) -> u64 {
    assert!(asked(s, sid));
    assert_eq!(s.core.resting(), None);
    answer(s, sid, CloseAnswer::Rests);
    s.core.resting().unwrap()
}

/// The entry says to leave; whether the adapter was told.
fn leave(s: &mut Sim, sid: &SessionId) -> bool {
    let moment = s.core.resting().unwrap();
    let t = s.t();
    assert!(s.core.leave(t, moment).unwrap());
    s.drain();
    s.take_request(sid, |r| *r == Request::Leave).is_some()
}

fn why(s: &Sim) -> String {
    s.core.crossing().unwrap().why.unwrap_or_default()
}

/// One conversation, idle, whose adapter can leave.
fn idle() -> (Sim, SessionId) {
    let mut s = Sim::with(config(), Store::memory().unwrap(), leaves());
    let sid = s.conversation("c1", "alpha");
    (s, sid)
}

#[test]
fn it_leaves_only_once_the_adapter_says_it_is_at_rest() {
    let (mut s, sid) = idle();
    assert!(!s.core.crossed());
    update(&mut s, Some("v2"));
    assert!(asked(&mut s, &sid));
    assert!(!s.core.crossed());
    answer(&mut s, &sid, stays("1 task in the background: a build"));
    assert!(!s.core.crossed());
    assert_eq!(why(&s), "1 task in the background: a build");
    // It serves meanwhile, and a turn's end is a moment to ask again.
    s.say("c1", "hi");
    let (turn, _) = s.start(&sid);
    assert!(!asked(&mut s, &sid));
    s.advance(20_000);
    assert!(!asked(&mut s, &sid), "never with a turn running");
    assert!(why(&s).starts_with("a turn runs"), "{}", why(&s));
    s.complete(&sid, &turn, "hello");
    assert!(asked(&mut s, &sid));
    answer(&mut s, &sid, CloseAnswer::Rests);
    assert!(!s.core.crossed(), "it is at rest; nobody said to leave");
    assert!(why(&s).contains("v2 looks whether it can start"));
    assert!(leave(&mut s, &sid));
    assert!(!s.core.crossed(), "it was told; it has not ended");
    // What arrives now waits for the next version.
    let waits = s.say("c1", "are you there?");
    assert!(s.take_prepare(&sid).is_none());
    answer(&mut s, &sid, CloseAnswer::Closed);
    s.started.clear();
    s.exit(&sid);
    assert!(s.started.is_empty(), "no worker of this version again");
    assert_eq!(s.original(&waits).phase, Phase::Queued);
}

/// What was handed to Telegram and has no receipt keeps the process; one
/// whose fate nobody knows does not keep it for ever.
#[test]
fn only_a_delivery_on_its_way_keeps_it() {
    let (mut s, sid) = idle();
    s.say("c1", "hi");
    s.serve(&sid, "hello");
    let delivery = s.obs().deliveries[0].id.clone();
    let t = s.t();
    s.core.delivery_sending(t, &delivery).unwrap();
    s.drain();
    update(&mut s, Some("v2"));
    assert!(asked(&mut s, &sid));
    answer(&mut s, &sid, CloseAnswer::Rests);
    assert_eq!(s.core.resting(), None);
    assert_eq!(why(&s), "a message is being sent");
    let t = s.t();
    s.core.delivery_unacknowledged(t, &delivery).unwrap();
    assert!(leave(&mut s, &sid));
    answer(&mut s, &sid, CloseAnswer::Closed);
    assert!(s.core.crossed());
    // Nor one that a person resolved, sent again or dismissed.
    for action in [ResolveAction::SendAgain, ResolveAction::Dismissed] {
        let mut all = s.obs().deliveries.into_iter();
        let seen = all.find(|d| d.id == delivery).unwrap();
        let attempt = seen.state.attempt().unwrap();
        let (t, by) = (s.t(), human());
        s.core
            .resolve_delivery(t, (&delivery, &attempt), action, by, "looked".into())
            .unwrap();
        assert!(s.core.crossed());
        if action == ResolveAction::SendAgain {
            let t = s.t();
            s.core.delivery_sending(t, &delivery).unwrap();
            assert!(!s.core.crossed(), "on its way again");
            let t = s.t();
            s.core.delivery_unacknowledged(t, &delivery).unwrap();
        }
    }
}

#[test]
fn no_answer_and_no_capability_are_not_rest() {
    let (mut s, sid) = idle();
    update(&mut s, Some("v2"));
    assert!(asked(&mut s, &sid));
    s.say("c1", "hi");
    s.advance(29_000);
    assert!(s.take_prepare(&sid).is_none());
    s.advance(2_000);
    assert!(s.take_prepare(&sid).is_some(), "it goes on");
    assert!(!s.core.crossed());

    let mut s = Sim::with(config(), Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    update(&mut s, Some("v2"));
    s.advance(60_000);
    assert!(!asked(&mut s, &sid));
    assert!(!s.core.crossed());
    assert_eq!(why(&s), "its adapter cannot say whether it is at rest");
}

/// A pause of the host is no silence of the adapter: neither the question nor
/// the order to leave runs out by it.
#[test]
fn a_host_that_did_not_listen_judges_no_adapter() {
    let (mut s, sid) = idle();
    update(&mut s, Some("v2"));
    assert!(asked(&mut s, &sid));
    s.now += 3_600_000;
    s.advance(1);
    answer(&mut s, &sid, CloseAnswer::Rests);
    assert!(leave(&mut s, &sid), "the answer still counts");
    s.now += 3_600_000;
    s.advance(1);
    assert!(!s.ended.contains(&sid));
    s.advance(60_000);
    assert!(s.ended.contains(&sid));
}

/// The version is current again before the process left: it goes on here.
#[test]
fn a_withdrawn_update_serves_again() {
    let (mut s, sid) = idle();
    update(&mut s, Some("v2"));
    rests(&mut s, &sid);
    assert!(leave(&mut s, &sid));
    answer(&mut s, &sid, CloseAnswer::Closed);
    s.exit(&sid);
    s.say("c1", "hi");
    s.started.clear();
    update(&mut s, None);
    assert_eq!(s.started.len(), 1);
    s.boot(&sid);
    s.serve(&sid, "hello");

    // One that was only asked goes on as it was.
    update(&mut s, Some("v2"));
    rests(&mut s, &sid);
    s.say("c1", "and now?");
    assert!(s.take_prepare(&sid).is_none());
    update(&mut s, None);
    s.serve(&sid, "yes");
    // An answer that comes after that says nothing.
    update(&mut s, Some("v2"));
    assert!(asked(&mut s, &sid));
    update(&mut s, None);
    answer(&mut s, &sid, CloseAnswer::Rests);
    s.say("c1", "still there?");
    s.serve(&sid, "yes");

    // One that was told to leave is given nothing more, and is replaced.
    update(&mut s, Some("v2"));
    rests(&mut s, &sid);
    assert!(leave(&mut s, &sid));
    update(&mut s, None);
    s.say("c1", "and now?");
    assert!(s.take_prepare(&sid).is_none());
    answer(&mut s, &sid, CloseAnswer::Closed);
    s.exit(&sid);
    s.boot(&sid);
    s.serve(&sid, "yes");
}

/// A permission is of one moment: whatever begins after it ends it.
#[test]
fn work_that_begins_withdraws_the_close() {
    let (mut s, sid) = idle();
    update(&mut s, Some("v2"));
    let moment = rests(&mut s, &sid);
    let waits = s.say("c1", "are you there?");
    answer(&mut s, &sid, stays("it is in a turn"));
    assert_eq!(why(&s), "it is in a turn");
    let t = s.t();
    assert!(!s.core.leave(t, moment).unwrap());
    s.drain();
    assert!(s.take_request(&sid, |r| *r == Request::Leave).is_none());
    s.serve(&sid, "yes");
    assert_ne!(s.original(&waits).phase, Phase::Queued);
    // At rest again: another moment, and another question to the other one.
    let again = rests(&mut s, &sid);
    assert_ne!(again, moment);
    // Nor is what was asked of one version a permission for another.
    update(&mut s, Some("v3"));
    assert!(s.core.resting().is_some_and(|m| m != again));
    let t = s.t();
    assert!(!s.core.leave(t, again).unwrap());
    assert!(leave(&mut s, &sid));
    answer(&mut s, &sid, CloseAnswer::Closed);
    assert!(s.core.crossed());
}

/// A turn that began in the very moment it left is not cut and not hidden:
/// Stop is not confirmed while it runs, and what waits is served after it,
/// however long it takes.
#[test]
fn a_turn_that_begins_as_it_leaves_ends_first() {
    for (stopped, withdrawn) in [(false, false), (true, false), (false, true), (true, true)] {
        let caps = Capabilities {
            halt: true,
            ..leaves()
        };
        let mut s = Sim::with(config(), Store::memory().unwrap(), caps);
        let sid = s.conversation("c1", "alpha");
        update(&mut s, Some("v2"));
        rests(&mut s, &sid);
        assert!(leave(&mut s, &sid));
        if stopped {
            // Nobody has said yet that it left, nor that nothing runs.
            let t = s.t();
            s.core.stop(t, &c("c1"), &human()).unwrap();
            s.drain();
            assert!(!confirmed(&s));
        }
        answer(
            &mut s,
            &sid,
            CloseAnswer::Stays {
                why: "it is in a turn".into(),
                shut: true,
            },
        );
        assert!(!s.core.crossed());
        if withdrawn {
            update(&mut s, None);
        } else if !stopped {
            assert!(why(&s).contains("in a turn"), "{}", why(&s));
        }
        let waits = s.say("c1", "are you there?");
        s.started.clear();
        if stopped {
            s.advance(1_000);
            assert!(!confirmed(&s), "it works");
            s.advance(10_000);
            assert_eq!(s.ended, std::slice::from_ref(&sid), "a person's Stop");
            assert!(!confirmed(&s));
            s.exit(&sid);
            assert!(confirmed(&s));
            continue;
        }
        s.advance(3_600_000);
        assert!(s.ended.is_empty(), "nobody cuts it");
        assert!(s.take_prepare(&sid).is_none());
        assert_eq!(s.original(&waits).phase, Phase::Queued);
        s.exit(&sid);
        s.boot(&sid);
        if !withdrawn {
            // The next worker is asked first: served here, or there.
            assert!(asked(&mut s, &sid));
            answer(&mut s, &sid, stays("a task runs"));
        }
        s.serve(&sid, "yes");
    }
}

fn confirmed(s: &Sim) -> bool {
    let all = s.obs().deliveries;
    all.iter().any(|d| d.text.starts_with("Stopped"))
}

/// One that was told to leave, and neither does nor says why not, is
/// replaced, whatever is current by then. Nothing makes that time longer.
#[test]
fn a_worker_that_was_told_to_leave_and_is_silent_is_ended() {
    for (withdrawn, again) in [(false, false), (true, false), (true, true)] {
        let (mut s, sid) = idle();
        update(&mut s, Some("v2"));
        rests(&mut s, &sid);
        assert!(leave(&mut s, &sid));
        if withdrawn {
            update(&mut s, None);
        }
        if again {
            update(&mut s, Some("v3"));
        }
        let waits = s.say("c1", "are you there?");
        for _ in 0..11 {
            s.advance(5_000);
            answer(&mut s, &sid, CloseAnswer::Rests);
        }
        assert!(s.ended.is_empty() && s.take_prepare(&sid).is_none());
        s.advance(10_000);
        let what = format!("withdrawn {withdrawn} again {again}");
        assert_eq!(s.ended, std::slice::from_ref(&sid), "{what}");
        s.exit(&sid);
        s.boot(&sid);
        s.advance(1_000);
        assert!(s.take_prepare(&sid).is_some(), "{what}");
        assert_ne!(s.original(&waits).phase, Phase::Queued, "{what}");
    }
}

/// A Stop ended the worker for what it ran by itself, and no other starts
/// before the resume: nothing runs, so nothing waits. A resume that comes
/// before it left withdraws that.
#[test]
fn a_worker_that_a_stop_ended_does_not_keep_it() {
    let mut s = Sim::with(
        config(),
        Store::memory().unwrap(),
        Capabilities {
            halt: true,
            ..leaves()
        },
    );
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "Hello");
    s.serve(&sid, "hello");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.advance(config().interrupt_grace_ms + 1);
    s.exit(&sid);
    assert!(confirmed(&s));
    update(&mut s, Some("v2"));
    let moment = s.core.resting().expect("nothing runs");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    assert_eq!(s.core.resting(), None, "its worker comes back");
    let t = s.t();
    assert!(!s.core.leave(t, moment).unwrap());
    s.boot(&sid);
    rests(&mut s, &sid);
}

/// A version whose adapter does not start any more is left all the same,
/// also with a message that waits.
#[test]
fn a_session_that_does_not_open_here_does_not_keep_it() {
    let (mut s, sid) = idle();
    s.exit(&sid);
    let waits = s.say("c1", "hi");
    update(&mut s, Some("v2"));
    assert!(!s.core.crossed(), "the first time may be chance");
    for _ in 0..4 {
        s.exit(&sid);
        s.advance(1_000);
    }
    assert!(!leave(&mut s, &sid), "it has no worker to tell");
    assert!(s.core.crossed(), "{}", why(&s));
    assert_eq!(s.original(&waits).phase, Phase::Queued);
}

// ---- the continuation refused while the adapter is asked -----------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Adapter {
    Accepts,
    Refuses,
    Silent,
    /// It dies at the first question; the next worker accepts.
    Dies,
    /// It accepts, and a turn of its own begins before it is told to leave.
    Wakes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Message {
    Never,
    Before,
    During,
    After,
    /// A voice that comes during the question: the journal has it at once,
    /// the core only once it is written down, long after any answer.
    Voice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Nothing,
    Stop,
    Pause,
    Wait,
    Brake,
}

fn done(turn: &TurnId) -> TurnResult {
    TurnResult::Completed {
        parts: vec![ResultPart {
            text: format!("done with {turn}"),
            audience: None,
        }],
        files: Vec::new(),
    }
}

/// The entry, the host and the harness around the core: an operation of the
/// entry that fails is tried again; an event of the harness that fails costs
/// it its worker, and another opens.
struct Run {
    s: Sim,
    sid: SessionId,
    path: PathBuf,
    adapter: Adapter,
    message: Message,
    control: Control,
    /// The operation whose write fails, counted from the start.
    fails: Option<usize>,
    ops: usize,
    questions: usize,
    restarts: usize,
    /// A message was said and no turn has it yet.
    unserved: bool,
    /// The turn whose end the harness holds until a core has taken it.
    ending: Option<TurnId>,
    held: bool,
    accounted: bool,
    /// Seconds until the voice in the journal is written down.
    voice: Option<u32>,
    continued: usize,
    wrong: Vec<String>,
}

impl Run {
    fn new(
        dir: &Path,
        adapter: Adapter,
        message: Message,
        control: Control,
        fails: Option<usize>,
    ) -> Self {
        let path = dir.join("core.db");
        let _ = std::fs::remove_file(&path);
        let mut s = Sim::with(gated(), Store::open(&path).unwrap(), leaves());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "start");
        s.serve(&sid, "started");
        let t = s.t();
        s.core
            .set_goal(t, &c("c1"), "write".into(), human())
            .unwrap();
        s.drain();
        let mut run = Self {
            s,
            sid,
            path,
            adapter,
            message,
            control,
            fails,
            ops: 0,
            questions: 0,
            restarts: 0,
            unserved: false,
            ending: None,
            held: false,
            accounted: true,
            voice: None,
            continued: 0,
            wrong: Vec::new(),
        };
        let steps = if control == Control::Brake { LIMIT } else { 1 };
        for i in 1..=steps {
            let sid = run.sid.clone();
            let turn = match run.s.take_core_continuation(&sid) {
                Some(turn) => turn,
                None => run.granted().expect("the goal continues"),
            };
            if i == steps {
                update(&mut run.s, Some("v2"));
                if message == Message::Before {
                    run.say();
                }
                if control == Control::Wait {
                    run.wait();
                }
                run.end(&turn);
            } else {
                run.s.complete(&sid, &turn, "step");
            }
        }
        if control == Control::Brake {
            run.held = message != Message::Before;
        }
        run
    }

    /// The harness's request, granted: only while the scene is set.
    fn granted(&mut self) -> Option<TurnId> {
        let goal_revision = self.s.obs().goals[0].revision;
        let request = RequestId::new("r");
        let sid = self.sid.clone();
        self.s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request,
                goal_revision,
            },
        );
        match self
            .s
            .take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
        {
            Some(Request::Continuation {
                decision: ContinuationDecision::Continue { turn, .. },
                ..
            }) => Some(turn),
            _ => None,
        }
    }

    fn arm(&mut self) {
        let fails = self.fails == Some(self.ops);
        self.ops += 1;
        self.s.core.inject_commit_failures(u32::from(fails));
    }

    fn entry(&mut self, f: impl Fn(&mut Sim, Timestamp) -> Result<(), CoreError>) {
        self.arm();
        let t = self.s.t();
        if f(&mut self.s, t).is_err() {
            self.s.core.inject_commit_failures(0);
            self.s.drain();
            let t = self.s.t();
            f(&mut self.s, t).unwrap();
        }
        self.s.core.inject_commit_failures(0);
        self.s.drain();
    }

    /// False when it cost the harness its worker.
    fn harness(&mut self, event: AdapterEvent) -> bool {
        self.arm();
        let t = self.s.t();
        let told = self.s.core.on_adapter(t, &self.sid, event).is_ok();
        self.s.core.inject_commit_failures(0);
        self.s.drain();
        if !told {
            self.worker_lost();
        }
        told
    }

    fn worker_lost(&mut self) {
        self.s.sent.clear();
        self.s.started.clear();
        let sid = self.sid.clone();
        self.s.exit(&sid);
        if !self.s.started.is_empty() {
            let recovered = self.ending.iter().map(|turn| RecoveredTurn {
                turn: turn.clone(),
                attempts: Vec::new(),
                outcome: Some(done(turn)),
                stopped_early: None,
                given: None,
            });
            self.s.boot_with(&sid, recovered.collect());
        }
    }

    fn say(&mut self) {
        // A person's message ends a wait and lets a braked goal go on.
        if matches!(self.control, Control::Wait | Control::Brake) {
            self.held = false;
        }
        // What was given before it came goes before it.
        self.unserved = !self
            .s
            .sent
            .iter()
            .any(|(_, r)| matches!(r, Request::Prepare { .. }));
        self.arm();
        // Its receipt is tried again by the entry's journal.
        let failed = self.fails == Some(self.ops - 1);
        if failed {
            let t = self.s.t();
            assert!(self.s.core.pause_goal(t, &c("nobody"), &human()).is_err());
            self.s.core.inject_commit_failures(0);
        }
        self.s.say("c1", "and this?");
        self.s.core.inject_commit_failures(0);
    }

    fn wait(&mut self) {
        let token = self.s.core.controller_token(&c("c1")).unwrap();
        let t = self.s.t();
        let op = ControllerOp::GoalWait {
            reason: "a person answers".into(),
            on: WaitCondition::Message,
            deadline_ms: None,
            every_ms: None,
        };
        let reply = self.s.core.controller(t, &token, op).unwrap();
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
        self.s.drain();
        self.held = true;
    }

    /// The turn ends and its stop hook asks.
    fn end(&mut self, turn: &TurnId) {
        self.ending = Some(turn.clone());
        let told = self.harness(AdapterEvent::Outcome {
            turn: turn.clone(),
            result: done(turn),
            ran_tool: Some(true),
            stopped_early: None,
        });
        self.ending = None;
        if !told {
            return; // its hook went with the worker
        }
        let goal_revision = self.s.obs().goals[0].revision;
        self.harness(AdapterEvent::ContinuationRequest {
            request: RequestId::new("r"),
            goal_revision,
        });
    }

    fn goes_on(&mut self) {
        self.continued += 1;
        if self.held {
            self.wrong.push("continued under a control".into());
        }
        if self.unserved {
            self.wrong.push("continued before the message".into());
        }
        if !self.accounted {
            self.wrong.push("continued before the journal".into());
        }
    }

    fn question(&mut self) {
        self.questions += 1;
        if self.questions == 1 {
            match self.message {
                Message::During => self.say(),
                Message::Voice => (self.voice, self.unserved) = (Some(45), true),
                _ => {}
            }
            match self.control {
                Control::Stop => {
                    self.entry(|s, t| s.core.stop(t, &c("c1"), &human()));
                    self.held = true;
                }
                Control::Pause => {
                    self.entry(|s, t| s.core.pause_goal(t, &c("c1"), &human()));
                    self.held = true;
                }
                _ => {}
            }
            if self.s.take_prepare(&self.sid).is_some() {
                self.wrong.push("something was given while asked".into());
            }
        }
        match self.adapter {
            Adapter::Refuses => {
                self.harness(AdapterEvent::Close {
                    answer: stays("a task runs"),
                });
            }
            Adapter::Silent => {}
            Adapter::Dies if self.questions == 1 => self.worker_lost(),
            Adapter::Accepts | Adapter::Dies | Adapter::Wakes => {
                let rests = AdapterEvent::Close {
                    answer: CloseAnswer::Rests,
                };
                if self.harness(rests) && self.adapter == Adapter::Wakes && self.questions == 1 {
                    let answer = stays("it is in a turn");
                    self.harness(AdapterEvent::Close { answer });
                }
            }
        }
        if self.questions == 1 && self.message == Message::After && !self.s.core.crossed() {
            self.say();
        }
    }

    /// The next process, on the version it left for.
    fn restart(&mut self) {
        self.restarts += 1;
        let now = self.s.now + 10;
        self.s = Sim::reopen(&self.path, gated(), leaves(), now);
        let sid = self.sid.clone();
        self.s.boot(&sid);
        self.accounted = false;
        if self.message == Message::After && !self.unserved {
            self.message = Message::Never;
            self.say();
        }
    }

    /// Two minutes, or until the goal went on.
    fn settle(&mut self) {
        for _ in 0..120 {
            if self.s.core.crossed() {
                self.restart();
            }
            while let Some((_, request)) = (!self.s.sent.is_empty()).then(|| self.s.sent.remove(0))
            {
                match request {
                    Request::CloseAtRest => self.question(),
                    Request::Leave => {
                        let answer = CloseAnswer::Closed;
                        self.harness(AdapterEvent::Close { answer });
                    }
                    Request::Prepare { turn, inputs, .. } => {
                        if !self.harness(AdapterEvent::Prepared { turn: turn.clone() }) {
                            continue;
                        }
                        if inputs.iter().any(|i| i.author == "core") {
                            self.goes_on();
                            return;
                        }
                        self.unserved = false;
                        self.end(&turn);
                    }
                    Request::Continuation {
                        decision: ContinuationDecision::Continue { .. },
                        ..
                    } => {
                        self.goes_on();
                        return;
                    }
                    _ => {}
                }
            }
            if let Some(left) = self.voice {
                self.voice = left.checked_sub(1);
                if self.voice.is_none() {
                    self.say();
                    continue;
                }
            }
            // The entry accounts only for a journal where nothing waits.
            let owed = !self.accounted || self.s.core.ingress_owed(&c("c1"));
            if owed && self.voice.is_none() && !self.s.core.crossed() {
                self.entry(|s, t| s.core.ingress_accounted(t, &c("c1")));
                self.accounted = true;
                continue;
            }
            if let Some(moment) = self.s.core.resting() {
                self.entry(|s, t| s.core.leave(t, moment).map(|_| ()));
                continue;
            }
            self.s.now += 1_000;
            self.s.core.host_listened(std::time::Duration::from_secs(1));
            self.entry(|s, t| s.core.tick(t));
        }
    }

    fn check(mut self) -> Option<String> {
        self.settle();
        if self.held {
            if self.continued != 0 {
                self.wrong.push("went on before it was lifted".into());
            }
            self.held = false;
            let control = self.control;
            self.entry(|s, t| match control {
                Control::Stop => s.core.resume(t, &c("c1")),
                _ => s.core.resume_goal(t, &c("c1"), human()),
            });
            self.settle();
        }
        if self.continued != 1 {
            self.wrong.push(format!("went on {} times", self.continued));
        }
        // No other is stored for later: the one that runs is the only one.
        if self.s.take_core_continuation(&self.sid).is_some() {
            self.wrong.push("a second one was started".into());
        }
        let leaves = !matches!(self.adapter, Adapter::Refuses | Adapter::Silent);
        if self.restarts > 1 || (!leaves && self.restarts > 0) {
            self.wrong.push(format!("{} restarts", self.restarts));
        }
        // One that woke goes on here, before it is asked again.
        let leaves = leaves && self.adapter != Adapter::Wakes;
        if leaves && self.fails.is_none() && self.control == Control::Nothing && self.restarts != 1
        {
            self.wrong.push("it never left".into());
        }
        (!self.wrong.is_empty()).then(|| format!("{:?}", self.wrong))
    }
}

/// Every answer of the adapter, with a person's message at every moment (also
/// a voice that the journal has and the core does not yet), a
/// Stop or a pause during the question (a wait and the brake from before),
/// and each single write failing once.
#[test]
fn a_continuation_refused_for_the_question_goes_on_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let (mut runs, mut wrong) = (0, Vec::new());
    for adapter in [
        Adapter::Accepts,
        Adapter::Refuses,
        Adapter::Silent,
        Adapter::Dies,
        Adapter::Wakes,
    ] {
        for message in [
            Message::Never,
            Message::Before,
            Message::During,
            Message::After,
            Message::Voice,
        ] {
            for control in [
                Control::Nothing,
                Control::Stop,
                Control::Pause,
                Control::Wait,
                Control::Brake,
            ] {
                for fails in (0..18).map(Some).chain([None]) {
                    runs += 1;
                    let run = Run::new(dir.path(), adapter, message, control, fails);
                    if let Some(what) = run.check() {
                        wrong.push(format!(
                            "{adapter:?} message {message:?} {control:?} fails {fails:?}: {what}"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {runs}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
