//! Every order, up to a depth, of what can happen to two messages between the
//! core, a worker that dies and the one after it (review of #1710). Whatever
//! happened, each message is in the end served once, or told once where it may
//! have run; none is forgotten, none runs twice, and the next one is served.
//! A person may stop it meanwhile: "Stopped" is said once, and only when
//! nothing runs any more; that a worker does not end is told.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Descriptor, IdentityCheck, RecoveredTurn, Request, SteerAck,
};
use daimon_core::ids::{AttemptId, OriginalId, SessionId, TurnId};
use daimon_core::model::{DeliveryKind, InterruptCause, RefusalReason, ResultPart, TurnResult};

/// What a run may contain. Message A was said before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// A person says B.
    SayB,
    /// The worker reads a turn and is ready.
    Prepare,
    /// It refuses the turn instead, or after that and before any work.
    Busy,
    /// It reads the commit: the prompt is in the harness.
    Commit,
    Accept,
    /// It reads a steer and gives it to the harness.
    ReadSteer,
    /// The harness took the oldest unanswered steer, or did not.
    Took,
    Declined,
    Done,
    Failed,
    Uncertain,
    /// The worker dies; what it did not read is lost.
    Exit,
    /// The same, with the turn done and written down but not told.
    ExitDone,
    /// The next worker opens and tells what was given, or cannot say.
    BootKnows,
    BootCannotSay,
    /// The core dies, and its worker with it.
    CoreRestart,
    /// Time passes, also while a worker that is told to end does not.
    Wait,
    /// A person stops the conversation, and resumes it.
    Stop,
    Resume,
    /// The worker reads that its turn must stop, and it does.
    Interrupted,
}

const STEPS: [Step; 20] = [
    Step::SayB,
    Step::Prepare,
    Step::Busy,
    Step::Commit,
    Step::Accept,
    Step::ReadSteer,
    Step::Took,
    Step::Declined,
    Step::Done,
    Step::Failed,
    Step::Uncertain,
    Step::Exit,
    Step::ExitDone,
    Step::BootKnows,
    Step::BootCannotSay,
    Step::CoreRestart,
    Step::Wait,
    Step::Stop,
    Step::Resume,
    Step::Interrupted,
];

struct Run {
    turn: TurnId,
    attempts: Vec<AttemptId>,
    committed: bool,
    accepted: bool,
}

/// The core, a worker and what really happened in the harness.
struct World {
    // Before its directory.
    s: Sim,
    dir: Option<tempfile::TempDir>,
    sid: SessionId,
    said: Vec<OriginalId>,
    up: bool,
    run: Option<Run>,
    steers: Vec<AttemptId>,
    /// The worker's journal: what it gave, by turn, and what came of it.
    given: BTreeMap<TurnId, Vec<AttemptId>>,
    acks: BTreeMap<AttemptId, SteerAck>,
    outcomes: BTreeMap<TurnId, TurnResult>,
    /// What ran, or runs, in the harness.
    ran: BTreeSet<AttemptId>,
    /// What a worker was asked about and could not say.
    unsaid: BTreeSet<AttemptId>,
    waits: u8,
    /// A person stopped it, at some time and now.
    asked: bool,
    stopped: bool,
    /// A turn that nobody follows may go on in the harness.
    loose: bool,
    /// How long a worker that was told to end has not.
    unended: u64,
    wrong: Option<String>,
}

fn done() -> TurnResult {
    TurnResult::Completed {
        parts: vec![ResultPart {
            text: "Yes".into(),
            audience: None,
        }],
    }
}

impl World {
    fn new(stored: bool) -> Self {
        let dir = stored.then(|| tempfile::tempdir().unwrap());
        let store = dir.as_ref().map_or_else(Store::memory, |d| {
            Store::open(&d.path().join("core.sqlite"))
        });
        let mut s = Sim::with(config(), store.unwrap(), caps());
        let sid = s.conversation("c1", "x");
        let a = s.say("c1", "A");
        Self {
            s,
            dir,
            sid,
            said: vec![a],
            up: true,
            run: None,
            steers: Vec::new(),
            given: BTreeMap::new(),
            acks: BTreeMap::new(),
            outcomes: BTreeMap::new(),
            ran: BTreeSet::new(),
            unsaid: BTreeSet::new(),
            waits: 0,
            asked: false,
            stopped: false,
            loose: false,
            unended: 0,
            wrong: None,
        }
    }

