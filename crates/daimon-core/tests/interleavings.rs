//! Every order, up to a depth, of what can happen to two messages between the
//! core, a worker that dies and the one after it (review of #1710). Whatever
//! happened, each message is in the end served once, or told once where it may
//! have run; none is forgotten, none runs twice, and the next one is served.
//! A person may stop it meanwhile: "Stopped" is said once, and only when
//! nothing runs any more; that a worker does not end is told.

mod common;
#[path = "common/place.rs"]
mod place;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Descriptor, IdentityCheck, RecoveredTurn, Request, SteerAck,
};
use daimon_core::ids::{AttemptId, OriginalId, SessionId, TurnId};
use daimon_core::model::{
    Attempt, AttemptState, DeliveryKind, DeliveryState, InterruptCause, Phase, RefusalReason,
    ResolveAction, ResultPart, Surface, TurnFile, TurnResult,
};
use place::{Place, done as made, file_at, place_in, private};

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
        files: Vec::new(),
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
                let t = self.s.t();
                let resumed = self.s.core.resume(t, &c("c1"));
                // Exactly when it was said to have stopped.
                let said = self.notices("Stopped. Nothing") == 1;
                if said != resumed.is_ok() {
                    let wrong = format!("resumed: {resumed:?}, told to have stopped: {said}");
                    self.wrong.get_or_insert(wrong);
                }
                if resumed.is_err() {
                    return false; // Nothing changed.
                }
                self.stopped = false;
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
                let Some(Request::Prepare { turn, inputs, .. }) =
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
                    self.event(AdapterEvent::Steered {
                        attempt,
                        ack,
                        unread: false,
                    });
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
                self.event(AdapterEvent::Steered {
                    attempt,
                    ack,
                    unread: false,
                });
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
            pool_hold: None,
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
fn each<P: Sync, T: Send>(paths: &[Vec<P>], of: impl Fn(&[P]) -> Vec<T> + Sync) -> Vec<T> {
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

/// What can happen to a web message that was steered into a turn somebody asked
/// for on Telegram, so that only a file of its own answers it (review of #1711).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    /// The next turn starts; somebody asks for it where none waits.
    Work,
    Text,
    File,
    /// The turn is done, with nothing for the web message: no word, a file the
    /// core refuses, or a text for somebody else.
    Empty,
    Refused,
    Private,
    /// The harness is busy with a person: the next turn is refused.
    Busy,
    /// The worker, or the core too, dies; the next one cannot say anything.
    Exit,
    Restart,
    /// The person sends the uncertain message again.
    Again,
    /// The newest attempt without an answer, or the oldest, gets a late one.
    Took,
    TookOld,
    Declined,
    Wait,
}

const ACTS: [Act; 14] = [
    Act::Work,
    Act::Text,
    Act::File,
    Act::Empty,
    Act::Refused,
    Act::Private,
    Act::Busy,
    Act::Exit,
    Act::Restart,
    Act::Again,
    Act::Took,
    Act::TookOld,
    Act::Declined,
    Act::Wait,
];

#[derive(Debug, Clone)]
enum Has {
    Text,
    File(TurnFile),
    Nothing,
}

struct Files {
    p: Place,
    web: OriginalId,
    turn: Option<TurnId>,
    /// The turns that were done, with what they have for the web message.
    made: Vec<(TurnId, Has)>,
    waits: u8,
}

impl Files {
    fn played(acts: &[Act], stored: bool) -> Self {
        let mut p = place_in(caps(), stored || acts.contains(&Act::Restart));
        p.s.say("a", "make it");
        let turn = Some(p.s.start(&p.sid.clone()).0);
        let web = p.web();
        let (made, waits) = (Vec::new(), 0);
        let mut f = Self {
            p,
            web,
            turn,
            made,
            waits,
        };
        for act in acts {
            assert!(f.act(*act), "{act:?} in {acts:?}");
        }
        f
    }

    /// The attempts that nobody answered, of every message.
    fn unanswered(&self) -> Vec<Attempt> {
        let all = self.p.s.obs().originals;
        let mut all: Vec<Attempt> = all.into_iter().flat_map(|o| o.attempts).collect();
        all.retain(|a| {
            matches!(
                a.state,
                AttemptState::ExposedUnconfirmed | AttemptState::Unknown
            )
        });
        all
    }

    /// Those of the web message.
    fn of_web(&self) -> Vec<Attempt> {
        let mut all = self.unanswered();
        all.retain(|a| a.original == self.web);
        all
    }

