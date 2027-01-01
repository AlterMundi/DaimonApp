//! What the person gives under an identity is one thing, wherever it is given.

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Barrier};

use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagStore, Gave, Given, Giving, IngressKind, Way, one,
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

/// Puts in the journal what came by another way, as it says it of itself.
fn came(s: &mut FlagStore, to: i64, dedup: &str, item: &Value) {
    let (by, kind) = (EntryPoint::Web, IngressKind::Human);
    let key = ConversationKey::topic(100, to);
    s.journal_for_owner(&key, by, kind, dedup, item, 1).unwrap();
}

/// Who gave it, where, of what kind and what: each one of them by itself makes it
/// another thing, and each one that is not said leaves it unknown.
#[test]
fn what_came_by_another_way_is_this_only_if_all_of_it_is() {
    let file = json!({"name": "a", "media_type": "text/plain", "sha256": "a".repeat(64)});
    let other = json!({"name": "a", "media_type": "text/plain", "sha256": "b".repeat(64)});
    let files = [file.clone()];
    let text = gave("100:1", "a");
    let chosen = Gave {
        chosen: true,
        ..text
    };
    let with = Gave {
        files: &files,
        ..text
    };
    let spoken = Gave {
        text: "",
        recording: Some(&file),
        ..text
    };
    let typed = Gave {
        text: "a",
        typed: Some("#One a"),
        ..text
    };
    let it = json!({"text": "a", "author": 100});
    let sound = json!({"text": "", "author": "100", "voice": true, "files": [file]});
    let (yes, no, doubt) = (Given::Again, Given::Other, Given::Unsure);
    for (gave, to, there, says) in [
        (text, 1, it.clone(), yes),
        (text, 1, json!({"text": "a", "author": "100"}), yes),
        (chosen, 1, it.clone(), yes),
        // another conversation, also where they chose none
        (text, 2, it.clone(), no),
        (chosen, 2, it.clone(), no),
        // another person, or nobody says who
        (text, 1, json!({"text": "a", "author": 101}), no),
        (text, 1, json!({"text": "a"}), doubt),
        (text, 2, json!({"text": "a"}), no),
        // other words, or none are said
        (text, 1, json!({"text": "b", "author": 100}), no),
        (text, 1, json!({"author": 100}), doubt),
        // files
        (with, 1, it.clone(), no),
        (
            with,
            1,
            json!({"text": "a", "author": 100, "files": [file]}),
            yes,
        ),
        (
            with,
            1,
            json!({"text": "a", "author": 100, "files": [other]}),
            no,
        ),
        (
            with,
            1,
            json!({"text": "a", "author": 100, "files": [{"name": "a"}]}),
            doubt,
        ),
        (
            text,
            1,
            json!({"text": "a", "author": 100, "files": [file]}),
            no,
        ),
        // what was said aloud
        (spoken, 1, sound.clone(), yes),
        (text, 1, sound.clone(), no),
        (spoken, 1, it.clone(), no),
        (
            spoken,
            1,
            json!({"text": "x", "author": 100, "voice": true, "files": [other]}),
            no,
        ),
        (
            spoken,
            1,
            json!({"text": "x", "author": 100, "voice": true}),
            doubt,
        ),
        // its words chose the conversation, by the names of then
        (typed, 1, json!({"typed": "#One a", "author": 100}), yes),
        (typed, 1, json!({"typed": "#Two a", "author": 100}), no),
        (typed, 2, json!({"typed": "#One a", "author": 100}), doubt),
    ] {
        let (_dir, path) = store();
        let mut s = FlagStore::open(&path).unwrap();
        came(&mut s, to, "web:1", &there);
        let (mine, late) = (item("a"), Some("late"));
        let asked = Giving {
            refused: late,
            ..words("web:1", gave, &mine)
        };
        assert_eq!(s.give(asked, 5).unwrap(), says, "{gave:?} {to} {there}");
        // the receipt says it of the same one
        let all = s.with_identity("web:1").unwrap();
        assert_eq!(one(&all).unwrap(), all.first());
        assert_eq!(all.len(), 1, "nothing was written");
    }
}

/// Several under one identity are it only if they are one thing: the order in
/// which they came says nothing.
#[test]
fn of_several_with_one_identity_none_is_chosen() {
    let (a, b) = (item("a"), item("b"));
    for turned in [false, true] {
        for (first, second, says) in [
            ((1, &a), (2, &a), Given::Unsure),
            ((1, &a), (2, &b), Given::Unsure),
        ] {
            let (one_, two) = if turned {
                (second, first)
            } else {
                (first, second)
            };
            let (_dir, path) = store();
            let mut s = FlagStore::open(&path).unwrap();
            came(&mut s, one_.0, "web:1", one_.1);
            came(&mut s, two.0, "web:1", two.1);
            assert!(one(&s.with_identity("web:1").unwrap()).is_err());
            assert_eq!(gives(&mut s, 1, "a", None), says);
        }
    }
    // what the Gateway sent on to another has its own, and names it
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    let sent = json!({"text": "a", "author": 100, "return": {"message": "1"}});
    came(&mut s, 2, "instruction:x", &sent);
    assert_eq!(gives(&mut s, 2, "a", None), Given::Again);
    assert_eq!(gives(&mut s, 1, "a", None), Given::Other);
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
