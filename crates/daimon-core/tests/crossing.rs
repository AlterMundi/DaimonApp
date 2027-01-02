//! The crossing to another release between two turns: the same question as a
//! worker's restart, then the word of the adapter; with it nothing more is
//! taken from the queue, and without it nothing is held.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[path = "common/place.rs"]
mod place;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, ContinuationDecision, ContinuationRefusal, ControllerOp, Request,
};
use daimon_core::engine::NewConversation;
use daimon_core::ids::{Order, RequestId, SessionId};
use daimon_core::model::{ConsultScope, Embodiment, Visibility};
use daimon_core::{CoreConfig, Stands, Store, Successor};

#[derive(Debug, Default)]
struct Link {
    other: AtomicBool,
    reads: AtomicBool,
    before_heard: AtomicBool,
}

impl Successor for Link {
    fn wanted(&self) -> bool {
        self.other.load(Ordering::Relaxed)
    }
    fn waits(&self, _: Option<Order>) -> Option<String> {
        (self.reads.load(Ordering::Relaxed)).then(|| "a file is being read".into())
    }
    fn closes(&self) -> bool {
        !self.reads.load(Ordering::Relaxed)
    }
    fn serves_projects(&self) -> Option<bool> {
        Some(true)
    }
    fn knows_heard(&self) -> Option<bool> {
        Some(!self.before_heard.load(Ordering::Relaxed))
    }
}

fn sim() -> (Sim, SessionId, Arc<Link>) {
    let link = Arc::new(Link::default());
    let config = CoreConfig {
        successor: Some(link.clone()),
        outside_consult: true,
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    (s, sid, link)
}

fn moves(s: &mut Sim, link: &Link) {
    link.other.store(true, Ordering::Relaxed);
    s.advance(10);
}

fn asked(s: &mut Sim) -> usize {
    let before = s.sent.len();
    s.sent.retain(|(_, r)| !matches!(r, Request::Rest));
    before - s.sent.len()
}

fn rests(s: &mut Sim, sid: &SessionId, runs: Option<&str>) {
    let runs = runs.map(String::from);
    s.event(sid, AdapterEvent::Rests { runs });
}

#[test]
fn idle_it_asks_once_and_leaves_with_the_answer() {
    let (mut s, sid, link) = sim();
    s.advance(10);
    assert_eq!(asked(&mut s), 0, "nothing else is wanted");
    assert!(!s.core.leaves());
    moves(&mut s, &link);
    s.advance(10);
    assert_eq!(asked(&mut s), 1);
    assert!(!s.core.leaves(), "it left with no answer");
    rests(&mut s, &sid, None);
    assert!(s.core.leaves());
    assert_eq!(s.core.crossing_waits(), None);
}

#[test]
fn what_comes_while_it_asks_stays_in_the_queue_and_is_served_when_something_runs() {
    let (mut s, sid, link) = sim();
    moves(&mut s, &link);
    assert_eq!(asked(&mut s), 1);
    s.say("c1", "now");
    assert!(
        s.take_prepare(&sid).is_none(),
        "given to the one that leaves"
    );
    rests(&mut s, &sid, Some("a subagent"));
    assert!(!s.core.leaves());
    assert!(s.core.crossing_waits().unwrap().contains("turn"));
    s.serve(&sid, "answered here");
    // Its turn ended what was said before it: it is asked again at once.
    assert_eq!(asked(&mut s), 1);
    rests(&mut s, &sid, None);
    assert!(s.core.leaves());
}

#[test]
fn a_live_turn_is_never_asked_and_its_end_asks() {
    let (mut s, sid, link) = sim();
    s.say("c1", "long");
    let (turn, _) = s.start(&sid);
    moves(&mut s, &link);
    s.advance(10);
    assert_eq!(asked(&mut s), 0);
    assert!(s.core.crossing_waits().unwrap().contains("turn"));
    s.complete(&sid, &turn, "done");
    assert_eq!(asked(&mut s), 1);
    // What comes next stays for the release that comes.
    s.say("c1", "next");
    rests(&mut s, &sid, None);
    assert!(s.take_prepare(&sid).is_none());
}

/// A subagent that never ends: every turn is served, and it is named between.
#[test]
fn work_that_never_ends_is_named_and_asked_for_now_and_then() {
    let (mut s, sid, link) = sim();
    moves(&mut s, &link);
    assert_eq!(asked(&mut s), 1);
    rests(&mut s, &sid, Some("a subagent"));
    s.advance(1_000);
    assert_eq!(asked(&mut s), 0);
    assert_eq!(s.core.crossing_waits().as_deref(), Some("a subagent"));
    s.advance(4_000);
    assert_eq!(asked(&mut s), 1);
}

#[test]
fn an_adapter_that_does_not_answer_holds_nothing_and_is_named() {
    let (mut s, sid, link) = sim();
    moves(&mut s, &link);
    s.advance(20_000);
    assert!(!s.core.leaves());
    assert!(s.core.crossing_waits().unwrap().contains("does not say"));
    assert_eq!(asked(&mut s), 1);
    s.advance(5_000);
    assert_eq!(asked(&mut s), 1, "it is asked again");
    s.say("c1", "now");
    assert!(s.take_prepare(&sid).is_none());
    s.advance(20_000);
    s.serve(&sid, "answered here");
}

#[test]
fn an_adapter_of_an_older_contract_is_not_asked_and_is_not_at_rest() {
    let (mut s, sid, link) = sim();
    s.exit(&sid);
    s.contract.minor = 26;
    s.boot(&sid);
    moves(&mut s, &link);
    assert_eq!(asked(&mut s), 0);
    assert!(!s.core.leaves());
    s.say("c1", "now");
    s.serve(&sid, "answered here");
}

/// A chain that never pauses: each stop hook asks for the next continuation
/// at once, so the queue's own point before a turn is never passed.
#[test]
fn a_goal_chained_by_the_stop_hook_crosses_between_two_turns_and_goes_on_once() {
    let (mut s, sid, link) = sim();
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    s.drain();
    let ask = |s: &mut Sim, n: u32| {
        s.sent.clear();
        s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request: RequestId::new(format!("r{n}")),
                goal_revision: 1,
            },
        );
        s.sent.iter().find_map(|(_, r)| match r {
            Request::Continuation { decision, .. } => Some(decision.clone()),
            _ => None,
        })
    };
    s.advance(100);
    if let Some(turn) = s.take_core_continuation(&sid) {
        s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
        s.complete(&sid, &turn, "one");
    }
    let Some(ContinuationDecision::Continue { turn, .. }) = ask(&mut s, 1) else {
        panic!("the goal does not go on");
    };
    moves(&mut s, &link);
    s.complete(&sid, &turn, "two");
    let refused = ContinuationDecision::Refuse {
        reason: ContinuationRefusal::Held,
    };
    assert_eq!(ask(&mut s, 2), Some(refused));
    // Where something runs after all, the core goes on with it here.
    s.advance(10);
    rests(&mut s, &sid, Some("a command"));
    s.advance(100);
    assert!(s.take_core_continuation(&sid).is_some(), "the goal stopped");
}

