//! What waits for the conversations of the new engine (#1778): the queue of
//! whoever opens their entries. Counts and moments, never what was said.

use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagStore, IngressKind, WriterEvidence,
};
use serde_json::json;

fn say(s: &mut FlagStore, key: &ConversationKey, dedup: &str, at: u64) {
    s.admit(
        key,
        Engine::Old,
        EntryPoint::Telegram,
        IngressKind::Human,
        dedup,
        &json!({"text": "private words"}),
        at,
    )
    .unwrap();
}

#[test]
fn only_what_waits_for_the_new_engine_is_counted_and_nothing_said_is_shown() {
    let mut s = FlagStore::memory().unwrap();
    let [born, empty, old, moved] = [8, 9, 10, 11].map(|t| ConversationKey::topic(100, t));
    s.assign(&born, Engine::New, 1).unwrap();
    s.register_conversation(&born, "Garden", 1).unwrap();
    s.assign(&empty, Engine::New, 1).unwrap();
    let h = s.begin(&moved, Engine::New, 1, 60_000).unwrap();
    s.at_rest(&h.id, 2).unwrap();
    s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), 2)
        .unwrap();
    s.exported(&h.id, "digest", 2).unwrap();
    s.positioned(&h.id, 2).unwrap();
    s.imported(&h.id, 2).unwrap();
    s.verified(&h.id, true, 2).unwrap();
    s.flip(&h.id, || 3).unwrap();
    s.release(&h.id, 3).unwrap();
    assert!(s.waiting().unwrap().is_empty());

    say(&mut s, &old, "tg:1", 4); // served by the old engine: it waits for nobody
    say(&mut s, &moved, "tg:2", 5);
    say(&mut s, &born, "tg:3", 7);
    let waiting = s.waiting().unwrap();
    let seen: Vec<_> = waiting
        .iter()
        .map(|w| (&w.conversation, w.born_here, w.items, w.since))
        .collect();
    assert_eq!(seen, [(&moved, false, 1, 5), (&born, true, 1, 7)]);
    assert_eq!(waiting[1].name.as_deref(), Some("Garden"));
    assert!(!serde_json::to_string(&waiting).unwrap().contains("private"));

    // Applied, it waits no more.
    for e in s.claim_conversation(Engine::New, &born, 8, 10).unwrap() {
        s.ack(Engine::New, e.seq).unwrap();
    }
    assert_eq!(s.waiting().unwrap(), waiting[..1]);
    assert_eq!(s.born_here().unwrap(), [(born, "Garden".to_string())]);
}

/// The switch is on with both halves, the running Gateway's and the opener's,
/// and what nobody said is off.
#[test]
fn the_switch_of_new_topics_is_what_both_halves_say() {
    let mut s = FlagStore::memory().unwrap();
    let says = |s: &FlagStore, now| {
        let v = s.new_topics(now).unwrap();
        ["on", "gateway", "opener"].map(|k| v[k].as_bool().unwrap())
    };
    s.new_topic_door(false).unwrap();
    assert_eq!(says(&s, 5), [false, false, false]);
    s.opener_worked(5).unwrap();
    assert_eq!(says(&s, 6), [false, false, true]);
    s.new_topic_door(true).unwrap();
    assert_eq!(says(&s, 6), [true, true, true]);
    assert_eq!(says(&s, 5 + 60 * 60 * 1_000), [false, true, false]);
    // A Gateway that starts without it says so.
    s.new_topic_door(false).unwrap();
    assert_eq!(says(&s, 6), [false, false, true]);
}

/// A report is made of the live store before its release is installed: the
/// question changes nothing in it, and makes none.
#[test]
fn asking_for_the_switch_leaves_the_store_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let ask = || {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_daimon-engine-flag"))
            .arg(&path)
            .arg("new-topics")
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let off = "{\"gateway\":false,\"on\":false,\"opener\":false}\n";
    assert_eq!(ask(), off);
    assert!(!path.exists());
    // As an earlier release left it.
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .unwrap();
    assert_eq!(ask(), off);
    let tables: i64 = old
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type = 'table'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 1);
}

/// A topic with no entry is served only where somebody opens them: said by the
/// opener itself, for an hour.
#[test]
fn the_opener_works_only_while_it_says_so() {
    let mut s = FlagStore::memory().unwrap();
    assert!(!s.opener_works(5).unwrap());
    s.opener_worked(5).unwrap();
    assert!(s.opener_works(6).unwrap());
    assert!(!s.opener_works(5 + 60 * 60 * 1_000).unwrap());
}
