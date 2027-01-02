//! What the old Gateway had is brought to the store of a core for its words
//! alone (`scripts/topic/seed_being_index.py`, #1787): nothing that the core does
//! goes by it, and the conversation finds it in its own record.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{AdapterEvent, ControllerOp, ControllerReply, HistoryAsk, Request};
use daimon_core::history::PAST;
use daimon_core::ids::{RequestId, SessionId};
use daimon_core::model::Surface;
use rusqlite::Connection;
use serde_json::{Value, json};

const LATE: u64 = 900_000_000;

/// A conversation that `lived`, with its worker gone.
fn before(path: &std::path::Path, lived: impl Fn(&mut Sim, &SessionId)) -> SessionId {
    let mut s = Sim::with(config(), Store::open(path).unwrap(), caps());
    let sid = s.conversation("t", "alpha");
    lived(&mut s, &sid);
    for d in s.core.pending_deliveries(Surface::Telegram) {
        let t = s.t();
        s.core.delivery_sending(t, &d.id).unwrap();
        s.core.delivery_published(t, &d.id, None).unwrap();
    }
    s.exit(&sid);
    sid
}

/// An old question of the person in the app, later than all others by its hour,
/// and what the being said then, under kinds that begin so.
fn old(path: &std::path::Path, kind: &str) {
    let store = Connection::open(path).unwrap();
    let address = json!({"surface": "web", "conversation": "t", "message": null});
    let original = json!({"id": "o-moved-a-original", "conversation": "t", "author": human(),
        "surface": "web", "kind": {"kind": "text"}, "text": "Where is the lantern", "attachments": [],
        "return_address": address, "audience": {"kind": "everyone"}, "refers_to": null,
        "receipts": {"reception": LATE, "incorporation": null, "publication": null},
        "obligation": {"owner": "t", "state": {"state": "released"}}, "consultation": null,
        "phase": {"phase": "answered"}, "attempts": [], "declined_by": []});
    let delivery = json!({"id": "d-moved-b-reply", "conversation": "t", "turn": null, "covers": [],
        "destination": address, "audience": {"kind": "everyone"}, "part": 0, "parts": 1,
        "kind": "answer", "text": "The lantern is by the door", "created_at": LATE,
        "state": {"state": "published", "message": null, "at": LATE}});
    for (of, doc) in [("original", original), ("delivery", delivery)] {
        let sql = "INSERT INTO docs(kind, id, body) VALUES(?1, ?2, ?3)";
        let id = doc["id"].as_str().unwrap();
        let all = [&format!("{kind}{of}"), id, &doc.to_string()];
        store.execute(sql, all).unwrap();
    }
}

fn again(path: &std::path::Path, sid: &SessionId) -> Sim {
    let mut s = Sim::reopen(path, config(), caps(), 50_000);
    s.boot(sid);
    s
}

/// Where the being speaks by itself, and what a session is given after it
/// compacted its context.
fn compacted(kind: Option<&str>) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let sid = before(&path, |s, sid| {
        s.say("t", "Plan the release");
        s.serve(sid, "I will plan it.");
    });
    if let Some(kind) = kind {
        old(&path, kind);
    }
    let mut s = again(&path, &sid);
    let home = format!("{:?}", s.core.home_address(&c("t")));
    s.event(&sid, AdapterEvent::Compacted { turn: None });
    s.say("t", "What is next?");
    let given = s.take_request(&sid, |r| matches!(r, Request::Prepare { .. }));
    let Some(Request::Prepare {
        continuity: Some(block),
        ..
    }) = given
    else {
        panic!("no block: {given:?}")
    };
    (home, block)
}

#[test]
fn the_past_is_neither_the_home_nor_what_waits_for_an_answer() {
    let without = compacted(None);
    assert!(without.0.contains("Telegram"), "{without:?}");
    assert!(without.1.contains("Plan the release"), "{without:?}");
    assert_eq!(compacted(Some(PAST)), without);
    // As the core's own documents they would be both.
    let with = compacted(Some(""));
    assert!(with.0.contains("Web"), "{with:?}");
    assert_ne!(with.1, without.1);
}

