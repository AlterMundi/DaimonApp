//! Whatever happens and in whatever order, everything a conversation does is
//! for its own project (#1784): its turns, what its harness is given, what it
//! asks, what it registers and what comes back to it.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, CompactionSupport, ContinuationDecision, ControllerOp, ProjectContext, Request,
    SteerAck,
};
use daimon_core::ids::{ConversationId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    Author, ConsultScope, ConsultationState, InterruptCause, Phase, ReportState, ReturnAddress,
    Surface, TurnResult, Visibility, WakeClass,
};
use daimon_core::project::{Guide, KnownProject, Look, Projects};
use daimon_core::{CoreConfig, Store};
use proptest::prelude::*;

const PROJECTS: [&str; 2] = ["alpha", "beta"];
/// A Topic, which its owner may give a project, and two that are asked.
const ASKED: [&str; 3] = ["p", "s1", "s2"];

/// Guides that only ever move on, each naming its project.
#[derive(Debug, Default)]
struct Moving(AtomicUsize);

impl Projects for Moving {
    fn known(&self) -> Result<Vec<KnownProject>, String> {
        let one = |id: &str| KnownProject {
            id: id.into(),
            aliases: Vec::new(),
        };
        Ok(PROJECTS.map(one).into())
    }

    fn look(&self, project: &str, since: &[String]) -> Look {
        let at = self.0.load(Ordering::Relaxed);
        let revision = format!("{project}-{at}");
        let changed = since.iter().map(|r| {
            let files = if r == &revision {
                Vec::new()
            } else {
                vec!["NORTE.md".to_string()]
            };
            (r.clone(), files)
        });
        Look {
            guide: Some(Guide {
                text: format!("guide of {project}"),
                brief: format!("brief of {project}"),
                gaps: Vec::new(),
                changed: changed.collect(),
                revision,
            }),
            unverified: None,
        }
    }
}

fn with(source: &Arc<Moving>) -> CoreConfig {
    CoreConfig {
        projects: Some(source.clone()),
        turn_deadline_ms: 100_000_000,
        consultation_deadline_ms: 600_000,
        automatic_limit: 1_000,
        consult_chain_limit: 1_000,
        project_rest_ms: 20_000,
        ..config()
    }
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Says(usize),
    /// Another entry asks about a project, or names none.
    Asks(usize, usize),
    /// A turn that runs asks another conversation, or its own side.
    Consults(usize, usize, usize),
    Registers(usize),
    Reports(usize),
    SetsGoal(usize),
    /// Its harness goes on with its goal by itself.
    GoesOn(usize),
    Ends(usize, bool),
    Compacts(usize),
    Exits(usize),
    Gone(usize),
    Renews(usize, usize),
    Configures(usize),
    GuideMoves,
    Restarts,
    Waits(u16),
}

fn op() -> impl Strategy<Value = Op> {
    let n = 0..8usize;
    let of = 0..3usize;
    prop_oneof![
        3 => of.clone().prop_map(Op::Says),
        3 => (1..3usize, of.clone()).prop_map(|(a, b)| Op::Asks(a, b)),
        5 => (n.clone(), 0..4usize, of.clone()).prop_map(|(a, b, d)| Op::Consults(a, b, d)),
        2 => n.clone().prop_map(Op::Registers),
        2 => n.clone().prop_map(Op::Reports),
        1 => n.clone().prop_map(Op::SetsGoal),
        1 => n.clone().prop_map(Op::GoesOn),
        6 => (n.clone(), prop::bool::weighted(0.85)).prop_map(|(a, b)| Op::Ends(a, b)),
        1 => n.clone().prop_map(Op::Compacts),
        1 => n.clone().prop_map(Op::Exits),
        1 => n.prop_map(Op::Gone),
        1 => (0..3usize, 0..2usize).prop_map(|(a, b)| Op::Renews(a, b)),
        1 => of.prop_map(Op::Configures),
        1 => Just(Op::GuideMoves),
        1 => Just(Op::Restarts),
        2 => (0u16..30_000).prop_map(Op::Waits),
    ]
}

