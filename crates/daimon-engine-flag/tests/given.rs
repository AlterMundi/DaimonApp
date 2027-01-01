//! What the person gives under an identity is one thing, wherever it is given.

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Barrier};

use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagStore, Gave, Given, Giving, IngressKind, Way,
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

fn gave<'a>(to: &'a str, text: &'a str) -> Gave<'a> {
    Gave {
        person: "100",
        to,
        chosen: false,
        text,
        typed: None,
        recording: None,
        files: &[],
    }
}

fn item(text: &str) -> Value {
    json!({"text": text, "author": 100})
}

fn words<'a>(dedup: &'a str, gave: Gave<'a>, item: &'a Value) -> Giving<'a> {
    Giving {
        dedup,
        gave,
        way: Way::Words,
        item,
        refused: None,
    }
}

fn gives(s: &mut FlagStore, to: i64, text: &str, refused: Option<&'static str>) -> Given {
    let (to, item) = (format!("100:{to}"), item(text));
    let it = Giving {
        refused,
        ..words("web:1", gave(&to, text), &item)
    };
    s.give(it, 5).unwrap()
}

fn there(s: &FlagStore) -> Vec<(String, Value)> {
    let all = s.with_identity("web:1").unwrap().into_iter();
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
    assert_eq!(there(&s), [("100:1".to_owned(), item("a"))]);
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

/// The same bytes with another name, of another type or with another point marked are
/// another thing.
#[test]
fn what_is_said_of_a_file_is_part_of_what_it_is() {
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    let file =
        json!({"name": "a", "media_type": "image/png", "sha256": "a".repeat(64), "point": [1, 2]});
    let item = item("a");
    let mut gives = |file: &Value| {
        let gave = Gave {
            files: std::slice::from_ref(file),
            ..gave("100:1", "a")
        };
        s.give(words("web:1", gave, &item), 5).unwrap()
    };
    assert_eq!(gives(&file), Given::Taken);
    assert_eq!(gives(&file), Given::Again);
    for (field, other) in [
        ("name", json!("b")),
        ("media_type", json!("image/gif")),
        ("point", json!([2, 1])),
    ] {
        let mut it = file.clone();
        it[field] = other;
        assert_eq!(gives(&it), Given::Other, "{field}");
    }
}

/// Puts in the journal what came by another way, as it says it of itself.
fn came(s: &mut FlagStore, to: i64, dedup: &str, item: &Value) {
    let (by, kind) = (EntryPoint::Web, IngressKind::Human);
    let key = ConversationKey::topic(100, to);
    s.journal_for_owner(&key, by, kind, dedup, item, 1).unwrap();
}

/// Also where all that it says is the same: only what was given here is told.
#[test]
fn what_came_by_another_way_is_not_known_and_is_not_taken_as_new() {
    let sent_on = json!({"text": "a", "author": 100, "return": {"surface": "web", "message": "1"}});
    let sound = json!({"name": "a", "media_type": "audio/wav", "sha256": "a".repeat(64)});
    // the Gateway keeps the words of a voice, and the file that went with it
    let voice = json!({"text": "a", "author": 100, "voice": true, "files": [sound]});
    let spoken = Gave {
        text: "",
        recording: Some(&sound),
        ..gave("100:1", "")
    };
    for (dedup, there) in [
        ("web:1", item("a")),
        ("web:1", voice),
        ("instruction:x", sent_on),
    ] {
        let (_dir, path) = store();
        let mut s = FlagStore::open(&path).unwrap();
        came(&mut s, 1, dedup, &there);
        let raw = rusqlite::Connection::open(&path).unwrap();
        let mut unsure = |at: &str| {
            for (to, text, late) in [(1, "a", None), (2, "a", None), (1, "b", Some("late"))] {
                assert_eq!(gives(&mut s, to, text, late), Given::Unsure, "{dedup} {at}");
            }
            let it = words("web:1", spoken, &there);
            assert_eq!(s.give(it, 5).unwrap(), Given::Unsure, "{dedup} {at}");
            assert!(s.has_identity("web:1").unwrap() && !s.has_identity("web:2").unwrap());
            assert_eq!(s.known("web:1").unwrap(), None);
        };
        unsure("it waits");
        // its person was told that nobody takes it
        raw.execute_batch(
            "INSERT INTO told SELECT seq, conversation, entry, kind, dedup, payload, at, 'x', 1 FROM journal;
             DELETE FROM journal",
        )
        .unwrap();
        unsure("told");
        let left = raw.query_row("SELECT count(*) FROM journal", [], |r| r.get::<_, i64>(0));
        assert_eq!(left.unwrap(), 0, "nothing was written");
    }
}

/// An order is for who serves the conversation: a control as the Gateway writes
/// it, a command where its entry looks for those, and nothing if nobody takes it.
#[test]
fn an_order_is_written_as_what_it_is() {
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    let key = ConversationKey::topic(100, 1);
    let stop = json!({"op": "stop", "typed": "/stop", "author": 100});
    let status = json!({"op": "command", "command": "/status", "args": "", "author": 100});
    let it = |dedup, text, way, item| Giving {
        way,
        ..words(dedup, gave("100:1", text), item)
    };
    let control = it("web:1", "/stop", Way::Control, &stop);
    assert_eq!(s.give(control, 5).unwrap(), Given::Taken);
    assert_eq!(s.give(control, 6).unwrap(), Given::Again);
    let all = s.journal(&key).unwrap();
    assert_eq!((all.len(), all[0].kind), (1, IngressKind::Control));
    assert!(all[0].is_stop());
    let command = it("web:2", "/status", Way::Command, &status);
    assert!(matches!(s.give(command, 5).unwrap(), Given::Refused(_)));
    assert_eq!(s.known("web:2").unwrap(), None);
    s.register_entry(&key, "One", 5).unwrap();
    assert_eq!(s.give(command, 6).unwrap(), Given::Taken);
    assert_eq!(s.give(command, 7).unwrap(), Given::Again);
    assert_eq!(s.commands(&key).unwrap().len(), 1);
    assert_eq!(s.journal(&key).unwrap().len(), 1);
    let known = s.known("web:2").unwrap().unwrap();
    assert_eq!(
        (known.conversation.as_str(), known.person.as_str()),
        ("100:1", "100")
    );
}

#[test]
fn an_identity_is_forgotten_in_time() {
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    let item = item("a");
    let mut at = |dedup: &str, now| {
        let it = words(dedup, gave("100:1", "a"), &item);
        s.give(it, now).unwrap()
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