    /// What the worker reads next, if it is that: it reads in order.
    fn take(&mut self, what: fn(&Request) -> bool) -> Option<Request> {
        self.s.sent.retain(|(_, r)| {
            use Request::{Commit, Interrupt, Open, Prepare, Steer};
            matches!(
                r,
                Open { .. } | Prepare { .. } | Commit { .. } | Steer { .. } | Interrupt { .. }
            )
        });
        let next = self.s.sent.first().is_some_and(|(_, r)| what(r));
        next.then(|| self.s.sent.remove(0).1)
    }

    fn event(&mut self, event: AdapterEvent) {
        let sid = self.sid.clone();
        self.s.event(&sid, event);
    }

    fn notices(&self, start: &str) -> usize {
        let told = self.s.obs().deliveries;
        told.iter().filter(|d| d.text.starts_with(start)).count()
    }

    /// Does the step, where it can happen now.
    fn step(&mut self, step: Step) -> bool {
        let before = self.asked.then(|| self.notices("Stopped. Nothing"));
        if !self.does(step) {
            return false;
        }
        if !self.asked {
            return true;
        }
        let committed = self.run.as_ref().is_some_and(|r| r.committed);
        let ending = self.up && !self.s.ended.is_empty();
        let runs = committed || self.loose || ending || !self.steers.is_empty();
        if runs && self.notices("Stopped. Nothing") > before.unwrap_or(0) {
            self.wrong
                .get_or_insert("said to be stopped while it may run".into());
        }
        let unconfirmed = self.s.obs().conversations[0].stop_state.as_deref() == Some("stopping");
        // The core waits 1 s for that.
        if unconfirmed && self.unended > 1_000 && self.notices("Not stopped yet") != 1 {
            self.wrong
                .get_or_insert("nobody was told that it does not end".into());
        }
        true
    }

    fn does(&mut self, step: Step) -> bool {
        match step {
            Step::Stop if !self.asked => {
                (self.asked, self.stopped, self.unended) = (true, true, 0);
                let t = self.s.t();
                self.s.core.stop(t, &c("c1"), &human()).unwrap();
                self.s.drain();
            }
            Step::Resume if self.stopped => {
                self.stopped = false;
                let t = self.s.t();
                self.s.core.resume(t, &c("c1")).unwrap();
                self.s.drain();
            }
            Step::SayB if self.said.len() == 1 => {
                let b = self.s.say("c1", "B");
                self.said.push(b);
            }
            Step::Wait if self.waits < 3 => {
                self.waits += 1;
                // Asked to end before this.
                let ending = self.up && !self.s.ended.is_empty();
                self.unended += if ending { 600 } else { 0 };
                self.s.advance(600);
            }
            Step::CoreRestart => {
                let Some(dir) = &self.dir else { return false };
                let (path, now) = (dir.path().join("core.sqlite"), self.s.now + 10);
                // The store has one owner: the old core goes first.
                self.s = Sim::new();
                self.s = Sim::reopen(&path, config(), caps(), now);
                self.loose |= self.run.is_some() || !self.steers.is_empty();
                self.gone();
            }
            Step::BootKnows | Step::BootCannotSay if !self.up => {
                return self.boot(step == Step::BootKnows);
            }
            _ if self.up => return self.work(step),
            _ => return false,
        }
        true
    }

    fn gone(&mut self) {
        self.up = false;
        self.unended = 0;
        self.run = None;
        self.steers.clear();
    }