/// A turn that runs, as its harness has it.
#[derive(Debug, Clone)]
struct Runs {
    session: SessionId,
    turn: TurnId,
    /// The marks of the questions it answers.
    answers: Vec<String>,
}

struct World {
    s: Sim,
    source: Arc<Moving>,
    dir: tempfile::TempDir,
    running: Vec<Runs>,
    /// The turns that ended by themselves since the core started.
    over: Vec<TurnId>,
    /// Each question asked: who asked it, and of which project.
    asked: BTreeMap<String, (ConversationId, Option<String>)>,
    /// The project of each session's turns: no history has two.
    of_session: BTreeMap<SessionId, Option<String>>,
    seq: usize,
    /// How many of the workers that were started are up.
    booted: usize,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let source = Arc::new(Moving::default());
        let mut able = caps();
        able.compaction = Some(CompactionSupport { at_once: true });
        let store = Store::open(&dir.path().join("core.sqlite")).unwrap();
        let mut s = Sim::with(with(&source), store, able);
        for id in ASKED {
            s.conversation(id, "x");
            let t = s.t();
            let others = ASKED.iter().filter(|o| **o != id).map(|o| c(o)).collect();
            s.core.set_reachable(t, &c(id), others).unwrap();
        }
        Self {
            s,
            source,
            dir,
            running: Vec::new(),
            over: Vec::new(),
            asked: BTreeMap::new(),
            of_session: BTreeMap::new(),
            seq: 0,
            booted: 0,
        }
    }

    /// Everything the core kept: a view of its record.
    fn conversation_of(&self, sid: &SessionId) -> ConversationId {
        let o = self.s.obs();
        let main = o.conversations.iter();
        let mut main = main.filter(|v| v.session.as_ref() == Some(sid));
        let child = o.projects.iter().find(|v| v.session.as_ref() == Some(sid));
        main.next()
            .map(|v| v.id.clone())
            .or_else(|| child.map(|v| v.conversation.clone()))
            .expect("a session of a conversation")
    }

    /// What a harness is given names its conversation's project and no other.
    fn given(&self, sid: &SessionId, project: Option<&ProjectContext>) {
        let own = self.s.core.project_of(&self.conversation_of(sid));
        assert_eq!(project.map(|p| &p.id), own.as_ref(), "{sid}");
        if let Some(p) = project {
            assert_eq!(p.brief, format!("brief of {}", p.id));
            let whole = format!("guide of {}", p.id);
            assert!(p.guide.as_ref().is_none_or(|g| g == &whole), "{p:?}");
            let other = PROJECTS.iter().find(|o| **o != p.id).unwrap();
            assert!(!p.status.contains(other), "{p:?}");
        }
    }

    /// The harnesses do what they were asked.
    fn settle(&mut self) {
        loop {
            let opens = |(sid, r): &(SessionId, Request)| {
                matches!(r, Request::Open { .. }).then(|| sid.clone())
            };
            let new = self.s.started[self.booted..].iter();
            let started: Vec<SessionId> = new.map(|(sid, _)| sid.clone()).collect();
            self.booted = self.s.started.len();
            for sid in started {
                self.s.boot(&sid);
            }
            if let Some(sid) = self.s.sent.iter().find_map(opens) {
                self.s.boot(&sid);
                continue;
            }
            for sid in std::mem::take(&mut self.s.ended) {
                self.running.retain(|r| r.session != sid);
                self.s.sent.retain(|(of, _)| of != &sid);
                self.s.exit(&sid);
            }
            let next =
                self.s.sent.iter().position(|(_, r)| {
                    matches!(r, Request::Prepare { .. } | Request::Steer { .. })
                });
            let Some(at) = next else {
                self.s.sent.clear();
                if self.s.started.len() == self.booted && self.s.ended.is_empty() {
                    break;
                }
                continue;
            };
            let (sid, request) = self.s.sent.remove(at);
            match request {
                Request::Prepare {
                    turn,
                    inputs,
                    project,
                    ..
                } => {
                    self.given(&sid, project.as_deref());
                    let own = self.s.core.project_of(&self.conversation_of(&sid));
                    let first = self.of_session.entry(sid.clone()).or_insert(own.clone());
                    assert_eq!(first, &own, "{sid} has the history of two projects");
                    self.s
                        .event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
                    for i in &inputs {
                        let (turn, attempt) = (turn.clone(), i.attempt.clone());
                        self.s.event(&sid, AdapterEvent::Accepted { turn, attempt });
                    }
                    let answers = inputs.iter().flat_map(|i| marks(&i.text)).collect();
                    self.running.push(Runs {
                        session: sid,
                        turn,
                        answers,
                    });
                }
                Request::Steer { turn, input } => {
                    // Its turn may have ended while this was on its way: the
                    // harness did not take it.
                    let runs = self.running.iter_mut().find(|r| r.turn == turn);
                    let ack = if let Some(runs) = runs {
                        runs.answers.extend(marks(&input.text));
                        SteerAck::Incorporated
                    } else {
                        assert!(self.over.contains(&turn), "{turn} never ran here");
                        SteerAck::Declined
                    };
                    let attempt = input.attempt;
                    let unread = false;
                    self.s.event(
                        &sid,
                        AdapterEvent::Steered {
                            attempt,
                            ack,
                            unread,
                        },
                    );
                }
                _ => {}
            }
        }
    }

    fn mark(&mut self) -> String {
        self.seq += 1;
        format!("<q{}>", self.seq)
    }

    fn call(&mut self, runs: &Runs, op: ControllerOp) {
        self.seq += 1;
        let call = RequestId::new(format!("k{}", self.seq));
        let turn = Some(runs.turn.clone());
        let event = AdapterEvent::ControllerCall { call, turn, op };
        self.s.event(&runs.session, event);
    }

    fn run(&self, n: usize) -> Option<Runs> {
        let len = self.running.len();
        (len > 0).then(|| self.running[n % len].clone())
    }

    fn end(&mut self, runs: &Runs, done: bool) {
        self.running.retain(|r| r.turn != runs.turn);
        self.over.push(runs.turn.clone());
        let conv = self.conversation_of(&runs.session);
        let own = self.s.core.project_of(&conv);
        let own = own.unwrap_or_else(|| "none".into());
        // Whoever reads this answer finds out where it was made.
        let text = format!("made for {own} in {conv}; {}", runs.answers.join(""));
        if done {
            let text = text.replace("<q", "<a");
            self.s.complete(&runs.session, &runs.turn, &text);
        } else {
            let cut = TurnResult::interrupted(InterruptCause::Requested);
            self.s.outcome(&runs.session, &runs.turn, cut);
        }
    }

    fn step(&mut self, op: Op) {
        let named = |n: usize| PROJECTS.get(n).map(ToString::to_string);
        match op {
            Op::Says(n) => {
                self.s.say(ASKED[n], "a person writes");
            }
            Op::Asks(n, project) => {
                self.seq += 1;
                let n = (ASKED[n], self.seq);
                let incoming = request(n.0, n.1);
                let t = self.s.t();
                let project = named(project);
                self.s.core.receive_about(t, incoming, project).unwrap();
                self.s.drain();
            }
            Op::Consults(n, to, project) => {
                let Some(runs) = self.run(n) else { return };
                let from = self.conversation_of(&runs.session);
                let to = ASKED.get(to).copied().unwrap_or_default();
                let project = named(project);
                let question = self.mark();
                self.asked.insert(question.clone(), (from, project.clone()));
                let op = ControllerOp::Consult {
                    to: c(to),
                    question,
                    scope: ConsultScope::Conversation,
                    visibility: Visibility::Shared,
                    project,
                };
                self.call(&runs, op);
            }
            Op::Registers(n) => {
                let Some(runs) = self.run(n) else { return };
                let op = ControllerOp::Worker {
                    label: "bench".into(),
                    on: daimon_core::contract::WaitCondition::File {
                        path: "/w/x".into(),
                    },
                    check_ms: None,
                    every_ms: None,
                };
                self.call(&runs, op);
            }
            Op::Reports(n) => {
                let Some(runs) = self.run(n) else { return };
                self.call(&runs, done(""));
            }
            Op::SetsGoal(n) => {
                let Some(runs) = self.run(n) else { return };
                let objective = "finish".into();
                self.call(&runs, ControllerOp::GoalSet { objective });
            }
            Op::GoesOn(n) => self.goes_on(n),
            Op::Ends(n, done) => {
                if let Some(runs) = self.run(n) {
                    self.end(&runs, done);
                }
            }
            Op::Compacts(n) => {
                let Some(runs) = self.run(n) else { return };
                let turn = Some(runs.turn.clone());
                self.s
                    .event(&runs.session, AdapterEvent::Compacted { turn });
                self.seq += 1;
                let request = RequestId::new(format!("b{}", self.seq));
                self.s
                    .event(&runs.session, AdapterEvent::RestoreRequest { request });
                let back = |r: &Request| matches!(r, Request::Restore { .. });
                let given = self.s.take_request(&runs.session, back);
                let Some(Request::Restore { project, .. }) = given else {
                    panic!("nothing given back");
                };
                self.given(&runs.session, project.as_deref());
            }
            Op::Exits(n) => {
                let Some(runs) = self.run(n) else { return };
                self.running.retain(|r| r.session != runs.session);
                self.s.sent.retain(|(sid, _)| sid != &runs.session);
                self.s.exit(&runs.session);
            }
            Op::Gone(n) => self.gone(n),
            Op::Renews(n, project) => {
                let sid = self.s.obs().conversations[n].session.clone();
                self.seq += 1;
                let call = RequestId::new(format!("k{}", self.seq));
                let op = ControllerOp::Project {
                    renew: named(project),
                };
                let (sid, turn) = (sid.unwrap(), None);
                let event = AdapterEvent::ControllerCall { call, turn, op };
                self.s.event(&sid, event);
                // The conversation's own session, too.
                let t = self.s.t();
                let _ =
                    self.s
                        .core
                        .renew_session(t, &c(ASKED[n]), human(), "a new one".into(), None);
                self.s.drain();
            }
            Op::Configures(project) => {
                let t = self.s.t();
                let project = named(project);
                let stands = self.s.core.project_stands(&c("p"));
                let has = stands.project.or(stands.wanted);
                let done = self.s.core.set_project(t, &c("p"), project.clone());
                assert_eq!(done.is_ok(), has.is_none() || has == project, "{done:?}");
                self.s.drain();
            }
            Op::GuideMoves => {
                self.source.0.fetch_add(1, Ordering::Relaxed);
            }
            Op::Restarts => {
                let mut able = caps();
                able.compaction = Some(CompactionSupport { at_once: true });
                let path = self.dir.path().join("core.sqlite");
                let now = self.s.now + 10;
                let next = Sim::reopen(&path, with(&self.source), able, now);
                self.s = next;
                self.running.clear();
                self.over.clear();
                self.booted = 0;
            }
            Op::Waits(ms) => self.s.advance(u64::from(ms)),
        }
    }

    /// A goal's conversation goes on by itself.
    fn goes_on(&mut self, n: usize) {
        let goals = self.s.obs().goals;
        if goals.is_empty() {
            return;
        }
        let goal = &goals[n % goals.len()];
        let all = self.s.obs().conversations;
        let conv = all.iter().find(|v| v.id == goal.conversation).unwrap();
        let sid = conv.session.clone().unwrap();
        self.seq += 1;
        let request = RequestId::new(format!("g{}", self.seq));
        let goal_revision = goal.revision;
        self.s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request,
                goal_revision,
            },
        );
        let answer = |r: &Request| matches!(r, Request::Continuation { .. });
        if let Some(Request::Continuation {
            decision: ContinuationDecision::Continue { turn, project, .. },
            ..
        }) = self.s.take_request(&sid, answer)
        {
            self.given(&sid, project.as_deref());
            self.running.push(Runs {
                session: sid,
                turn,
                answers: Vec::new(),
            });
        }
    }

    /// The harness of a project's conversation ends and has no history left.
    fn gone(&mut self, n: usize) {
        let all = self.s.obs().projects;
        if all.is_empty() {
            return;
        }
        let Some(sid) = all[n % all.len()].session.clone() else {
            return;
        };
        self.running.retain(|r| r.session != sid);
        self.s.sent.retain(|(of, _)| of != &sid);
        self.s.exit(&sid);
        if self.s.take_open(&sid) {
            let failed = AdapterEvent::OpenFailed {
                holder: None,
                reason: "no such session".into(),
                ended: true,
                gone: true,
                waits: false,
                account: false,
            };
            self.s.event(&sid, failed);
            self.s.exit(&sid);
        }
    }

    fn check(&self) {
        let o = self.s.obs();
        let project = |id: &ConversationId| self.s.core.project_of(id);
        for v in &o.projects {
            assert_eq!(v.conversation, c(&format!("{}#{}", v.parent, v.project)));
            assert_eq!(project(&v.conversation).as_ref(), Some(&v.project));
        }
        for t in &o.turns {
            let own = t.project.as_ref().map(|p| p.id.clone());
            let of = self.of_session.get(&t.session);
            assert!(of.is_none_or(|of| of == &own), "{t:?}");
            let at = t.project.as_ref().and_then(|p| p.revision.clone());
            assert!(at.is_none_or(|r| r.starts_with(own.as_deref().unwrap())));
        }
        for q in &o.consultations {
            // What was served stays as it was: whom it asked may have another
            // project since, which it never has while this is open.
            if let Some(about) = &q.project
                && matches!(q.state, ConsultationState::Open)
                && q.to != q.from
                && q.commission.as_ref().is_none_or(|m| m.label.is_none())
            {
                assert_eq!(project(&q.to).as_ref(), Some(&about.id), "{q:?}");
            }
            if let Some(m) = self.asked.get(&q.question) {
                assert_eq!(
                    (&q.from, q.project.as_ref().map(|p| &p.id)),
                    (&m.0, m.1.as_ref())
                );
            }
        }
        for r in &o.originals {
            for mark in marks(&r.text.replace("<a", "<q")) {
                let Some((from, about)) = self.asked.get(&mark) else {
                    continue;
                };
                if r.text.contains("<a") {
                    // An answer: read by who asked, and of whoever made it.
                    assert_eq!(&r.conversation, from, "{r:?}");
                    let made = r.text.split("made for ").nth(1).unwrap();
                    let made = made.split(' ').next().unwrap();
                    let own = r.project.as_ref().map_or("none", |p| p.id.as_str());
                    assert_eq!(own, made, "{r:?}");
                    assert!(about.as_deref().is_none_or(|a| a == made), "{r:?}");
                } else if matches!(r.author, Author::Conversation { .. }) {
                    let own = r.project.as_ref().map(|p| &p.id);
                    assert_eq!(own, about.as_ref(), "{r:?}");
                }
            }
        }
    }
}

