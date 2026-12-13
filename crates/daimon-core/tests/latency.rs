//! Latency with a long history (cross-check of 2026-12-13, a1 and a4): the
//! work done for each new message no longer depends on the history, and
//! what that changes keeps every observable outcome.

mod common;

use common::Sim;
use daimon_core::Store;
use daimon_core::contract::{AdapterEvent, Capabilities, Request};
use daimon_core::model::Surface;

fn no_steer() -> Capabilities {
    Capabilities {
        steer: false,
        ..common::caps()
    }
}

/// The indexes the core keeps instead of scanning the history (queued
/// originals, retries, live turns, deliveries per original, pending
/// deliveries) match the state after every kind of operation and after a
/// reopen; the view's answer counts, the queue and the drafts are what they
/// were.
#[test]
fn a_long_history_keeps_answers_queue_and_drafts() {
    let dir = std::env::temp_dir().join(format!("core-latency-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("core.sqlite");
    let mut s = Sim::with(common::config(), Store::open(&path).unwrap(), no_steer());
    let sid = s.conversation("c1", "alpha");
    let mut history = Vec::new();
    for i in 0..120 {
        let id = s.say("c1", &format!("question {i}"));
        s.serve(&sid, &format!("answer {i}"));
        history.push(id);
    }
    assert!(s.core.indexes_consistent());
    let obs = s.obs();
    for id in &history {
        let o = obs.originals.iter().find(|o| &o.id == id).unwrap();
        assert_eq!((o.outcome.as_str(), o.answers), ("settled", 1));
    }
    let now = s.say("c1", "now");
    let (turn, _) = s.start(&sid);
    let next = s.say("c1", "next");
    assert_eq!(s.outcome_of(&next), "queued");
    assert!(s.core.indexes_consistent());
    // A draft is replaceable: kept in memory, never written (a4).
    let commits = s.core.stats().store.commits;
    s.event(
        &sid,
        AdapterEvent::Progress {
            turn: turn.clone(),
            text: "draft one".into(),
        },
    );
    assert_eq!(
        s.core.stats().store.commits,
        commits,
        "a draft is not written"
    );
    let drafts = s.core.drafts(Surface::Telegram);
    assert_eq!(drafts.len(), 1);
    assert_eq!(
        (&drafts[0].turn, drafts[0].text.as_str()),
        (&turn, "draft one")
    );
    // The view and the narrow queries agree.
    let view = s.obs();
    let t = view.turns.iter().find(|t| t.id == turn).unwrap();
    assert_eq!(t.progress.last().map(String::as_str), Some("draft one"));
    assert_eq!(
        s.core.conversation_of(Some(&now), None).map(|c| c.0),
        Some("c1".to_string())
    );
    let at = s.now + 1_000;
    drop(s);
    // Reopened: the indexes are rebuilt from the store; the draft is gone
    // (it was never durable), everything durable is as it was.
    let s = Sim::reopen(&path, common::config(), no_steer(), at);
    assert!(s.core.indexes_consistent());
    assert!(s.core.drafts(Surface::Telegram).is_empty());
    assert_eq!(s.outcome_of(&next), "queued");
    let obs = s.obs();
    for id in &history {
        assert_eq!(
            obs.originals.iter().find(|o| &o.id == id).unwrap().answers,
            1
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The turn deadline and the interrupt grace still fire when the tick's
/// clock jumps past them at once (a1: the live turns are indexed, the
/// deadlines are the same).
#[test]
fn deadlines_fire_after_a_clock_jump() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let _ = s.start(&sid);
    s.advance(common::config().turn_deadline_ms + 5_000);
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Interrupt { .. }))
            .is_some(),
        "the deadline asked the turn to stop"
    );
    s.advance(common::config().interrupt_grace_ms + 5_000);
    assert!(s.ended.contains(&sid), "the grace ended the worker");
    assert!(s.core.indexes_consistent());
}
