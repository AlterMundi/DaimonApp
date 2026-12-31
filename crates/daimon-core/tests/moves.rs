//! Whatever happens and in whatever order, no turn is let begin while its
//! session is not where the core says it is, nor one of a project away from
//! its parent; and what waited is served in the end.

mod common;

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use common::{Sim, c, caps, config};
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Descriptor, IdentityCheck, Request, SteerAck,
};
use daimon_core::ids::{ConversationId, SessionId, TurnId};
use daimon_core::model::{
    Audience, Author, DeliveryKind, InterruptCause, Phase, RefusalReason, ReturnAddress, Surface,
    TurnResult, WakeClass,
};
use daimon_core::project::{Guide, KnownProject, Look, Projects};
use daimon_core::{CoreConfig, Store};
use proptest::prelude::*;

const PLACES: [&str; 3] = ["/w/p", "/w/one", "/w/two"];

#[derive(Debug)]
struct Alpha;

impl Projects for Alpha {
    fn known(&self) -> Result<Vec<KnownProject>, String> {
        Ok(vec![KnownProject {
            id: "alpha".into(),
            aliases: Vec::new(),
        }])
    }

    fn look(&self, _: &str, since: &[String]) -> Look {
        Look {
            guide: Some(Guide {
                text: "its guide".into(),
                brief: "in short".into(),
                revision: "one".into(),
                gaps: Vec::new(),
                changed: since.iter().map(|r| (r.clone(), Vec::new())).collect(),
            }),
            unverified: None,
        }
    }
}

fn with() -> CoreConfig {
    CoreConfig {
        projects: Some(Arc::new(Alpha)),
        // Its workers are slow, not stuck.
        turn_deadline_ms: 100_000_000,
        interrupt_grace_ms: 100_000_000,
        automatic_limit: 10_000,
        consult_chain_limit: 10_000,
        ..config()
    }
}

/// What becomes of a move the harness was asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Move {
    Done,
    Refused,
    /// Nothing is said, as by an adapter of an earlier release, and it moved
    /// or not.
    Silent(bool),
    /// Nor does it open again where it was; `true`: its history is not there.
    Lost(bool),
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Says,
    Asks,
    Moves(usize),
    /// The worker of one of the two does the next that it was asked.
    Does(usize, Move),
    Ends(usize),
    /// It has a task in the background, or none any more.
    Works(usize, bool),
    /// Or one that only its adapter knows of, when it is asked.
    Terminal(usize, bool),
    /// Its adapter does not say whether it rests, or does again.
    Mute(usize, bool),
    Dies(usize),
    Configures(usize),
    Waits(u16),
    Restarts,
}

#[derive(Debug, Default)]
struct Worker {
    asked: VecDeque<Request>,
    /// Where its harness really is.
    at: String,
    opened: bool,
    /// It said that its session does not open.
    shut: bool,
    turn: Option<TurnId>,
    works: bool,
    terminal: bool,
    mute: bool,
}

struct World {
    s: Sim,
    dir: tempfile::TempDir,
    workers: BTreeMap<SessionId, Worker>,
    seq: usize,
}

impl World {
    /// A conversation and that of its project, each with a turn behind it.
    fn new(restarts: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = if restarts {
            Store::open(&dir.path().join("core.sqlite")).unwrap()
        } else {
            Store::memory().unwrap()
        };
        let mut s = Sim::with(with(), store, caps());
        s.conversation("p", "x");
        s.started.clear();
        let mut w = Self {
            s,
            dir,
            workers: BTreeMap::new(),
            seq: 0,
        };
        let main = w.session(0).unwrap();
        let up = Worker {
            at: PLACES[0].into(),
            opened: true,
            ..Worker::default()
        };
        w.workers.insert(main, up);
        w.step(Op::Says);
        w.step(Op::Asks);
        w.rest();
        w
    }

    fn id(n: usize) -> ConversationId {
        c(["p", "p#alpha"][n])
    }

    fn session(&self, n: usize) -> Option<SessionId> {
        let o = self.s.obs();
        if n == 0 {
            return o.conversations[0].session.clone();
        }
        o.projects.first().and_then(|p| p.session.clone())
    }

