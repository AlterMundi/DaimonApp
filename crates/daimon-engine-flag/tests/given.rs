//! What the person gives under an identity is one thing, wherever it is given.

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Barrier};

use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagStore, Gave, Given, Giving, IngressKind, READS_NOTICE,
    Way, identity,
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

/// The Gateway names the same thing of an app in another way, and neither looks for
/// what the other has: what it wrote changes nothing of what is given here.
#[test]
fn what_the_gateway_has_under_the_same_id_is_another_ones() {
    let id = "3b1f0c2e-0000-4000-8000-000000000001";
    let (ours, web) = (identity(id), format!("web:{id}"));
    let (_dir, path) = store();
    let mut s = FlagStore::open(&path).unwrap();
    let sent_on = json!({"text": "a", "author": 100, "return": {"surface": "web", "message": id}});
    came(&mut s, 1, &web, &item("a"));
    came(&mut s, 2, "instruction:x", &sent_on);
    let it = item("a");
    let gives = |s: &mut FlagStore, text| {
        let it = words(&ours, gave("100:1", text), &it);
        s.give(it, 5).unwrap()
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

/// Given by a door of the apps, as its entry writes it.
fn by_door(s: &mut FlagStore, id: &str, way: Way, text: &str) -> Given {
    let mut item = json!({"text": text, "author": 100, "client_id": id, "door": {"unit": "u"}});
    if way == Way::Control {
        item["op"] = text.into();
    }
    let dedup = identity(id);
    let it = Giving {
        way,
        ..words(&dedup, gave("100:1", text), &item)
    };
    s.give(it, 5).unwrap()
}

/// An earlier release would give it again, under another name, if it was given and
/// not confirmed. It finds none of those words, of before nor of meanwhile; what
/// came by the web it has as always, and a Stop too.
#[test]
fn an_earlier_release_finds_no_words_of_a_door_and_none_are_lost() {
    let (_dir, path) = store();
    let (mut s, key) = (
        FlagStore::open(&path).unwrap(),
        ConversationKey::topic(100, 1),
    );
    let take = |s: &mut FlagStore| -> Vec<(u64, String)> {
        let all = s.claim_conversation(Engine::New, &key, 6, 50).unwrap();
        all.into_iter().map(|e| (e.seq, e.dedup)).collect()
    };
    let waits = |s: &FlagStore| -> Vec<(String, u64)> {
        let all = s.waiting().unwrap().into_iter();
        all.map(|w| (w.conversation.to_string(), w.items)).collect()
    };
    s.put_back(&key, READS_NOTICE).unwrap();
    assert_eq!(by_door(&mut s, "had", Way::Words, "a"), Given::Taken);
    let had = take(&mut s);
    assert_eq!(had.len(), 1);
    assert_eq!(by_door(&mut s, "before", Way::Words, "b"), Given::Taken);
    assert_eq!(by_door(&mut s, "stop", Way::Control, "stop"), Given::Taken);
    let (web, human) = (EntryPoint::Web, IngressKind::Human);
    s.journal_for_owner(&key, web, human, "web:1", &item("c"), 5)
        .unwrap();
    assert_eq!(s.for_later(&key, READS_NOTICE - 1).unwrap(), 2);
    assert_eq!(s.for_later(&key, READS_NOTICE).unwrap(), 0);

    assert_eq!(s.set_aside(&key, READS_NOTICE - 1).unwrap(), 2);
    assert_eq!(by_door(&mut s, "meanwhile", Way::Words, "d"), Given::Taken);
    assert_eq!(by_door(&mut s, "meanwhile", Way::Words, "d"), Given::Again);
    assert_eq!(by_door(&mut s, "had", Way::Words, "x"), Given::Other);
    let other = s.unapplied_conversation(Engine::New, &key).unwrap();
    assert!(other.is_empty(), "{other:?}");
    let its = take(&mut s);
    let names: Vec<_> = its.iter().map(|(_, dedup)| dedup.as_str()).collect();
    assert_eq!(names, ["door:stop", "web:1"]);
    for (seq, _) in &its {
        s.ack(Engine::New, *seq).unwrap();
    }
    // They are there for who asks, and for who opens the conversations.
    assert_eq!(s.for_later(&key, READS_NOTICE - 1).unwrap(), 3);
    assert_eq!(s.with_identity("door:meanwhile").unwrap().len(), 1);
    assert_eq!(waits(&s), [("100:1".to_owned(), 3)]);

    assert_eq!(s.put_back(&key, READS_NOTICE).unwrap(), 3);
    assert_eq!(waits(&s), [("100:1".to_owned(), 3)]);
    // The one that it took first is that one, in its place.
    let back = s.unapplied_conversation(Engine::New, &key).unwrap();
    let first: Vec<_> = back.iter().map(|e| (e.seq, e.dedup.clone())).collect();
    assert_eq!(first[0], had[0]);
    let mut all: Vec<_> = first.into_iter().map(|(_, dedup)| dedup).collect();
    all.extend(take(&mut s).into_iter().map(|(_, dedup)| dedup));
    assert_eq!(all, ["door:had", "door:before", "door:meanwhile"]);
}

/// Nobody ever said what serves it: whoever opens it does.
#[test]
fn words_for_a_conversation_that_never_opened_wait_for_who_opens_it() {
    let (_dir, path) = store();
    let (mut s, key) = (
        FlagStore::open(&path).unwrap(),
        ConversationKey::topic(100, 1),
    );
    assert_eq!(by_door(&mut s, "a", Way::Words, "a"), Given::Taken);
    assert!(s.journal(&key).unwrap().is_empty());
    assert_eq!(s.waiting().unwrap().len(), 1);
    assert_eq!(s.put_back(&key, READS_NOTICE).unwrap(), 1);
    let all = s.claim_conversation(Engine::New, &key, 6, 50).unwrap();
    assert_eq!(all.len(), 1);
}
