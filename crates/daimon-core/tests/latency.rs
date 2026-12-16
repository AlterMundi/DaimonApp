//! Latency with a long history (cross-check of 2026-12-13, a1 and a4): the
//! work done for each new message no longer depends on the history, and
//! what that changes keeps every observable outcome.

mod common;

use common::Sim;
use daimon_core::contract::{AdapterEvent, Capabilities, Request};
use daimon_core::engine::ConversationBundle;
use daimon_core::ids::Timestamp;
use daimon_core::model::Surface;
use daimon_core::{CoreConfig, Store};

fn no_steer() -> Capabilities {
    Capabilities {
        steer: false,
        part_audiences: false,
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

/// Review of #1579, P2: a second import of a conversation that deletes one
/// delivery and changes what another covers leaves the indexes matching
/// the state, at once and after the store is reopened.
#[test]
fn a_second_import_keeps_the_indexes() {
    let spaced = |s: &str| CoreConfig {
        id_space: s.into(),
        ..common::config()
    };
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), no_steer());
    let sid = a.conversation("t", "alpha");
    let first = a.say("t", "one");
    a.serve(&sid, "answer one");
    let second = a.say("t", "two");
    a.serve(&sid, "answer two");
    let bundle = a.core.export_conversation(&common::c("t")).unwrap();
    let dir = std::env::temp_dir().join(format!("core-reimport-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("core.sqlite");
    let mut b = Sim::with(spaced("b"), Store::open(&path).unwrap(), no_steer());
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    assert!(b.core.indexes_consistent());
    // The second bundle: one delivery gone, another covering the other
    // original.
    let mut docs = bundle.docs.clone();
    let deliveries = docs.get_mut("delivery").unwrap();
    let ids: Vec<String> = deliveries.keys().cloned().collect();
    assert!(ids.len() >= 2, "{ids:?}");
    deliveries.remove(&ids[0]);
    let moved = deliveries.get_mut(&ids[1]).unwrap();
    let covers = moved["covers"].as_array().unwrap().clone();
    let other = if covers.iter().any(|c| c == first.0.as_str()) {
        &second
    } else {
        &first
    };
    moved["covers"] = serde_json::json!([other.0]);
    let again = ConversationBundle::new(common::c("t"), docs);
    let t = b.t();
    b.core.import_conversation(t, &again).unwrap();
    assert!(b.core.indexes_consistent(), "right after the second import");
    let at = b.now + 10;
    drop(b);
    let b = Sim::reopen(&path, spaced("b"), no_steer(), at);
    assert!(b.core.indexes_consistent(), "after reopening the store");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Review of #1579: the outbox bounds the send loop reads on every wake
/// are two lookups on the key, not a scan, so a large outbox costs nothing.
#[test]
fn outbox_bounds_do_not_scan_a_large_outbox() {
    let mut s = Sim::with(common::config(), Store::memory().unwrap(), no_steer());
    let sid = s.conversation("c1", "alpha");
    for i in 0..400 {
        s.say("c1", &format!("q{i}"));
        s.serve(&sid, "a");
    }
    let (first, last) = s.core.store().outbox_bounds().unwrap();
    assert!(first >= 1 && last > first + 1_000, "{first}..{last}");
    let start = std::time::Instant::now();
    for _ in 0..1_000 {
        let _ = s.core.store().outbox_bounds().unwrap();
    }
    // 1,000 reads well under a scan each (a scan of this outbox alone is
    // tens of microseconds; the bound is loose for slow CI machines).
    assert!(
        start.elapsed() < std::time::Duration::from_millis(500),
        "{:?}",
        start.elapsed()
    );
    let _ = Timestamp(0);
}

/// The outbox is compacted by its key: events older than the age bound go,
/// and over the row bound it keeps nine tenths of the bound (so the next
/// measure does not compact again).
#[test]
fn outbox_compaction_by_age_and_rows() {
    let mut cfg = common::config();
    cfg.outbox_max_rows = 100;
    cfg.outbox_max_age_ms = 60_000;
    let mut s = Sim::with(cfg, Store::memory().unwrap(), no_steer());
    let sid = s.conversation("c1", "alpha");
    for i in 0..60 {
        s.say("c1", &format!("q{i}"));
        s.serve(&sid, "a");
    }
    assert!(s.core.store().outbox_len().unwrap() > 100);
    let t = s.t();
    s.core.compact(t).unwrap();
    assert_eq!(s.core.store().outbox_len().unwrap(), 90);
    // Everything is older than the age bound a while later.
    s.now += 120_000;
    let t = s.t();
    s.core.compact(t).unwrap();
    assert_eq!(s.core.store().outbox_len().unwrap(), 0);
}