    fn work(&mut self, step: Step) -> bool {
        match step {
            Step::Prepare | Step::Busy if self.run.is_none() => {
                let Some(Request::Prepare { turn, inputs }) =
                    self.take(|r| matches!(r, Request::Prepare { .. }))
                else {
                    return false;
                };
                if step == Step::Busy {
                    let reason = RefusalReason::Busy;
                    let refused = TurnResult::RefusedBeforeWork {
                        reason,
                        reset: None,
                    };
                    self.outcome(turn, refused);
                    return true;
                }
                self.given.insert(turn.clone(), Vec::new());
                self.run = Some(Run {
                    turn: turn.clone(),
                    attempts: inputs.into_iter().map(|i| i.attempt).collect(),
                    committed: false,
                    accepted: false,
                });
                self.event(AdapterEvent::Prepared { turn });
            }
            // A person was first, or the journal could not be written.
            Step::Busy if self.run.as_ref().is_some_and(|r| !r.accepted) => {
                let Some(run) = self.run.take() else {
                    return false;
                };
                self.ran.retain(|a| !run.attempts.contains(a));
                let refused = TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Busy,
                    reset: None,
                };
                self.outcomes.insert(run.turn.clone(), refused.clone());
                self.outcome(run.turn, refused);
            }
            Step::Commit => {
                if self.take(|r| matches!(r, Request::Commit { .. })).is_none() {
                    return false;
                }
                // One for a turn it refused meanwhile is nothing to it.
                if let Some(run) = self.run.as_mut() {
                    run.committed = true;
                    self.ran.extend(run.attempts.iter().cloned());
                    self.given.insert(run.turn.clone(), run.attempts.clone());
                }
            }
            Step::Accept => {
                let Some(run) = self.run.as_mut().filter(|r| r.committed && !r.accepted) else {
                    return false;
                };
                run.accepted = true;
                let (turn, attempts) = (run.turn.clone(), run.attempts.clone());
                for attempt in attempts {
                    self.acks.insert(attempt.clone(), SteerAck::Incorporated);
                    let turn = turn.clone();
                    self.event(AdapterEvent::Accepted { turn, attempt });
                }
            }
            Step::ReadSteer => {
                let Some(Request::Steer { turn, input }) =
                    self.take(|r| matches!(r, Request::Steer { .. }))
                else {
                    return false;
                };
                let attempt = input.attempt;
                if self.run.as_ref().is_some_and(|r| r.turn == turn) {
                    self.ran.insert(attempt.clone());
                    self.given.entry(turn).or_default().push(attempt.clone());
                    self.steers.push(attempt);
                } else {
                    let ack = SteerAck::Declined;
                    self.event(AdapterEvent::Steered { attempt, ack });
                }
            }
            Step::Took | Step::Declined if !self.steers.is_empty() => {
                let attempt = self.steers.remove(0);
                let ack = if step == Step::Took {
                    SteerAck::Incorporated
                } else {
                    self.ran.remove(&attempt);
                    SteerAck::Declined
                };
                self.acks.insert(attempt.clone(), ack);
                self.event(AdapterEvent::Steered { attempt, ack });
            }
            Step::Done | Step::Failed | Step::Uncertain | Step::ExitDone
                if self.run.as_ref().is_some_and(|r| r.committed) =>
            {
                let Some(run) = self.run.take() else {
                    return false;
                };
                let result = match step {
                    Step::Failed => TurnResult::interrupted(InterruptCause::QuotaAfterWork {
                        observed_spend: 1,
                    }),
                    Step::Uncertain => TurnResult::Uncertain,
                    _ => done(),
                };
                self.outcomes.insert(run.turn.clone(), result.clone());
                self.loose |= step == Step::Uncertain;
                if step == Step::ExitDone {
                    self.exit();
                } else {
                    self.outcome(run.turn, result);
                }
            }
            Step::Interrupted => {
                let Some(Request::Interrupt { turn }) =
                    self.take(|r| matches!(r, Request::Interrupt { .. }))
                else {
                    return false;
                };
                let Some(run) = self.run.take_if(|r| r.turn == turn) else {
                    return true; // Over, or another's.
                };
                if run.committed {
                    let result = TurnResult::interrupted(InterruptCause::Requested);
                    self.outcomes.insert(turn.clone(), result.clone());
                    self.outcome(turn, result);
                }
            }
            Step::Exit => self.exit(),
            _ => return false,
        }
        true
    }

    fn outcome(&mut self, turn: TurnId, result: TurnResult) {
        self.waits = 0;
        self.event(AdapterEvent::Outcome {
            turn,
            result,
            ran_tool: None,
            stopped_early: None,
        });
    }

    fn exit(&mut self) {
        // One that is told to end goes with all it runs; one that dies by
        // itself may leave a turn behind.
        let left = self.loose || self.run.is_some() || !self.steers.is_empty();
        self.loose = left && self.s.ended.is_empty();
        self.gone();
        self.s.sent.clear();
        self.s.ended.clear();
        let sid = self.sid.clone();
        self.s.exit(&sid);
    }

    fn boot(&mut self, knows: bool) -> bool {
        self.event(AdapterEvent::Descriptor {
            descriptor: Descriptor {
                contract: CONTRACT_VERSION,
                harness: "x".into(),
                version: "v1".into(),
                profile: "sim".into(),
                capabilities: caps(),
            },
        });
        let Some(Request::Open { recovering, .. }) =
            self.take(|r| matches!(r, Request::Open { .. }))
        else {
            return false;
        };
        if !knows {
            let of = |id: &TurnId| recovering.contains(id);
            let asked = self.s.obs().originals.into_iter().flat_map(|o| o.attempts);
            self.unsaid
                .extend(asked.filter(|a| of(&a.turn)).map(|a| a.id));
        }
        self.up = true;
        self.loose = false;
        let of = |turn: TurnId| {
            let given = self.given.get(&turn).cloned().filter(|_| knows);
            let acks = given.iter().flatten();
            RecoveredTurn {
                attempts: acks
                    .filter_map(|a| Some((a.clone(), *self.acks.get(a)?)))
                    .collect(),
                outcome: self.outcomes.get(&turn).cloned().filter(|_| knows),
                stopped_early: None,
                // A turn that the journal does not have was never read.
                given: knows.then(|| given.unwrap_or_default()),
                turn,
            }
        };
        let recovered = recovering.into_iter().map(of).collect();
        self.event(AdapterEvent::Opened {
            native_session: "native".into(),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered,
        });
        true
    }

    /// A worker that works, for as long as anything moves.
    fn settle(&mut self) {
        for _ in 0..8 {
            if !self.s.ended.is_empty() && self.up {
                self.exit();
            }
            if !self.up {
                self.step(Step::BootKnows);
            }
            for step in [
                Step::Prepare,
                Step::Commit,
                Step::Accept,
                Step::ReadSteer,
                Step::Took,
                Step::ReadSteer,
                Step::Took,
                Step::Interrupted,
                Step::Done,
            ] {
                // A steer read before this and not answered never is.
                let late = self.run.is_none() && step == Step::Took;
                if self.up && !late {
                    self.step(step);
                }
            }
            self.s.advance(1_100);
        }
    }

    fn check(&mut self) -> Result<(), String> {
        self.settle();
        if self.stopped {
            if self.notices("Stopped. Nothing") != 1 {
                return Err("the stop was never confirmed".into());
            }
            self.step(Step::Resume);
            self.settle();
        }
        if let Some(wrong) = self.wrong.take() {
            return Err(wrong);
        }
        let c = self.s.say("c1", "C");
        self.said.push(c);
        self.settle();
        let o = self.s.obs();
        let mut seen = BTreeSet::new();
        for d in o
            .deliveries
            .iter()
            .filter(|d| d.kind == DeliveryKind::Notice)
        {
            // One for each refusal is right.
            if !d.text.starts_with("Not started") && !seen.insert((&d.text, &d.covers)) {
                return Err(format!("told twice: {}", d.text));
            }
        }
        for (name, id) in ["A", "B", "C"].iter().zip(&self.said) {
            let Some(v) = o.originals.iter().find(|v| &v.id == id) else {
                return Err(format!("{name} is gone"));
            };
            let runs = v.attempts.iter().filter(|a| self.ran.contains(&a.id));
            let runs = runs.count();
            let unsaid = v.attempts.iter().any(|a| self.unsaid.contains(&a.id));
            let cut = |text: &str| text.contains("cannot confirm");
            let cuts = seen.iter().filter(|(text, c)| cut(text) && c.contains(id));
            let cuts = cuts.count();
            let fine = match v.outcome.as_str() {
                "settled" => v.answers == 1 && cuts == 0,
                "uncertain" => v.answers == 0 && cuts == 1 && (runs == 1 || unsaid),
                // A person asked for it, and knows.
                "interrupted" => v.answers == 0 && cuts == 0 && self.asked,
                "reconciliation" => {
                    cuts == 0
                        && seen
                            .iter()
                            .any(|(t, c)| t.contains("quota") && c.contains(id))
                }
                _ => false,
            };
            let last = *name != "C" || v.outcome == "settled";
            let unrun = runs == 0 && !unsaid && v.outcome != "interrupted";
            if !fine || !last || runs > 1 || unrun {
                return Err(format!(
                    "{name} is {}, ran {runs} times, {} answers, told as cut {cuts} times",
                    v.outcome, v.answers
                ));
            }
        }
        Ok(())
    }

    /// Two runs that cannot be told apart any more.
    fn key(&self) -> String {
        let o = self.s.obs();
        let mut names: BTreeMap<String, usize> = BTreeMap::new();
        let mut name = |id: &str| {
            let n = names.len();
            *names.entry(id.to_string()).or_insert(n)
        };
        let mut k = String::new();
        for v in &o.originals {
            let _ = write!(k, "{} {}", v.phase.name(), v.answers);
            for a in &v.attempts {
                let known = (self.ran.contains(&a.id), self.acks.get(&a.id));
                let (id, turn) = (name(&a.id.0), name(&a.turn.0));
                let _ = write!(k, " {id}/{turn}:{:?}{:?}{known:?}", a.state, a.via);
            }
            k.push(';');
        }
        for t in &o.turns {
            let given = self.given.get(&t.id).map(Vec::len);
            let told = self.outcomes.get(&t.id);
            let _ = write!(k, "{}={}{:?}", name(&t.id.0), t.state, t.result);
            let _ = write!(k, "{given:?}{told:?};");
        }
        for d in &o.deliveries {
            let covers: Vec<usize> = d.covers.iter().map(|c| name(&c.0)).collect();
            let kind = d.text.get(..12);
            let _ = write!(k, "{:?}{covers:?}{kind:?};", d.kind);
        }
        for (_, r) in &self.s.sent {
            let r = serde_json::to_value(r).unwrap();
            let _ = write!(k, "{}", r["op"]);
        }
        let run = self.run.as_ref().map(|r| (r.committed, r.accepted));
        let steers: Vec<usize> = self.steers.iter().map(|a| name(&a.0)).collect();
        let open = o.conversations[0].session_state == "open";
        let (up, waits, ended) = (self.up, self.waits, self.s.ended.len());
        let unsaid: Vec<usize> = self.unsaid.iter().map(|a| name(&a.0)).collect();
        let stop = (
            self.asked,
            self.stopped,
            &o.conversations[0].stop_state,
            self.loose,
        );
        let _ = write!(k, "{run:?}{steers:?}{open}{up}{waits}{unsaid:?}{ended}");
        let _ = write!(k, "{stop:?}{}{:?}", self.unended, self.wrong);
        k
    }
}