    fn act(&mut self, act: Act) -> bool {
        let sid = self.p.sid.clone();
        match act {
            Act::Work if self.turn.is_none() => {
                let asked = |s: &Sim| {
                    let mut all = s.sent.iter();
                    all.any(|(_, r)| matches!(r, Request::Prepare { .. }))
                };
                if !asked(&self.p.s) {
                    self.p.s.say("a", "more");
                }
                // The answer to a steer may be awaited first.
                if asked(&self.p.s) {
                    self.turn = Some(self.p.s.start(&sid).0);
                }
            }
            Act::Text | Act::File | Act::Empty | Act::Refused | Act::Private
                if self.turn.is_some() =>
            {
                let turn = self.turn.take().unwrap();
                let n = self.made.len();
                let body = format!("file {n}");
                let file = file_at(&self.p.ws().join(format!("{n}.glb")), body.as_bytes());
                let (result, has) = match act {
                    Act::Text => (made("Done", Vec::new()), Has::Text),
                    Act::File => (made("", vec![file.clone()]), Has::File(file)),
                    Act::Private => (private("Done"), Has::Nothing),
                    Act::Refused => {
                        std::fs::remove_file(&file.path).unwrap();
                        (made("", vec![file]), Has::Nothing)
                    }
                    _ => (made("", Vec::new()), Has::Nothing),
                };
                self.p.s.outcome(&sid, &turn, result);
                self.made.push((turn, has));
                self.waits = 0;
            }
            Act::Busy if self.turn.is_none() => {
                let Some((turn, _)) = self.p.s.take_prepare(&sid) else {
                    return false;
                };
                let reason = RefusalReason::Busy;
                let reset = None;
                let refused = TurnResult::RefusedBeforeWork { reason, reset };
                self.p.s.outcome(&sid, &turn, refused);
                self.waits = 0;
            }
            Act::Exit => self.exit(),
            Act::Restart => {
                self.turn = None;
                self.p.restart();
            }
            Act::Again
                if ["uncertain", "unanswered"].contains(&&*self.p.s.outcome_of(&self.web)) =>
            {
                let t = self.p.s.t();
                let again = ResolveAction::SendAgain;
                self.p.s.core.resolve(t, &self.web, again).unwrap();
                self.p.s.drain();
            }
            Act::Took | Act::TookOld | Act::Declined => {
                let all = self.of_web();
                let (one, ack) = match act {
                    Act::Took => (all.last(), SteerAck::Incorporated),
                    Act::Declined => (all.last(), SteerAck::Declined),
                    _ => (
                        all.first().filter(|_| all.len() > 1),
                        SteerAck::Incorporated,
                    ),
                };
                let Some(one) = one else { return false };
                self.p.acknowledge(&one.id, ack);
            }
            Act::Wait if self.waits < 2 => {
                self.waits += 1;
                self.p.s.advance(600);
            }
            _ => return false,
        }
        if !self.p.s.ended.is_empty() {
            self.exit();
        }
        self.publish();
        true
    }

    fn exit(&mut self) {
        let sid = self.p.sid.clone();
        self.turn = None;
        self.p.s.sent.clear();
        self.p.s.ended.clear();
        self.p.s.exit(&sid);
        self.p.s.boot(&sid);
    }

    fn publish(&mut self) {
        for d in self.p.s.obs().deliveries {
            if d.state == DeliveryState::Pending {
                self.p.publish(&d);
            }
        }
    }

    /// Whether a late word of this attempt still counts: its message was not
    /// sent again, answered, closed or resolved since.
    fn counts(&self, a: &Attempt) -> bool {
        let o = self.p.s.original(&a.original);
        let waits = matches!(o.phase, Phase::Submitting | Phase::Uncertain { .. });
        waits && o.attempts.last().is_some_and(|last| last.id == a.id)
    }

    /// What its turn had for the web message, if it was done.
    fn has(&self, a: &Attempt) -> Option<&Has> {
        let made = self.made.iter().find(|(t, _)| *t == a.turn);
        made.map(|(_, has)| has)
    }

    /// Whether no turn came after this one.
    fn newest(&self, turn: &TurnId) -> bool {
        self.p.s.obs().turns.iter().all(|t| t.id.0 <= turn.0)
    }

    /// All is published: only the attempt that counts can still need a file.
    fn check_kept(&self) -> Result<(), String> {
        for (n, (turn, has)) in self.made.iter().enumerate() {
            let Has::File(file) = has else { continue };
            let mut all = self.unanswered().into_iter();
            let needed = self.newest(turn) && all.any(|a| a.turn == *turn && self.counts(&a));
            let kept = self.p.kept(file).is_some();
            if kept != needed {
                return Err(format!("file {n}: needed {needed}, kept {kept}"));
            }
        }
        Ok(())
    }

    /// What the web message came to: its phase, its answers in text and in
    /// files, and how often it was told that it has none.
    fn web(&self) -> (String, usize, usize, usize) {
        let o = self.p.s.original(&self.web);
        let notices = self.p.s.obs().deliveries.into_iter().filter(|d| {
            d.kind == DeliveryKind::Notice
                && d.covers.contains(&self.web)
                && (d.text.contains("not kept any more") || d.text.contains("has no answer"))
        });
        let files = self.p.files_to(Surface::Web).len();
        (o.phase.name().into(), o.answers, files, notices.count())
    }