/// What the person is told as they write for the first time.
fn told(kind: Option<&str>) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let sid = before(&path, |s, sid| {
        s.module("t", "a routine");
        s.serve(sid, "done");
    });
    let store = Connection::open(&path).unwrap();
    let sql = "UPDATE docs SET body=json_set(body,'$.phase',json(?1)) WHERE kind='original'";
    let uncertain = json!({"phase": "uncertain", "since": 5, "told": false});
    assert_eq!(store.execute(sql, [uncertain.to_string()]).unwrap(), 1);
    if let Some(kind) = kind {
        old(&path, kind);
    }
    let mut s = again(&path, &sid);
    s.say("t", "Hello");
    let all = s.core.pending_deliveries(Surface::Telegram);
    all.into_iter().map(|d| d.text).collect()
}

#[test]
fn a_person_of_the_past_does_not_keep_the_first_notice_from_them() {
    let without = told(None);
    assert!(
        without.iter().any(|t| t.contains("cut before its end")),
        "{without:?}"
    );
    assert_eq!(told(Some(PAST)), without);
    assert_ne!(
        told(Some("")),
        without,
        "as a person of the core they would"
    );
}

#[test]
fn a_conversation_finds_the_past_in_its_record_and_sees_it_nowhere_else() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let sid = before(&path, |_, _| ());
    old(&path, PAST);
    let mut s = again(&path, &sid);
    let seen = s.obs();
    assert!(seen.originals.is_empty() && seen.deliveries.is_empty());
    let ask = HistoryAsk {
        query: Some("lantern".into()),
        ..HistoryAsk::default()
    };
    let call = RequestId::new("h");
    let op = ControllerOp::History(ask);
    s.event(
        &sid,
        AdapterEvent::ControllerCall {
            call,
            turn: None,
            op,
        },
    );
    let given = s.take_request(&sid, |r| matches!(r, Request::Controller { .. }));
    let Some(Request::Controller {
        reply: ControllerReply::History { read: true, text },
        ..
    }) = given
    else {
        panic!("no record: {given:?}")
    };
    for words in ["Where is the lantern", "The lantern is by the door"] {
        assert!(text.contains(words), "{text}");
    }
    // It stays for who reads it, whatever the core writes.
    s.say("t", "Hello");
    drop(s);
    let sql = "SELECT json_group_array(kind) FROM docs WHERE kind LIKE 'past%'";
    let kept: String = (Connection::open(&path).unwrap())
        .query_row(sql, [], |r| r.get(0))
        .unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(kept.as_array().unwrap().len(), 2);
}

/// Who each thing of the past is said to be of, as the daimon reads it.
#[test]
fn the_past_is_of_nobody_whatever_its_record_said() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let sid = before(&path, |_, _| ());
    old(&path, PAST);
    let store = Connection::open(&path).unwrap();
    let all = [
        ("x", json!({"role": "human"}), "says: role human;"),
        (
            "y",
            json!({"role": "peer", "name": "Ann"}),
            "says: role peer, name Ann;",
        ),
        ("z", json!({}), "does not say"),
    ];
    for (id, recorded, _) in &all {
        // Also if the document itself had the person as its author.
        let sql = "INSERT INTO docs(kind, id, body) SELECT kind, ?1, json_set(body, '$.id', ?1, '$.text', ?2,
                   '$.recorded', json(?3)) FROM docs WHERE kind = 'past_original' AND id = 'o-moved-a-original'";
        let of = [
            &format!("o-moved-{id}"),
            &format!("Lantern {id}"),
            &recorded.to_string(),
        ];
        assert_eq!(store.execute(sql, of).unwrap(), 1);
    }
    let sql = "DELETE FROM docs WHERE id IN ('o-moved-a-original', 'd-moved-b-reply')";
    store.execute(sql, []).unwrap();
    let mut s = again(&path, &sid);
    let ask = HistoryAsk {
        query: Some("lantern".into()),
        ..HistoryAsk::default()
    };
    let (call, op) = (RequestId::new("h"), ControllerOp::History(ask));
    s.event(
        &sid,
        AdapterEvent::ControllerCall {
            call,
            turn: None,
            op,
        },
    );
    let given = s.take_request(&sid, |r| matches!(r, Request::Controller { .. }));
    let Some(Request::Controller {
        reply: ControllerReply::History { read: true, text },
        ..
    }) = given
    else {
        panic!("no record: {given:?}")
    };
    for (id, _, says) in all {
        let words = text.find(&format!("Lantern {id}")).unwrap();
        let head = text[..words].rfind("\n- ").unwrap();
        let head = &text[head..words];
        assert!(head.contains("author unknown (the old record"), "{head}");
        assert!(
            head.contains(says) && head.contains("nobody's request"),
            "{head}"
        );
        assert!(!head.contains("paired human"), "{head}");
    }
}
