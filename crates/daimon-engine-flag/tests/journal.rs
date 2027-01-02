//! The durable ingress journal (core-spec §5.1, review B1): what comes where a
//! conversation is not served waits there, in its order, and its owner takes it
//! once, whatever crashes.

use daimon_engine_flag::{
    Admission, ConversationKey, Engine, EntryPoint, FlagError, FlagStore, IngressKind, Owner,
};
use serde_json::json;

fn key() -> ConversationKey {
    ConversationKey::topic(-1001, 7)
}

/// A store where the new core has the conversation.
fn served() -> FlagStore {
    let mut s = FlagStore::memory().unwrap();
    s.assign(&key(), Engine::New, 1).unwrap();
    s
}

/// An entry point admits an item and, when it is direct, confirms it accepted
/// it (as every entry point does).
fn put(s: &mut FlagStore, by: Engine, kind: IngressKind, dedup: &str, now: u64) -> Admission {
    let what = json!({"text": dedup});
    let a = s
        .admit(&key(), by, EntryPoint::Telegram, kind, dedup, &what, now)
        .unwrap();
    if let Admission::Direct { id, .. } = a {
        s.release_direct(id).unwrap();
    }
    a
}

fn human(s: &mut FlagStore, by: Engine, dedup: &str, now: u64) -> Admission {
    put(s, by, IngressKind::Human, dedup, now)
}

fn is_direct(a: &Admission) -> bool {
    matches!(a, Admission::Direct { .. })
}

/// The engine takes its items and applies them (confirms each).
fn claimed(s: &mut FlagStore, engine: Engine, now: u64) -> Vec<String> {
    let items = s.claim(engine, now, 100).unwrap();
    for e in &items {
        s.ack(engine, e.seq).unwrap();
    }
    items.into_iter().map(|e| e.dedup).collect()
}

#[test]
fn what_comes_to_the_gateway_waits_for_the_entry_and_the_entry_keeps_the_order() {
    let mut s = served();
    assert!(is_direct(&human(&mut s, Engine::New, "door:1", 1)));
    assert!(matches!(
        human(&mut s, Engine::Gateway, "tg:1", 2),
        Admission::Journaled {
            owner: Some(Engine::New),
            duplicate: false,
            ..
        }
    ));
    // While it waits, the entry's own door journals too.
    assert!(!is_direct(&human(&mut s, Engine::New, "door:2", 3)));
    assert!(claimed(&mut s, Engine::Gateway, 4).is_empty());
    assert_eq!(claimed(&mut s, Engine::New, 4), ["tg:1", "door:2"]);
    assert!(is_direct(&human(&mut s, Engine::New, "door:3", 5)));
}

#[test]
fn an_item_the_owner_took_is_its_own_when_its_entry_point_retries_it() {
    let mut s = served();
    put(&mut s, Engine::Gateway, IngressKind::Return, "instr:1", 2);
    assert_eq!(claimed(&mut s, Engine::New, 3), ["instr:1"]);
    assert!(is_direct(&put(
        &mut s,
        Engine::New,
        IngressKind::Return,
        "instr:1",
        4
    )));
    // For anybody else it was given already.
    assert!(matches!(
        put(&mut s, Engine::Gateway, IngressKind::Return, "instr:1", 5),
        Admission::Journaled {
            duplicate: true,
            ..
        }
    ));
}

#[test]
fn assign_names_the_owner_of_a_new_conversation_only() {
    let mut s = FlagStore::memory().unwrap();
    let k = ConversationKey::new("app");
    assert_eq!(s.owner(&k).unwrap(), Owner::NOBODY);
    for now in [1, 2] {
        let owner = s.assign(&k, Engine::New, now).unwrap();
        assert_eq!(owner.engine, Some(Engine::New));
    }
    assert!(matches!(
        s.assign(&k, Engine::Gateway, 3),
        Err(FlagError::Conflict(_))
    ));
    // Something waits there already: it is no new one.
    human(&mut s, Engine::New, "web:x", 4);
    assert!(matches!(
        s.assign(&key(), Engine::New, 5),
        Err(FlagError::Conflict(_))
    ));
    // Another spelling of a topic's key is no other topic.
    for other in ["100:08", "+100:8", "#100:8"] {
        let refused = s.assign(&ConversationKey::new(other), Engine::New, 6);
        assert!(matches!(refused, Err(FlagError::Unaccepted(..))), "{other}");
    }
}

