//! What the person gives under an identity is one thing, wherever it is given.

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Barrier};

use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagStore, Given, Giving, IngressKind,
};
use serde_json::{Value, json};

const DAY: u64 = 24 * 3600 * 1000;

fn store() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    for topic in [1, 2] {
        let key = ConversationKey::topic(100, topic);
        s.assign(&key, Engine::New, 1).unwrap();
    }
    (dir, path)
}

fn gives(s: &mut FlagStore, to: i64, content: &str, refused: Option<&'static str>) -> Given {
    let (key, item) = (ConversationKey::topic(100, to), json!({"text": content}));
    let it = Giving {
        key: &key,
        dedup: "web:1",
        content,
        item: &item,
        refused,
    };
    s.give(it, 5, |_| None).unwrap()
}

fn there(s: &FlagStore) -> Vec<(String, Value)> {
    let all = s.journaled("web:1").unwrap().into_iter();
    all.map(|e| (e.conversation.as_str().to_owned(), e.payload))
        .collect()
}

#[test]
fn an_identity_is_one_thing_in_every_conversation() {
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    assert_eq!(gives(&mut s, 1, "a", Some("late")), Given::Refused("late"));
    assert_eq!(there(&s), []);
    assert_eq!(gives(&mut s, 1, "a", None), Given::Taken);
    for (to, content, came) in [
        (1, "a", Given::Again),
        // to where it went first, whatever it would choose now
        (2, "a", Given::Again),
        (1, "b", Given::Other),
        (2, "b", Given::Other),
    ] {
        assert_eq!(
            gives(&mut s, to, content, Some("late")),
            came,
            "{to} {content}"
        );
    }
    assert_eq!(there(&s), [("100:1".to_owned(), json!({"text": "a"}))]);
    // it is known after the journal forgot it
    let all = rusqlite::Connection::open(&path).unwrap();
    all.execute("DELETE FROM journal", []).unwrap();
    assert_eq!(gives(&mut s, 2, "b", None), Given::Other);
    assert_eq!(there(&s), []);
}

#[test]
fn of_those_that_come_at_once_one_is_taken() {
    let (_dir, path) = store();
    for same in [false, true] {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("DELETE FROM journal; DELETE FROM given")
            .unwrap();
        let at_once = Arc::new(Barrier::new(8));
        let all: Vec<_> = (0..8)
            .map(|n| {
                let (path, at_once) = (path.clone(), at_once.clone());
                std::thread::spawn(move || {
                    let mut s = FlagStore::open(&path).unwrap();
                    at_once.wait();
                    let content = if same { 0 } else { n };
                    gives(&mut s, 1 + n % 2, &content.to_string(), None)
                })
            })
            .collect();
        let came: Vec<_> = all.into_iter().map(|t| t.join().unwrap()).collect();
        let taken = came.iter().filter(|g| **g == Given::Taken).count();
        let rest = if same { Given::Again } else { Given::Other };
        let others = came.iter().filter(|g| **g == rest).count();
        assert_eq!((taken, others), (1, 7), "{came:?}");
        assert_eq!(there(&FlagStore::open(&path).unwrap()).len(), 1);
    }
}

#[test]
fn what_came_by_another_way_is_told_apart_by_who_asks() {
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    let (key, other) = (ConversationKey::topic(100, 1), json!({"text": "a"}));
    let (by, kind) = (EntryPoint::Web, IngressKind::Human);
    s.journal_for_owner(&key, by, kind, "web:1", &other, 1)
        .unwrap();
    for (says, came) in [
        (Some(true), Given::Again),
        (Some(false), Given::Other),
        (None, Given::Unsure),
    ] {
        let it = Giving {
            key: &key,
            dedup: "web:1",
            content: "x",
            item: &other,
            refused: None,
        };
        let told = s.give(it, 5, |e| {
            assert_eq!(e.payload, other);
            says
        });
        assert_eq!(told.unwrap(), came);
    }
    assert_eq!(there(&s).len(), 1);
}

#[test]
fn an_identity_is_forgotten_in_time() {
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    let key = ConversationKey::topic(100, 1);
    let mut at = |dedup: &str, now| {
        let item = json!({});
        let it = Giving {
            key: &key,
            dedup,
            content: dedup,
            item: &item,
            refused: None,
        };
        s.give(it, now, |_| None).unwrap()
    };
    for (dedup, day) in [("web:1", 1), ("web:2", 50), ("web:3", 100)] {
        assert_eq!(at(dedup, day * DAY), Given::Taken);
    }
    let all = rusqlite::Connection::open(&path).unwrap();
    let left = all.query_row("SELECT group_concat(dedup) FROM given", [], |r| {
        r.get::<_, String>(0)
    });
    assert_eq!(left.unwrap(), "web:2,web:3");
}
