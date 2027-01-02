//! A host that serves one conversation (the production entry,
//! docs/core-rewrite-entry.md) reserves, confirms and releases only that
//! conversation's items, even when the same engine owns others.

use daimon_engine_flag::{ConversationKey, Engine, EntryPoint, FlagStore, IngressKind};
use serde_json::json;

#[test]
fn a_host_of_one_conversation_never_takes_another_conversations_items() {
    let mut s = FlagStore::memory().expect("store");
    let (a, b) = (ConversationKey::new("1:8"), ConversationKey::new("1:9"));
    s.assign(&a, Engine::New, 1).expect("assign a");
    s.assign(&b, Engine::New, 1).expect("assign b");
    for (k, d) in [(&a, "tg:1"), (&b, "tg:2")] {
        s.admit(
            k,
            Engine::Gateway,
            EntryPoint::Telegram,
            IngressKind::Human,
            d,
            &json!({}),
            2,
        )
        .expect("journaled");
    }
    let taken = s
        .claim_conversation(Engine::New, &a, 3, 50)
        .expect("claim a");
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].conversation, a);
    // b's item is untouched: not reserved, not unapplied for a's host.
    assert!(
        s.unapplied_conversation(Engine::New, &b)
            .expect("read")
            .is_empty()
    );
    assert_eq!(
        s.unapplied_conversation(Engine::New, &a)
            .expect("read")
            .len(),
        1
    );
    s.ack(Engine::New, taken[0].seq).expect("ack");
    let other = s
        .claim_conversation(Engine::New, &b, 4, 50)
        .expect("claim b");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].dedup, "tg:2");
    s.ack(Engine::New, other[0].seq).expect("ack");
    // A restart of a's host releases a's direct admissions only.
    assert!(s.try_direct(&a, Engine::New, 5).expect("a").is_some());
    assert!(s.try_direct(&b, Engine::New, 5).expect("b").is_some());
    assert_eq!(
        s.release_conversation_admissions(Engine::New, &a)
            .expect("release"),
        1
    );
    assert_eq!(
        s.release_conversation_admissions(Engine::New, &a)
            .expect("again"),
        0
    );
    assert_eq!(
        s.release_conversation_admissions(Engine::New, &b)
            .expect("b"),
        1
    );
}

/// An entry hands an item to another conversation (#1824): journaled for its
/// owner, old or new, never a direct admission, and once per dedup.
#[test]
fn an_item_for_another_conversation_is_journaled_for_its_owner() {
    let mut s = FlagStore::memory().expect("store");
    let (old, new) = (ConversationKey::new("1:7"), ConversationKey::new("1:9"));
    s.assign(&old, Engine::Gateway, 1).expect("assign old");
    s.assign(&new, Engine::New, 1).expect("assign new");
    for (k, engine) in [(&old, Engine::Gateway), (&new, Engine::New)] {
        for duplicate in [false, true] {
            let got = s
                .journal_for_owner(
                    k,
                    EntryPoint::Alert,
                    IngressKind::Return,
                    "alert:x",
                    &json!({"text": "t"}),
                    2,
                )
                .expect("journaled");
            assert_eq!(
                serde_json::to_value(got).expect("json")["duplicate"],
                json!(duplicate)
            );
        }
        let taken = s.claim_conversation(engine, k, 3, 50).expect("claim");
        assert_eq!(taken.len(), 1, "{k}");
        assert_eq!(taken[0].entry, EntryPoint::Alert);
    }
}