    /// What the core asked reaches its workers, in order.
    fn deliver(&mut self) {
        for (sid, _) in std::mem::take(&mut self.s.started) {
            assert!(
                self.workers.insert(sid, Worker::default()).is_none(),
                "two workers of one session"
            );
        }
        for (sid, request) in std::mem::take(&mut self.s.sent) {
            let Some(worker) = self.workers.get_mut(&sid) else {
                continue;
            };
            if matches!(request, Request::Commit { .. } | Request::Steer { .. }) {
                let n = usize::from(self.s.obs().conversations[0].session.as_ref() != Some(&sid));
                let said = self.s.core.workspace(&World::id(n));
                assert_eq!(
                    said.as_deref(),
                    Some(worker.at.as_str()),
                    "{sid} is not there"
                );
                let main = self.s.obs().conversations[0].workspace.clone();
                assert_eq!(said, Some(main), "{sid} is away from its parent");
                assert!(worker.opened && !worker.shut);
            }
            worker.asked.push_back(request);
        }
    }

    fn event(&mut self, sid: &SessionId, event: AdapterEvent) {
        self.s.event(sid, event);
        self.deliver();
    }

    fn does(&mut self, sid: &SessionId, how: Move) {
        if let Some(at) = self.s.ended.iter().position(|s| s == sid) {
            self.s.ended.remove(at);
            return self.dies(sid);
        }
        let Some(worker) = self.workers.get_mut(sid) else {
            return;
        };
        let Some(request) = worker.asked.pop_front() else {
            // It is up, and says so.
            if !worker.opened && !worker.shut {
                let descriptor = Descriptor {
                    contract: CONTRACT_VERSION,
                    harness: "x".into(),
                    version: "v1".into(),
                    profile: "sim".into(),
                    capabilities: caps(),
                };
                self.event(sid, AdapterEvent::Descriptor { descriptor });
            }
            return;
        };
        match request {
            Request::Open { workspace, .. } => {
                (worker.at, worker.opened) = (workspace, true);
                self.event(
                    sid,
                    AdapterEvent::Opened {
                        native_session: format!("native-{sid}"),
                        identity: IdentityCheck::Attestation {
                            identity: "b@e".into(),
                        },
                        recovered: Vec::new(),
                    },
                );
            }
            Request::Relocate { workspace } => {
                let failed = AdapterEvent::RelocateFailed {
                    reason: "it did not confirm".into(),
                    workspace: Some(workspace.clone()),
                };
                match how {
                    // No adapter moves what works.
                    _ if worker.works || worker.terminal => self.event(sid, failed),
                    Move::Done => {
                        worker.at.clone_from(&workspace);
                        self.event(sid, AdapterEvent::Relocated { workspace });
                    }
                    Move::Refused => self.event(sid, failed),
                    Move::Silent(moved) => {
                        if moved {
                            worker.at = workspace;
                        }
                    }
                    Move::Lost(gone) => {
                        worker.shut = true;
                        self.event(sid, failed);
                        self.event(
                            sid,
                            AdapterEvent::OpenFailed {
                                holder: None,
                                reason: "nor open again where it was".into(),
                                ended: gone,
                                account: false,
                                gone,
                                waits: false,
                            },
                        );
                    }
                }
            }
            Request::Prepare { turn, .. } if worker.shut => {
                let result = TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Unavailable,
                    reset: None,
                };
                self.outcome(sid, &turn, result);
            }
            Request::Prepare { turn, .. } => self.event(sid, AdapterEvent::Prepared { turn }),
            Request::Commit { turn } => worker.turn = Some(turn),
            Request::Steer { turn, input } => {
                let ack = if worker.turn == Some(turn) {
                    SteerAck::Incorporated
                } else {
                    SteerAck::Declined
                };
                let steered = AdapterEvent::Steered {
                    attempt: input.attempt,
                    ack,
                    unread: false,
                };
                self.event(sid, steered);
            }
            Request::Interrupt { turn } if worker.turn.as_ref() == Some(&turn) => {
                worker.turn = None;
                let cut = TurnResult::interrupted(InterruptCause::Requested);
                self.outcome(sid, &turn, cut);
            }
            Request::Rest => {
                let runs = worker.works || worker.terminal || worker.turn.is_some();
                let runs = runs.then(|| "a task".into());
                if !worker.mute {
                    self.event(sid, AdapterEvent::Rests { runs });
                }
            }
            _ => {}
        }
    }

    fn outcome(&mut self, sid: &SessionId, turn: &TurnId, result: TurnResult) {
        self.s.outcome(sid, turn, result);
        self.deliver();
    }

    fn dies(&mut self, sid: &SessionId) {
        self.s.ended.retain(|s| s != sid);
        if self.workers.remove(sid).is_some() {
            self.s.exit(sid);
            self.deliver();
        }
    }

    fn step(&mut self, op: Op) {
        match op {
            Op::Says => {
                self.s.say("p", "a person writes");
            }
            Op::Asks => {
                self.seq += 1;
                let incoming = request(self.seq);
                let t = self.s.t();
                let about = Some("alpha".into());
                self.s.core.receive_about(t, incoming, about).unwrap();
                self.s.drain();
            }
            Op::Moves(to) => {
                let main = self.session(0).unwrap();
                let moves = |r: &Request| matches!(r, Request::Relocate { .. });
                let asked = self.workers.get(&main);
                let asked = asked.is_some_and(|w| w.asked.iter().any(moves));
                let t = self.s.t();
                let done = (self.s.core.check_relocate(&c("p")))
                    .and_then(|()| self.s.core.relocate(t, &c("p"), PLACES[to].into()));
                assert!(!asked || done.is_err(), "two moves at once");
                self.s.drain();
            }
            Op::Does(n, how) => {
                if let Some(sid) = self.session(n) {
                    self.does(&sid, how);
                }
            }
            Op::Ends(n) => {
                let sid = self.session(n);
                let turn = sid.as_ref().and_then(|s| self.workers.get_mut(s));
                if let Some(turn) = turn.and_then(|w| w.turn.take()) {
                    self.s.complete(&sid.unwrap(), &turn, "done");
                }
            }
            Op::Works(n, works) => {
                let Some(sid) = self.session(n) else { return };
                if self.s.ended.contains(&sid) {
                    return; // It is going already.
                }
                let Some(worker) = self.workers.get_mut(&sid) else {
                    return;
                };
                if !worker.opened || worker.shut || worker.works == works {
                    return;
                }
                worker.works = works;
                let tasks = works.then(|| "a task".to_string()).into_iter().collect();
                self.s.event(
                    &sid,
                    AdapterEvent::Background {
                        reading: Vec::new(),
                        tasks,
                        ids: Vec::new(),
                        ended: Vec::new(),
                        told: Vec::new(),
                    },
                );
            }
            Op::Terminal(n, on) | Op::Mute(n, on) => {
                let Some(sid) = self.session(n) else { return };
                let going = self.s.ended.contains(&sid);
                let worker = self.workers.get_mut(&sid);
                if let Some(worker) = worker.filter(|w| w.opened && !w.shut && !going) {
                    match op {
                        Op::Mute(..) => worker.mute = on,
                        _ => worker.terminal = on,
                    }
                }
            }
            Op::Dies(n) => {
                if let Some(sid) = self.session(n) {
                    self.dies(&sid);
                }
            }
            Op::Configures(n) => {
                let t = self.s.t();
                self.s.core.restart_at_rest(t, &World::id(n)).ok();
                self.s.drain();
            }
            Op::Waits(ms) => self.s.advance(u64::from(ms)),
            Op::Restarts => {
                let path = self.dir.path().join("core.sqlite");
                self.workers.clear();
                self.s = Sim::reopen(&path, with(), caps(), self.s.now + 10);
            }
        }
        self.deliver();
        // What a harness runs is ended by nobody but itself, whether the core
        // knows of it or not.
        for sid in &self.s.ended {
            let works = self
                .workers
                .get(sid)
                .is_some_and(|w| w.works || w.terminal || w.turn.is_some());
            assert!(!works, "{sid} was ended while it ran something");
        }
        assert!(self.s.core.indexes_consistent());
    }

    /// From now on all goes well: everything that waits is served, where the
    /// conversation is.
    fn rest(&mut self) {
        for n in 0..2 {
            self.step(Op::Works(n, false));
            self.step(Op::Terminal(n, false));
            self.step(Op::Mute(n, false));
        }
        for _ in 0..400 {
            for n in 0..2 {
                for _ in 0..4 {
                    self.step(Op::Does(n, Move::Done));
                }
                self.step(Op::Ends(n));
            }
            for sid in self.s.ended.clone() {
                self.dies(&sid); // Also one that no session of now has.
            }
            let o = self.s.obs();
            let held = |v: &&daimon_core::observe::ConversationView| {
                v.loop_paused.is_some() || v.failures_held.is_some()
            };
            if o.conversations.iter().any(|v| held(&v)) {
                self.step(Op::Says);
            }
            let waits = o.originals.iter().any(|v| !v.phase.is_terminal());
            let idle = self.workers.values().all(|w| w.asked.is_empty());
            // A project's worker starts when there is work for it.
            let main = self.session(0).unwrap();
            let there = self.workers.contains_key(&main)
                && self.workers.values().all(|w| w.opened && !w.shut);
            if !waits && idle && there && self.s.ended.is_empty() {
                if o.conversations[0].relocating_to.is_none() {
                    return;
                }
                // Nothing was said of the last move: the next turn finds out.
                self.step(Op::Says);
            }
            self.step(Op::Waits(5_000));
        }
        let left: Vec<_> = self.s.obs().originals;
        let left: Vec<_> = (left.iter()).filter(|v| !v.phase.is_terminal()).collect();
        panic!(
            "not served: {left:#?}\n{:#?}\n{:#?}",
            self.workers,
            self.s.obs().projects
        );
    }
}