fn played(path: &[Step], stored: bool) -> World {
    let mut w = World::new(stored || path.contains(&Step::CoreRestart));
    for step in path {
        assert!(w.step(*step), "{step:?} in {path:?}");
    }
    w
}

/// What can follow this run, with the state each step leads to.
fn followed(path: &[Step], steps: &[Step]) -> Vec<(String, Vec<Step>)> {
    let mut out = Vec::new();
    let mut w = None;
    for &step in steps {
        let restart = step == Step::CoreRestart;
        if restart && path.contains(&step) {
            continue;
        }
        // A step that cannot happen changes nothing.
        let mut here = match w.take() {
            Some(w) if !restart => w,
            _ => played(path, restart),
        };
        if here.step(step) {
            out.push((here.key(), [path, &[step][..]].concat()));
        } else {
            w = Some(here);
        }
    }
    out
}

/// `of` every path, on some threads, in order.
fn each<T: Send>(paths: &[Vec<Step>], of: impl Fn(&[Step]) -> Vec<T> + Sync) -> Vec<T> {
    let of = &of;
    let share = paths.len().div_ceil(8).max(1);
    std::thread::scope(|scope| {
        let threads: Vec<_> = paths
            .chunks(share)
            .map(|p| scope.spawn(move || p.iter().flat_map(|p| of(p)).collect::<Vec<T>>()))
            .collect();
        let results = threads.into_iter().flat_map(|t| t.join().unwrap());
        results.collect()
    })
}

