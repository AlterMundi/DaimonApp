//! What the person gives under an identity is one thing, wherever it is given.

#![allow(clippy::unwrap_used)]

mod releases;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};

use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagError, FlagStore, Gave, Given, Giving, IngressKind,
    Way, identity,
};
use releases::installed;
use serde_json::{Value, json};

const DAY: u64 = 24 * 3600 * 1000;

fn store() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    installed(dir.path(), &[("core-b", true)]);
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    for topic in [1, 2] {
        let key = ConversationKey::topic(100, topic);
        s.assign(&key, Engine::New, 1).unwrap();
    }
    (dir, path)
}

/// The releases beside the store.
fn there_are(store: &Path) -> PathBuf {
    store.with_file_name("releases")
}

fn gave<'a>(to: &'a str, text: &'a str) -> Gave<'a> {
    Gave {
        person: "100",
        to,
        chosen: None,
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

fn gives(
    s: &mut FlagStore,
    releases: &Path,
    to: i64,
    text: &str,
    refused: Option<&'static str>,
) -> Given {
    let (to, item) = (format!("100:{to}"), item(text));
    let it = Giving {
        refused,
        ..words("web:1", gave(&to, text), &item)
    };
    s.give(it, releases, 5).unwrap()
}

fn there(s: &FlagStore) -> Vec<(String, Value)> {
    let all = s.with_identity("web:1").unwrap().into_iter();
    all.map(|e| (e.conversation.as_str().to_owned(), e.payload))
        .collect()
}

#[test]
fn an_identity_is_one_thing_in_every_conversation() {
    let (_dir, path) = store();
    let releases = there_are(&path);
    let mut s = FlagStore::open(&path).unwrap();
    assert_eq!(
        gives(&mut s, &releases, 1, "a", Some("late")),
        Given::Refused("late")
    );
    assert_eq!(there(&s), []);
    assert_eq!(gives(&mut s, &releases, 1, "a", None), Given::Taken);
    for (to, content, came) in [
        (1, "a", Given::Again),
        // to where it went first, whatever it would choose now
        (2, "a", Given::Again),
        (1, "b", Given::Other),
        (2, "b", Given::Other),
    ] {
        assert_eq!(
            gives(&mut s, &releases, to, content, Some("late")),
            came,
            "{to} {content}"
        );
    }
    assert_eq!(there(&s), [("100:1".to_owned(), item("a"))]);
    // it is known after the journal forgot it
    let all = rusqlite::Connection::open(&path).unwrap();
    all.execute("DELETE FROM journal", []).unwrap();
    assert_eq!(gives(&mut s, &releases, 2, "b", None), Given::Other);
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
                    gives(
                        &mut s,
                        &there_are(&path),
                        1 + n % 2,
                        &content.to_string(),
                        None,
                    )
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
    let releases = there_are(&path);
    let mut s = FlagStore::open(&path).unwrap();
    let file =
        json!({"name": "a", "media_type": "image/png", "sha256": "a".repeat(64), "point": [1, 2]});
    let item = item("a");
    let mut gives = |file: &Value| {
        let gave = Gave {
            files: std::slice::from_ref(file),
            ..gave("100:1", "a")
        };
        s.give(words("web:1", gave, &item), &releases, 5).unwrap()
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

/// The Gateway names the same thing of an app in another way, and neither looks for
/// what the other has: what it wrote changes nothing of what is given here.
#[test]
fn what_the_gateway_has_under_the_same_id_is_another_ones() {
    let id = "3b1f0c2e-0000-4000-8000-000000000001";
    let (ours, web) = (identity(id), format!("web:{id}"));
    let (_dir, path) = store();
    let releases = there_are(&path);
    let mut s = FlagStore::open(&path).unwrap();
    let sent_on = json!({"text": "a", "author": 100, "return": {"surface": "web", "message": id}});
    came(&mut s, 1, &web, &item("a"));
    came(&mut s, 2, "instruction:x", &sent_on);
    let it = item("a");
    let gives = |s: &mut FlagStore, text| {
        let it = words(&ours, gave("100:1", text), &it);
        s.give(it, &releases, 5).unwrap()
    };
    assert_eq!(s.known(&ours).unwrap(), None);
    assert_eq!(gives(&mut s, "a"), Given::Taken);
    for gone in ["nothing", "DELETE FROM journal"] {
        if gone != "nothing" {
            let raw = rusqlite::Connection::open(&path).unwrap();
            raw.execute_batch(gone).unwrap();
        }
        assert_eq!(gives(&mut s, "a"), Given::Again, "{gone}");
        assert_eq!(gives(&mut s, "b"), Given::Other, "{gone}");
    }
    // and the Gateway finds none of a door as its own
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    assert_eq!(gives(&mut s, "a"), Given::Taken);
    assert_eq!(s.admitted(&web).unwrap(), None);
    came(&mut s, 1, &web, &item("with a file"));
    let all = s.journal(&ConversationKey::topic(100, 1)).unwrap();
    assert_eq!(all.len(), 2);
}

/// An order is for who serves the conversation: a control as the Gateway writes
/// it, a command where its entry looks for those, and nothing if nobody takes it.
#[test]
fn an_order_is_written_as_what_it_is() {
    let (_dir, path) = store();
    let releases = there_are(&path);
    let mut s = FlagStore::open(&path).unwrap();
    let key = ConversationKey::topic(100, 1);
    let stop = json!({"op": "stop", "typed": "/stop", "author": 100});
    let status = json!({"op": "command", "command": "/status", "args": "", "author": 100});
    let it = |dedup, text, way, item| Giving {
        way,
        ..words(dedup, gave("100:1", text), item)
    };
    let control = it("web:1", "/stop", Way::Control, &stop);
    assert_eq!(s.give(control, &releases, 5).unwrap(), Given::Taken);
    assert_eq!(s.give(control, &releases, 6).unwrap(), Given::Again);
    let all = s.journal(&key).unwrap();
    assert_eq!((all.len(), all[0].kind), (1, IngressKind::Control));
    assert!(all[0].is_stop());
    let command = it("web:2", "/status", Way::Command, &status);
    assert!(matches!(
        s.give(command, &releases, 5).unwrap(),
        Given::Refused(_)
    ));
    assert_eq!(s.known("web:2").unwrap(), None);
    s.register_entry(&key, "One", 5).unwrap();
    assert_eq!(s.give(command, &releases, 6).unwrap(), Given::Taken);
    assert_eq!(s.give(command, &releases, 7).unwrap(), Given::Again);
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
    let releases = there_are(&path);
    let mut s = FlagStore::open(&path).unwrap();
    let item = item("a");
    let mut at = |dedup: &str, now| {
        let it = words(dedup, gave("100:1", "a"), &item);
        s.give(it, &releases, now).unwrap()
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

/// An earlier release would give again, under another name, what it was given and
/// nobody confirmed: nothing is given while one may come to have it, be it words or
/// an order, and it is named. What was given before is there all the same.
#[test]
fn nothing_is_given_while_a_release_that_does_not_know_it_may_have_it() {
    let (dir, path) = store();
    let releases = there_are(&path);
    let (mut s, key) = (
        FlagStore::open(&path).unwrap(),
        ConversationKey::topic(100, 1),
    );
    let give = |s: &mut FlagStore, dedup: &str, way| {
        let (item, text) = (json!({"op": "stop", "text": "a", "author": 100}), "a");
        let it = Giving {
            way,
            ..words(dedup, gave("100:1", text), &item)
        };
        s.give(it, &releases, 5)
    };
    let refused = |s: &mut FlagStore, dedup: &str, why: &str| {
        let before = s.journal(&key).unwrap().len();
        for way in [Way::Words, Way::Control, Way::Command] {
            let no = give(s, dedup, way).unwrap_err();
            assert!(matches!(no, FlagError::NotYet(..)), "{no}");
            assert!(no.to_string().contains(why), "{no}");
        }
        assert_eq!(s.known(dedup).unwrap(), None);
        assert_eq!(s.journal(&key).unwrap().len(), before);
        assert!(s.commands(&key).unwrap().is_empty());
    };
    assert_eq!(give(&mut s, "door:1", Way::Words).unwrap(), Given::Taken);
    // One from before is installed, whichever `current` is.
    installed(dir.path(), &[("core-a", false)]);
    refused(&mut s, "door:2", "core-a");
    assert_eq!(give(&mut s, "door:1", Way::Words).unwrap(), Given::Again);
    // What is not known is no yes.
    std::fs::remove_dir_all(releases.join("core-a")).unwrap();
    let away = dir.path().join("away");
    std::fs::rename(&releases, &away).unwrap();
    refused(&mut s, "door:2", "releases");
    std::fs::rename(&away, &releases).unwrap();
    assert_eq!(give(&mut s, "door:2", Way::Words).unwrap(), Given::Taken);
    // Nothing of it waits anywhere else for one that goes back.
    assert_eq!(s.set_aside(&key, 0).unwrap(), 0);
    assert_eq!(s.journal(&key).unwrap().len(), 2);
}