fn request(n: usize) -> daimon_core::engine::Incoming {
    daimon_core::engine::Incoming {
        conversation: c("p"),
        author: Author::Session {
            id: "100:7".into(),
            name: None,
            request: format!("r{n}"),
            parent: None,
            depth: 0,
            arbiter: true,
            words: None,
        },
        surface: Surface::Internal,
        kind: daimon_core::model::InputKind::Text,
        text: "judge it".into(),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: "100:7".into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some(format!("instruction:{n}")),
        envelope: None,
        wake: WakeClass::Evidence,
    }
}

fn whatever_happens(ops: &[Op]) {
    let mut w = World::new(ops.iter().any(|op| matches!(op, Op::Restarts)));
    for op in ops {
        w.step(*op);
    }
    w.rest();
}

fn answers() -> [Move; 6] {
    [
        Move::Done,
        Move::Refused,
        Move::Silent(false),
        Move::Silent(true),
        Move::Lost(false),
        Move::Lost(true),
    ]
}

/// The table: what becomes of a move of the conversation, and then of its
/// project's after it, crossed with everything else that may happen before
/// it is asked, while it has no answer and after it.
#[test]
fn every_answer_to_a_move_crossed_with_what_else_happens() {
    let mut others: Vec<Vec<Op>> = vec![
        vec![],
        vec![Op::Moves(2)],
        vec![Op::Waits(20_000)],
        vec![Op::Restarts],
    ];
    for n in 0..2 {
        let write = [Op::Says, Op::Asks][n];
        let does = Op::Does(n, Move::Done);
        others.extend([
            vec![write],                     // queued or preparing
            vec![write, does],               // prepared
            vec![write, does, does],         // it runs
            vec![Op::Works(n, true)],        // a task
            vec![Op::Works(n, true), write], // and work after it
            vec![Op::Works(n, true), write, does, does],
            vec![Op::Terminal(n, true)],
            vec![Op::Terminal(n, true), write, Op::Waits(20_000)],
            vec![Op::Terminal(n, true), Op::Configures(n), write],
            vec![Op::Mute(n, true), write, Op::Waits(20_000)],
            vec![Op::Mute(n, true), Op::Configures(n), write],
            vec![Op::Dies(n)],
            vec![Op::Dies(n), write, does],
            vec![Op::Configures(n), write],
        ]);
    }
    let nothing = vec![];
    // A project's session moves after its parent did.
    let own = answers().map(|own| (own, Move::Done));
    let theirs = answers().map(|theirs| (Move::Done, theirs));
    let moves: Vec<_> = own.into_iter().chain(theirs.into_iter().skip(1)).collect();
    for it in &others {
        let no = &nothing;
        for (before, during, after) in [(it, no, no), (no, it, no), (no, no, it)] {
            for &(own, theirs) in &moves {
                let mut ops = before.clone();
                ops.push(Op::Moves(1));
                ops.extend(during);
                ops.extend([Op::Does(0, own); 3]);
                ops.extend(after);
                ops.extend([Op::Does(1, theirs); 6]);
                let ran = std::panic::catch_unwind(|| whatever_happens(&ops));
                assert!(ran.is_ok(), "{ops:?}");
            }
        }
    }
}