    fn check(acts: &[Act]) -> Result<(), String> {
        let f = Self::played(acts, false);
        f.check_kept()?;
        let before = f.web();
        let (phase, texts, files, told) = before.clone();
        let most = 1 + acts.iter().filter(|a| **a == Act::Again).count();
        if told > most || phase == "unanswered" && told == 0 || texts + files > 1 {
            return Err(format!("{before:?}"));
        }
        for a in f.of_web() {
            let counts = f.counts(&a);
            // While its turn runs, or where it was cut: the other walk.
            let has = f.has(&a);
            if counts && has.is_none() {
                continue;
            }
            for ack in [SteerAck::Incorporated, SteerAck::Declined] {
                let due = match (has, ack) {
                    _ if !counts => before.clone(),
                    (_, SteerAck::Declined) => ("in_flight".into(), texts, files, told),
                    (Some(Has::Text), _) => ("settled".into(), texts + 1, files, told),
                    (Some(Has::File(_)), _) => ("settled".into(), texts, files + 1, told),
                    _ => ("unanswered".into(), texts, files, told + 1),
                };
                let mut f = Self::played(acts, false);
                f.p.acknowledge(&a.id, ack);
                f.publish();
                f.check_kept()?;
                let mut got = f.web();
                if counts && ack == SteerAck::Declined && ["queued", "in_flight"].contains(&&*got.0)
                {
                    got.0 = "in_flight".into();
                }
                if got != due {
                    return Err(format!(
                        "late {ack:?}, counts {counts}: {got:?} and not {due:?}"
                    ));
                }
            }
        }
        Ok(())
    }

    fn key(&self) -> String {
        let o = self.p.s.obs();
        let mut k = String::new();
        for v in &o.originals {
            let due = match v.phase {
                Phase::RetainedUnsent { retry_at, .. } => retry_at.0 <= self.p.s.now,
                _ => false,
            };
            let _ = write!(k, "{}{}{due}", v.phase.name(), v.answers);
            for a in &v.attempts {
                let turn = o.turns.iter().position(|t| t.id == a.turn);
                let _ = write!(k, " {turn:?}{:?}{:?}", a.state, a.via);
            }
            k.push(';');
        }
        for t in &o.turns {
            let has = self.made.iter().find(|(id, _)| *id == t.id);
            let has = has.map(|(_, has)| match has {
                Has::Text => "text",
                Has::Nothing => "nothing",
                Has::File(f) if self.p.kept(f).is_some() => "file",
                Has::File(_) => "file gone",
            });
            let _ = write!(k, "{}{has:?};", t.state);
        }
        for (_, r) in &self.p.s.sent {
            let r = serde_json::to_value(r).unwrap();
            let _ = write!(k, "{}", r["op"]);
        }
        let _ = write!(k, "{}{}", self.turn.is_some(), self.waits);
        k
    }
}

#[test]
fn a_file_is_kept_while_an_attempt_can_still_bring_it() {
    let depth = std::env::var("FILES_DEPTH").map_or(6, |d| d.parse().unwrap());
    let mut seen = HashSet::new();
    let mut level: Vec<Vec<Act>> = vec![Vec::new()];
    let mut kinds = BTreeMap::new();
    for _ in 0..depth {
        let next = each(&level, |path| {
            let mut out = Vec::new();
            let mut played = None;
            for act in ACTS {
                let restart = act == Act::Restart;
                // Where it differs from the end of the worker: an outcome is new.
                if restart && !matches!(path.last(), Some(Act::Text | Act::File | Act::Empty)) {
                    continue;
                }
                // An act that cannot happen changes nothing.
                let mut f = match played.take() {
                    Some(f) if !restart => f,
                    _ => Files::played(path, restart),
                };
                if f.act(act) {
                    out.push((f.key(), [path, &[act][..]].concat()));
                } else {
                    played = Some(f);
                }
            }
            out
        });
        level = next
            .into_iter()
            .filter_map(|(key, path)| seen.insert(key).then_some(path))
            .collect();
        let wrong = each(&level, |path| {
            let error = Files::check(path).err();
            error.map(|e| (e, path.to_vec())).into_iter().collect()
        });
        for (error, path) in wrong {
            kinds.entry(error).or_insert(path);
        }
    }
    let shown: Vec<String> = kinds.iter().map(|(e, p)| format!("{e}: {p:?}")).collect();
    assert!(
        kinds.is_empty(),
        "{} states:\n{}",
        seen.len(),
        shown.join("\n")
    );
    println!("{} states", seen.len());
}