fn done(commission: &str) -> ControllerOp {
    ControllerOp::Report {
        commission: commission.into(),
        state: ReportState::Done,
        text: String::new(),
    }
}

/// The questions a text names.
fn marks(text: &str) -> Vec<String> {
    let parts = text.split("<q").skip(1);
    let ids = parts.filter_map(|p| Some(format!("<q{}>", p.split_once('>')?.0)));
    ids.collect()
}

fn request(to: &str, n: usize) -> daimon_core::engine::Incoming {
    daimon_core::engine::Incoming {
        conversation: c(to),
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
        audience: daimon_core::model::Audience::Everyone,
        dedup: Some(format!("instruction:{n}")),
        envelope: None,
        wake: WakeClass::Evidence,
    }
}

fn whatever_happens(ops: Vec<Op>) {
    let mut w = World::new();
    w.settle();
    for op in ops {
        w.step(op);
        w.settle();
        w.check();
    }
    // Nothing is left behind: what was asked is served in the end, each
    // where it belongs.
    for _ in 0..400 {
        if let Some(runs) = w.run(0) {
            w.call(&runs, ControllerOp::GoalClear);
            w.call(&runs, done(""));
            // What an earlier turn left without its word.
            let conv = w.conversation_of(&runs.session);
            for q in w.s.obs().consultations {
                if q.to == conv {
                    w.call(&runs, done(&q.id.0));
                }
            }
        }
        for (conversation, check, _) in std::mem::take(&mut w.s.watches) {
            let t = w.s.t();
            let there = Ok(Some("it is there".to_string()));
            w.s.core.watched(t, &conversation, check, there).unwrap();
            w.s.drain();
        }
        // The brakes hold until the person writes.
        for v in w.s.obs().conversations {
            if v.loop_paused.is_some() || v.failures_held.is_some() {
                w.s.say(v.id.as_str(), "go on");
            }
        }
        match w.run(0) {
            Some(runs) => w.end(&runs, true),
            None => w.s.advance(5_000),
        }
        w.settle();
        w.check();
        let waits = |v: &daimon_core::observe::OriginalView| !v.phase.is_terminal();
        if w.running.is_empty() && !w.s.obs().originals.iter().any(waits) {
            break;
        }
    }
    let o = w.s.obs();
    // A turn that was lost or cut once it had read an answer leaves its
    // question waiting for the person, who was told.
    let read = |v: &daimon_core::observe::OriginalView| {
        let mut back = o
            .consultations
            .iter()
            .filter(|q| q.original.as_ref() == Some(&v.id));
        back.any(|q| match &q.state {
            ConsultationState::Returned { original } => o.originals.iter().any(|r| {
                &r.id == original && matches!(r.phase, Phase::Uncertain { .. } | Phase::Interrupted)
            }),
            _ => false,
        })
    };
    let left: Vec<_> = o
        .originals
        .iter()
        .filter(|v| !v.phase.is_terminal() && !read(v))
        .collect();
    let all: Vec<String> = (o.originals.iter())
        .map(|v| {
            format!(
                "{} {} {:?} {:?} {:?}",
                v.id, v.conversation, v.author, v.text, v.phase
            )
        })
        .chain(o.turns.iter().map(|t| {
            format!(
                "{} {} {:?} {:?} {:?}",
                t.id, t.conversation, t.originals, t.started_at, t.result
            )
        }))
        .chain(o.consultations.iter().map(|q| {
            format!(
                "{} {:?} {:?} {:?} {:?}",
                q.id, q.original, q.state, q.commission, q.answer
            )
        }))
        .collect();
    assert!(left.is_empty(), "{left:?}\nALL {all:#?} now {}", w.s.now);
    assert!(w.s.core.indexes_consistent());
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 120, .. ProptestConfig::default() })]

    #[test]
    fn everything_a_conversation_does_is_of_its_project(ops in prop::collection::vec(op(), 1..70)) {
        whatever_happens(ops);
    }
}

/// Found by the property above: after these, the person writes "go on" into a
/// turn that ends before its harness reads it. The message gets another turn.
#[test]
fn a_message_that_crosses_the_end_of_its_turn_is_given_again() {
    use Op::*;
    whatever_happens(vec![
        Says(2),
        Says(2),
        Says(0),
        Gone(0),
        Consults(2, 2, 0),
        Consults(2, 0, 0),
        Consults(1, 2, 2),
        Ends(0, false),
        Registers(0),
        Ends(4, false),
        Asks(2, 1),
        Says(0),
        Ends(6, true),
        Exits(2),
        Consults(1, 2, 1),
        Says(2),
        Ends(0, false),
        Restarts,
    ]);
}