/// Its parent's move is confirmed between what the core asks a project's
/// session and its answer, or while a task of it runs: the turn waits, that
/// task goes on, and then the session follows and serves.
#[test]
fn a_project_is_given_no_turn_away_from_its_parent() {
    let serves = |w: &World| {
        let sid = w.session(1).unwrap();
        let worker = w.workers.get(&sid);
        worker.is_some_and(|w| w.turn.is_some())
    };
    let queued = |w: &World| {
        let last = w.s.obs().originals.pop().unwrap();
        last.outcome == "queued"
    };
    let mut w = World::new(false);
    for op in [Op::Moves(1), Op::Asks, Op::Does(0, Move::Done)] {
        w.step(op);
    }
    for _ in 0..2 {
        w.step(Op::Does(1, Move::Done)); // Prepared, and what comes after it.
    }
    assert!(!serves(&w) && queued(&w));
    w.rest();

    let mut w = World::new(false);
    let does = Op::Does(1, Move::Done);
    for op in [Op::Asks, does, does, Op::Works(1, true), Op::Ends(1)] {
        w.step(op);
    }
    for op in [Op::Moves(1), Op::Does(0, Move::Done), Op::Asks, does, does] {
        w.step(op);
        w.step(Op::Waits(20_000));
    }
    assert!(!serves(&w) && queued(&w));
    assert!(w.s.ended.is_empty());
    w.rest();
}