#[test]
fn compaction_keeps_what_the_owner_has_not_taken() {
    let mut s = served();
    human(&mut s, Engine::Gateway, "a", 1);
    human(&mut s, Engine::Gateway, "b", 2);
    let taken = s.claim(Engine::New, 3, 1).unwrap();
    // Claimed but not applied yet: kept (cross-check item 3).
    assert_eq!(s.compact(1_000, 10).unwrap(), 0);
    s.ack(Engine::New, taken[0].seq).unwrap();
    assert_eq!(s.compact(1_000, 10).unwrap(), 1);
    assert_eq!(s.journal(&key()).unwrap().len(), 1);
}

#[test]
fn a_crash_between_reservation_and_effect_loses_nothing() {
    let mut s = served();
    human(&mut s, Engine::Gateway, "web:1", 1);
    put(&mut s, Engine::Gateway, IngressKind::Return, "ret:1", 1);
    put(&mut s, Engine::Gateway, IngressKind::Control, "ctl:stop", 1);
    // The entry reserves all three and crashes before applying them.
    assert_eq!(s.claim(Engine::New, 2, 10).unwrap().len(), 3);
    assert!(s.claim(Engine::New, 3, 10).unwrap().is_empty());
    let again = s.unapplied(Engine::New).unwrap();
    let dedups: Vec<_> = again.iter().map(|e| e.dedup.as_str()).collect();
    assert_eq!(dedups, ["web:1", "ret:1", "ctl:stop"]);
    for e in &again {
        s.ack(Engine::New, e.seq).unwrap();
    }
    assert!(s.unapplied(Engine::New).unwrap().is_empty());
}

/// Review r3 point 4: nothing is admitted directly while an earlier item of
/// the conversation is taken and not yet applied (it would overtake it).
#[test]
fn a_direct_item_never_overtakes_an_unapplied_one() {
    let mut s = served();
    human(&mut s, Engine::Gateway, "tg:1", 2);
    let taken = s.claim(Engine::New, 4, 10).unwrap();
    assert_eq!(taken.len(), 1);
    // Taken, not applied: the next item waits behind it in the journal.
    assert!(!is_direct(&human(&mut s, Engine::New, "door:2", 5)));
    assert!(s.try_direct(&key(), Engine::New, 5).unwrap().is_none());
    s.ack(Engine::New, taken[0].seq).unwrap();
    assert_eq!(claimed(&mut s, Engine::New, 6), ["door:2"]);
    assert!(is_direct(&human(&mut s, Engine::New, "door:3", 7)));
}

/// Review r4 point 2: a transport redelivery of an item that waits in the
/// journal (taken, not applied) keeps its place; once applied, its own
/// engine's entry point may accept the redelivery (its effect key decides).
#[test]
fn a_redelivered_item_keeps_its_journal_position_until_applied() {
    let mut s = served();
    human(&mut s, Engine::Gateway, "web:goal-a", 2);
    human(&mut s, Engine::New, "door:2", 3);
    let taken = s.claim(Engine::New, 5, 10).unwrap();
    assert_eq!(taken.len(), 2);
    // Goal A is still pending: the door is given item 2 again.
    assert!(matches!(
        human(&mut s, Engine::New, "door:2", 6),
        Admission::Journaled {
            duplicate: true,
            ..
        }
    ));
    for e in &taken {
        s.ack(Engine::New, e.seq).unwrap();
    }
    assert!(is_direct(&human(&mut s, Engine::New, "door:2", 7)));
}