#[test]
fn what_the_entry_reads_now_holds_the_crossing_and_no_message() {
    let (mut s, sid, link) = sim();
    link.reads.store(true, Ordering::Relaxed);
    moves(&mut s, &link);
    assert_eq!(asked(&mut s), 0);
    assert_eq!(
        s.core.crossing_waits().as_deref(),
        Some("a file is being read")
    );
    s.say("c1", "now");
    s.serve(&sid, "answered here");
    link.reads.store(false, Ordering::Relaxed);
    s.advance(10);
    assert_eq!(asked(&mut s), 1);
}

/// #2189: a request made on something heard, answered and not ended, holds the
/// crossing to a release from before that, and no message; a person closes it
/// where it does not end.
#[test]
fn what_was_asked_on_something_heard_ends_before_an_earlier_release_serves() {
    for closes in [false, true] {
        let (mut s, sid, link) = sim();
        link.before_heard.store(true, Ordering::Relaxed);
        s.hear("c1", "turn off the lights");
        let (turn, _) = s.start(&sid);
        let op = ControllerOp::Consult {
            project: None,
            to: c("c9"),
            question: "turn them off".into(),
            scope: ConsultScope::Conversation,
            visibility: Visibility::Shared,
        };
        let (call, turn) = (RequestId::new("q"), Some(turn));
        s.event(
            &sid,
            AdapterEvent::ControllerCall {
                call,
                turn: turn.clone(),
                op,
            },
        );
        let asked = s.obs().consultations[0].id.clone();
        s.complete(&sid, &turn.unwrap(), "asked");
        moves(&mut s, &link);
        let waits = s.core.crossing_waits().unwrap();
        assert!(waits.contains(&asked.0), "{waits}");
        s.say("c1", "now");
        s.serve(&sid, "answered here");
        if closes {
            let t = s.t();
            let no = s.core.set_heard_aside(t).unwrap_err().to_string();
            assert!(no.contains(&asked.0), "{no}");
            let closed = s.core.close_projects(t, "it does not end").unwrap();
            assert_eq!(closed.len(), 1, "{closed:?}");
            s.core.set_heard_aside(t).unwrap();
        } else {
            link.before_heard.store(false, Ordering::Relaxed);
        }
        s.advance(10);
        let waits = s.core.crossing_waits();
        assert!(waits.is_none_or(|w| !w.contains(&asked.0)));
    }
}