/// Found by the random orders below: a move whose answer never came, asked
/// again after the turn of a person's message was withdrawn for it, and again
/// with no answer. The message is served all the same.
#[test]
fn what_a_person_wrote_between_two_moves_with_no_answer_is_served() {
    let (done, silent) = (Op::Does(0, Move::Done), Op::Does(0, Move::Silent(false)));
    let wrote = [Op::Moves(0), silent, Op::Says, done];
    // At once, and with time to pass before the second one.
    for between in [&[][..], &[Op::Waits(20_000)]] {
        let mut w = World::new(false);
        let then = [Op::Moves(0), done, silent];
        for op in wrote.iter().chain(between).chain(&then) {
            w.step(*op);
        }
        w.rest();
        answered_once(&w);
    }
}

/// What the person wrote first has its answer, and only one.
fn answered_once(w: &World) {
    let o = w.s.obs();
    let first = (o.originals.iter())
        .find(|o| matches!(o.author, Author::Human { .. }))
        .unwrap();
    assert_eq!((&first.phase, first.answers), (&Phase::Answered, 1));
    let answers = (o.deliveries.iter())
        .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&first.id));
    assert_eq!(answers.count(), 1);
}

/// The second move is refused in words, leaves nothing behind that waits, and
/// is taken once the harness started again.
#[test]
fn a_move_asked_of_a_harness_that_starts_again_is_refused_and_taken_after() {
    let mut w = World::new(false);
    for op in [
        Op::Moves(1),
        Op::Does(0, Move::Silent(false)),
        Op::Says,
        Op::Does(0, Move::Done),
    ] {
        w.step(op);
    }
    let refused = w.s.core.check_relocate(&c("p")).unwrap_err().to_string();
    assert!(refused.contains("start again first"), "{refused}");
    let t = w.s.t();
    assert!(w.s.core.relocate(t, &c("p"), PLACES[1].into()).is_err());
    assert_eq!(w.s.obs().conversations[0].relocating_to, None);
    w.rest();
    answered_once(&w);
    w.s.core.check_relocate(&c("p")).unwrap();
    w.step(Op::Moves(1));
    w.rest();
    assert_eq!(w.s.obs().conversations[0].workspace, PLACES[1]);
}

fn op() -> impl Strategy<Value = Op> {
    let how = prop_oneof![
        3 => Just(Move::Done),
        2 => prop::sample::select(answers().to_vec()),
    ];
    prop_oneof![
        2 => Just(Op::Says),
        3 => Just(Op::Asks),
        3 => (0..3usize).prop_map(Op::Moves),
        12 => (0..2usize, how).prop_map(|(n, how)| Op::Does(n, how)),
        3 => (0..2usize).prop_map(Op::Ends),
        2 => (0..2usize, any::<bool>()).prop_map(|(n, on)| Op::Works(n, on)),
        2 => (0..2usize, any::<bool>()).prop_map(|(n, on)| Op::Terminal(n, on)),
        1 => (0..2usize, any::<bool>()).prop_map(|(n, on)| Op::Mute(n, on)),
        1 => (0..2usize).prop_map(Op::Dies),
        1 => (0..2usize).prop_map(Op::Configures),
        2 => (0u16..20_000).prop_map(Op::Waits),
        1 => Just(Op::Restarts),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 100, .. ProptestConfig::default() })]

    #[test]
    fn no_turn_begins_where_its_conversation_is_not(ops in prop::collection::vec(op(), 1..60)) {
        whatever_happens(&ops);
    }
}
