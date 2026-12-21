//! Items only the new engine reads (#1826, #1785; `SabioAstra` r3 on #1851):
//! a human message routed to a conversation of the new core, in the core's
//! format or either format of the old Gateway. A conversation moves to the
//! old engine only once they are applied, and compaction keeps each one as
//! a bounded receipt its producer settles by.

use daimon_engine_flag::{
    ConversationKey, Engine, EntryPoint, FlagError, FlagStore, IngressKind, Obligation,
    OwnedAdmission, Request,
};
use serde_json::{Value, json};

fn beta() -> ConversationKey {
    ConversationKey::topic(100, 8)
}

/// The old Gateway's item for a human's app message routed to a topic of the
/// new core (`routing::dispatch`, #1785): a UUID instruction, the author,
/// the words and the app return; no `route` object.
fn gateway_app() -> Value {
    json!({"instruction": "3f2a9c4e-uuid", "dedup": "instruction:3f2a9c4e-uuid", "text": "dale",
           "author": 100, "return": {"surface": "web", "conversation": "100:7", "message": "in-5"}})
}

/// The old Gateway's item for a human's Telegram message its general routed
/// (`new_core::telegram_route`, #1826): a UUID instruction and a `route`.
fn gateway_telegram() -> Value {
    json!({"instruction": "7b1d-uuid", "dedup": "instruction:7b1d-uuid", "text": "abrí la sala",
           "author": 100, "route": {"from": "100:7", "surface": "telegram",
           "origin": {"surface": "telegram", "conversation": "100:7", "message": "55"}}})
}

fn store() -> FlagStore {
    let mut s = FlagStore::memory().unwrap();
    s.assign(&beta(), Engine::New, 1).unwrap();
    s
}

fn admit(s: &mut FlagStore, payload: &Value, now: u64) -> OwnedAdmission {
    let dedup = payload["dedup"].as_str().unwrap().to_string();
    s.admit_owned(
        &beta(),
        Engine::New,
        EntryPoint::SessionRequest,
        IngressKind::Return,
        &dedup,
        payload,
        now,
    )
    .unwrap()
}

fn apply_all(s: &mut FlagStore) {
    for e in s.claim(Engine::New, 3, 100).unwrap() {
        s.ack(Engine::New, e.seq).unwrap();
    }
}

#[test]
fn an_unapplied_gateway_app_message_holds_the_move_to_the_old_engine() {
    let mut s = store();
    admit(&mut s, &gateway_app(), 2);
    assert!(matches!(
        s.begin(&beta(), Engine::Old, 3, 1_000),
        Err(FlagError::RoutesPending(_, 1))
    ));
    apply_all(&mut s);
    assert!(s.begin(&beta(), Engine::Old, 4, 1_000).is_ok());
}

#[test]
fn compaction_keeps_a_receipt_of_each_gateway_route() {
    for payload in [gateway_app(), gateway_telegram()] {
        let mut s = store();
        admit(&mut s, &payload, 2);
        apply_all(&mut s);
        s.compact(u64::MAX / 2, 0).unwrap();
        let kept = s.journal(&beta()).unwrap();
        assert_eq!(kept.len(), 1, "{payload}");
        // Its words go; its key stays: the producer's settlement finds it.
        assert!(!kept[0].payload.to_string().contains("dale"));
        assert!(!kept[0].payload.to_string().contains("abrí"));
        assert!(matches!(
            admit(&mut s, &payload, 5),
            OwnedAdmission::Journaled {
                duplicate: true,
                ..
            }
        ));
        // A second compaction keeps the receipt.
        s.compact(u64::MAX / 2, 0).unwrap();
        assert_eq!(s.journal(&beta()).unwrap().len(), 1);
    }
}

#[test]
fn compaction_still_deletes_what_the_old_engine_could_read() {
    let mut s = store();
    s.admit(
        &beta(),
        Engine::Old,
        EntryPoint::Telegram,
        IngressKind::Human,
        "tg:1",
        &json!({"update_id": 1}),
        2,
    )
    .unwrap();
    apply_all(&mut s);
    assert_eq!(s.compact(u64::MAX / 2, 0).unwrap(), 1);
    assert!(s.journal(&beta()).unwrap().is_empty());
}

/// `SabioAstra` r4 (#1851): a request carrying a routed message is written
/// as a direct obligation only while the new engine owns its executor with
/// no handover in progress, checked in the same transaction.
#[test]
fn a_routed_direct_request_waits_unless_the_new_engine_owns_its_executor() {
    let request = Request {
        requester: ConversationKey::topic(100, 7),
        consultation: "c-1".into(),
        body: json!({"selector": "t8", "text": "x", "parent": null, "private": false,
                     "route": {"chat": 100, "target": "100:8"}}),
        reason: None,
    };
    let obligation = Obligation {
        id: "req-1".into(),
        requester: ConversationKey::topic(100, 7),
        executor: beta(),
        instruction: "in-1".into(),
        author: json!({"kind": "session_request"}),
        state: "open".into(),
        epoch: "e1".into(),
    };
    let content = json!({"text": "x"});
    // Moving: nothing written.
    let mut s = store();
    let h = s.begin(&beta(), Engine::Old, 2, 1_000).unwrap();
    assert_eq!(
        s.request_direct_owned(&request, &obligation, &content, 3)
            .unwrap(),
        None
    );
    assert!(s.requests(None, None).unwrap().is_empty());
    s.abort(&h.id, "test", 4).unwrap();
    // Owned by the new engine, no handover: written once.
    let held = s
        .request_direct_owned(&request, &obligation, &content, 5)
        .unwrap();
    assert_eq!(held.map(|h| h.len()), Some(1));
    assert_eq!(s.obligations_in("open").unwrap().len(), 1);
    // The old engine owns it: nothing written.
    let mut old = FlagStore::memory().unwrap();
    old.assign(&beta(), Engine::Old, 1).unwrap();
    assert_eq!(
        old.request_direct_owned(&request, &obligation, &content, 2)
            .unwrap(),
        None
    );
    assert!(old.obligations_in("open").unwrap().is_empty());
}