#[test]
fn a_word_of_rest_is_over_when_the_harness_moves() {
    let (mut s, sid, link) = sim();
    moves(&mut s, &link);
    asked(&mut s);
    rests(&mut s, &sid, None);
    assert!(s.core.leaves());
    s.event(
        &sid,
        AdapterEvent::Background {
            reading: Vec::new(),
            tasks: vec!["a job".into()],
            ids: vec!["b1".into()],
            ended: Vec::new(),
            told: Vec::new(),
        },
    );
    assert!(!s.core.leaves());
    assert!(s.core.crossing_waits().unwrap().contains("a job"));
}

#[test]
fn a_message_that_telegram_has_not_answered_for_holds_the_end_and_one_not_sent_does_not() {
    let (mut s, sid, link) = sim();
    let pending = s
        .core
        .pending_deliveries(daimon_core::model::Surface::Telegram);
    let sent = pending.last().unwrap().id.clone();
    let t = s.t();
    s.core.delivery_sending(t, &sent).unwrap();
    moves(&mut s, &link);
    rests(&mut s, &sid, None);
    assert!(!s.core.leaves());
    assert!(s.core.crossing_waits().unwrap().contains("published"));
    let t = s.t();
    s.core.delivery_unsent(t, &sent).unwrap();
    assert!(s.core.leaves());
}

/// Minutes, for a large one: what is written meanwhile is answered here.
#[test]
fn a_file_that_is_being_sent_holds_the_crossing_and_no_message() {
    let link = Arc::new(Link::default());
    let mut p = place::place_of(caps(), false, |config| {
        config.successor = Some(link.clone());
    });
    let f = place::file_at(&p.ws().join("a.glb"), b"large");
    p.run(place::done("Here it is", vec![f]));
    let d = p.one();
    p.sending(&d);
    moves(&mut p.s, &link);
    assert_eq!(asked(&mut p.s), 0);
    assert!(p.s.core.crossing_waits().unwrap().contains("file"));
    p.run(place::done("answered here", Vec::new()));
    let t = p.s.t();
    p.s.core.delivery_published(t, &d.id, None).unwrap();
    p.s.advance(10);
    assert_eq!(asked(&mut p.s), 1);
}

/// What only the entry knows is in the way with no session too, and is named.
#[test]
fn what_the_entry_waits_for_holds_one_that_has_no_session() {
    let link = Arc::new(Link::default());
    link.other.store(true, Ordering::Relaxed);
    link.reads.store(true, Ordering::Relaxed);
    let config = CoreConfig {
        successor: Some(link.clone()),
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let embodiment = Embodiment {
        being: "b".into(),
        embodiment: "e".into(),
    };
    let new = NewConversation {
        id: c("c1"),
        owner: "test".into(),
        participants: Vec::new(),
        workspace: "/w".into(),
        embodiment,
        arbiter: false,
    };
    let t = s.t();
    s.core.create_conversation(t, new).unwrap();
    assert!(s.core.crossing_waits().unwrap().contains("being read"));
    assert!(!s.core.leaves());
    link.reads.store(false, Ordering::Relaxed);
    assert!(s.core.leaves());
}

/// What a release that is tried has to show: its session open, the same worker.
#[test]
fn a_session_stands_from_its_opening_until_its_worker_ends() {
    let (mut s, sid, _) = sim();
    let Stands::Since(first) = s.core.stands(&c("c1")) else {
        panic!("it does not serve");
    };
    s.advance(1_000);
    assert_eq!(s.core.stands(&c("c1")), Stands::Since(first));
    s.exit(&sid);
    assert_eq!(s.core.stands(&c("c1")), Stands::Opens);
    s.boot(&sid);
    assert!(matches!(s.core.stands(&c("c1")), Stands::Since(at) if at > first));
    assert_eq!(s.core.stands(&c("nobody")), Stands::Alone);
}

/// Its harness says why it does not open: of its account, it is no failure of
/// the release that is tried; of anything else, the second time it is.
#[test]
fn a_session_that_its_account_does_not_open_is_told_apart() {
    let (mut s, sid, _) = sim();
    let fails = |s: &mut Sim, account| {
        s.exit(&sid);
        s.advance(60_000);
        let (reason, ended) = ("not signed in".to_string(), true);
        s.event(
            &sid,
            AdapterEvent::OpenFailed {
                holder: None,
                reason,
                ended,
                account,
                gone: false,
                waits: false,
            },
        );
        s.core.stands(&c("c1"))
    };
    for _ in 0..4 {
        assert_eq!(fails(&mut s, true), Stands::Account);
    }
    assert_eq!(fails(&mut s, false), Stands::Fails);
    s.exit(&sid);
    s.boot(&sid);
    assert!(matches!(s.core.stands(&c("c1")), Stands::Since(_)));
}