fn wrong(path: &[Step]) -> Vec<(String, Vec<Step>)> {
    let error = played(path, false).check().err();
    error.into_iter().map(|e| (e, path.to_vec())).collect()
}

#[test]
fn every_order_ends_with_each_message_served_or_told_once() {
    walk(&[], &STEPS[..17], 7);
}

/// From a turn that runs, with a person who stops the conversation.
#[test]
fn every_order_with_a_stop_says_stopped_once_and_when_it_is() {
    walk(&[Step::Prepare, Step::Commit], &STEPS, 5);
}

fn walk(from: &[Step], steps: &[Step], depth: usize) {
    let depth = std::env::var("INTERLEAVINGS_DEPTH").map_or(depth, |d| d.parse().unwrap());
    let mut seen = HashSet::new();
    let mut level: Vec<Vec<Step>> = vec![from.to_vec()];
    let mut errors = Vec::new();
    for _ in 0..depth {
        level = each(&level, |path| followed(path, steps))
            .into_iter()
            .filter_map(|(key, path)| seen.insert(key).then_some(path))
            .collect();
        errors.extend(each(&level, wrong));
    }
    let total = errors.len();
    let mut kinds = BTreeMap::new();
    for (error, path) in errors {
        kinds.entry(error).or_insert(path);
    }
    let shown: Vec<String> = kinds.iter().map(|(e, p)| format!("{e}: {p:?}")).collect();
    assert!(
        kinds.is_empty(),
        "{total} of {} states:\n{}",
        seen.len(),
        shown.join("\n")
    );
    assert!(seen.len() > 1_000, "only {} states", seen.len());
    println!("{} states", seen.len());
}
