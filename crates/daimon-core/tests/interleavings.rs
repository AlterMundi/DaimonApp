//! Every order, up to a depth, of what can happen to two messages between the
//! core, a worker that dies and the one after it (review of #1710). Whatever
//! happened, each message is in the end served once, or told once where it may
//! have run; none is forgotten, none runs twice, and the next one is served.

mod common;
#[path = "common/place.rs"]
mod place;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use common::{Sim, caps, config};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Descriptor, IdentityCheck, RecoveredTurn, Request, SteerAck,
};
use daimon_core::ids::{AttemptId, OriginalId, SessionId, TurnId};
use daimon_core::model::{
    Attempt, AttemptState, DeliveryKind, DeliveryState, InterruptCause, Phase, RefusalReason,
    ResolveAction, ResultPart, Surface, TurnFile, TurnResult,
};
use place::{Place, done as made, file_at, place_in};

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
    Wait,
}

const STEPS: [Step; 17] = [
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
    cannot_say: bool,
    waits: u8,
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
            cannot_say: false,
            waits: 0,
        }
    }

    /// What the worker reads next, if it is that: it reads in order.
    fn take(&mut self, what: fn(&Request) -> bool) -> Option<Request> {
        self.s.sent.retain(|(_, r)| {
            use Request::{Commit, Open, Prepare, Steer};
            matches!(
                r,
                Open { .. } | Prepare { .. } | Commit { .. } | Steer { .. }
            )
        });
        let next = self.s.sent.first().is_some_and(|(_, r)| what(r));
        next.then(|| self.s.sent.remove(0).1)
    }

    fn event(&mut self, event: AdapterEvent) {
        let sid = self.sid.clone();
        self.s.event(&sid, event);
    }

    /// Does the step, where it can happen now.
    fn step(&mut self, step: Step) -> bool {
        match step {
            Step::SayB if self.said.len() == 1 => {
                let b = self.s.say("c1", "B");
                self.said.push(b);
            }
            Step::Wait if self.waits < 3 => {
                self.waits += 1;
                self.s.advance(600);
            }
            Step::CoreRestart => {
                let Some(dir) = &self.dir else { return false };
                let (path, now) = (dir.path().join("core.sqlite"), self.s.now + 10);
                // The store has one owner: the old core goes first.
                self.s = Sim::new();
                self.s = Sim::reopen(&path, config(), caps(), now);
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
                if step == Step::ExitDone {
                    self.exit();
                } else {
                    self.outcome(run.turn, result);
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
        self.cannot_say |= !knows;
        self.up = true;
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
            let cut = |text: &str| text.contains("cannot confirm");
            let cuts = seen.iter().filter(|(text, c)| cut(text) && c.contains(id));
            let cuts = cuts.count();
            let fine = match v.outcome.as_str() {
                "settled" => v.answers == 1 && cuts == 0,
                "uncertain" => v.answers == 0 && cuts == 1 && (runs == 1 || self.cannot_say),
                "reconciliation" => {
                    cuts == 0
                        && seen
                            .iter()
                            .any(|(t, c)| t.contains("quota") && c.contains(id))
                }
                _ => false,
            };
            let last = *name != "C" || v.outcome == "settled";
            if !fine || !last || runs > 1 || (runs == 0 && v.outcome != "uncertain") {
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
        let (up, waits, cannot) = (self.up, self.waits, self.cannot_say);
        let ended = self.s.ended.len();
        let _ = write!(k, "{run:?}{steers:?}{open}{up}{waits}{cannot}{ended}");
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
fn followed(path: &[Step]) -> Vec<(String, Vec<Step>)> {
    let mut out = Vec::new();
    let mut w = None;
    for step in STEPS {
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
fn each<P: Sync, T: Send>(paths: &[Vec<P>], of: fn(&[P]) -> Vec<T>) -> Vec<T> {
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
    let depth = std::env::var("INTERLEAVINGS_DEPTH").map_or(7, |d| d.parse().unwrap());
    let mut seen = HashSet::new();
    let mut level: Vec<Vec<Step>> = vec![Vec::new()];
    let mut errors = Vec::new();
    for _ in 0..depth {
        level = each(&level, followed)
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
    /// The harness is busy with a person: the next turn is refused.
    Busy,
    /// The worker, or the core too, dies; the next one cannot say anything.
    Exit,
    Restart,
    /// The person sends the uncertain message again.
    Again,
    /// The newest attempt without an answer, or the oldest, gets a late one.
    Took,
    Declined,
    DeclinedOld,
    Wait,
}

const ACTS: [Act; 11] = [
    Act::Work,
    Act::Text,
    Act::File,
    Act::Busy,
    Act::Exit,
    Act::Restart,
    Act::Again,
    Act::Took,
    Act::Declined,
    Act::DeclinedOld,
    Act::Wait,
];

struct Files {
    p: Place,
    web: OriginalId,
    turn: Option<TurnId>,
    made: Vec<(TurnId, Option<TurnFile>)>,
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
            Act::Text | Act::File if self.turn.is_some() => {
                let turn = self.turn.take().unwrap();
                let n = self.made.len();
                let body = format!("file {n}");
                let file = (act == Act::File)
                    .then(|| file_at(&self.p.ws().join(format!("{n}.glb")), body.as_bytes()));
                let text = if act == Act::Text { "Done" } else { "" };
                let result = made(text, file.clone().into_iter().collect());
                self.p.s.outcome(&sid, &turn, result);
                self.made.push((turn, file));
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
            Act::Took | Act::Declined | Act::DeclinedOld => {
                let all = self.of_web();
                let (one, ack) = match act {
                    Act::Took => (all.last(), SteerAck::Incorporated),
                    Act::Declined => (all.last(), SteerAck::Declined),
                    _ => (all.first().filter(|_| all.len() > 1), SteerAck::Declined),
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

    /// Whether the answer of its turn can still go to the attempt's message.
    fn may_come(&self, a: &Attempt) -> bool {
        let Some((turn, file)) = self.made.iter().find(|(t, _)| *t == a.turn) else {
            return false;
        };
        let answered = ["settled", "resolved"].contains(&&*self.p.s.outcome_of(&a.original));
        let last = self.p.s.obs().turns.iter().all(|t| t.id.0 <= turn.0);
        !answered && (file.is_none() || last)
    }

    /// All is published: only an attempt can still need a file.
    fn check_kept(&self) -> Result<(), String> {
        for (n, (turn, file)) in self.made.iter().enumerate() {
            let Some(file) = file else { continue };
            let mut all = self.unanswered().into_iter();
            let needed = all.any(|a| a.turn == *turn && self.may_come(&a));
            let kept = self.p.kept(file).is_some();
            if kept != needed {
                return Err(format!("file {n}: needed {needed}, kept {kept}"));
            }
        }
        Ok(())
    }

    fn check(acts: &[Act]) -> Result<(), String> {
        let f = Self::played(acts, false);
        f.check_kept()?;
        let before = f.p.s.original(&f.web);
        let notices = f.p.notices();
        let told = notices.iter().filter(|n| n.contains("not kept any more"));
        let closed = before.outcome == "unanswered";
        let most = 1 + acts.iter().filter(|a| **a == Act::Again).count();
        let told = told.count();
        let open = f.of_web().iter().any(|a| f.may_come(a));
        if told > most || closed && (told == 0 || open) {
            return Err(format!("closed {closed}, open {open}, told {told} times"));
        }
        let files = f.p.files_to(Surface::Web).len();
        // A late word for each attempt: its answer arrives, or nothing changes.
        for a in f.of_web() {
            let Some((_, file)) = f.made.iter().find(|(t, _)| *t == a.turn) else {
                continue;
            };
            let may = f.may_come(&a);
            let mut f = Self::played(acts, false);
            f.p.acknowledge(&a.id, SteerAck::Incorporated);
            f.publish();
            f.check_kept()?;
            let after = f.p.s.original(&f.web);
            let files = f.p.files_to(Surface::Web).len() - files;
            let got = (&*after.outcome, after.answers, files);
            let due = if may {
                let text = usize::from(file.is_none());
                ("settled", before.answers + text, 1 - text)
            } else {
                (&*before.outcome, before.answers, 0)
            };
            if got != due {
                return Err(format!("late: {got:?} and not {due:?}"));
            }
        }
        // One before the last that brings no answer says nothing of the message.
        let last = before.attempts.last().map(|a| &a.id);
        for a in f.of_web().iter().filter(|a| Some(&a.id) != last) {
            let answer = f.made.iter().any(|(t, _)| *t == a.turn);
            for ack in [SteerAck::Declined, SteerAck::Incorporated] {
                if ack == SteerAck::Incorporated && (answer || f.turn.as_ref() == Some(&a.turn)) {
                    continue;
                }
                let mut f = Self::played(acts, false);
                f.p.acknowledge(&a.id, ack);
                let after = f.p.s.outcome_of(&f.web);
                if after != before.outcome {
                    return Err(format!("{after} after an older one: {ack:?}"));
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
            let file = self.made.iter().find(|(id, _)| *id == t.id);
            let file = file.map(|(_, f)| f.as_ref().map(|f| self.p.kept(f).is_some()));
            let _ = write!(k, "{}{file:?};", t.state);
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
                if restart && !matches!(path.last(), Some(Act::Text | Act::File)) {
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
