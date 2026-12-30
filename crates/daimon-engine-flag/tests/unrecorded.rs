//! Who owns a conversation without a record: the old engine where it runs,
//! nobody where it is switched off.

use daimon_engine_flag::{
    Admission, ConversationKey, Engine, EntryPoint, FlagError, FlagStore, IngressKind, Owner,
};
use rusqlite::Connection;
use serde_json::json;

fn say(s: &mut FlagStore, key: &ConversationKey, to: Engine, dedup: &str) -> Admission {
    let text = json!({"text": "words"});
    s.admit(
        key,
        to,
        EntryPoint::Telegram,
        IngressKind::Human,
        dedup,
        &text,
        1,
    )
    .unwrap()
}

fn off() -> (FlagStore, ConversationKey) {
    let s = FlagStore::memory().unwrap();
    s.old_engine_off(true).unwrap();
    (s, ConversationKey::topic(100, 7))
}

#[test]
fn where_the_old_engine_is_off_one_without_a_record_is_nobodys() {
    let (mut s, key) = off();
    assert_eq!(s.owner(&key).unwrap(), Owner::NOBODY);
    assert_eq!(
        serde_json::to_value(s.owner(&key).unwrap()).unwrap()["engine"],
        json!(null)
    );
    // Neither engine is given anything of it: it waits.
    assert!(s.try_direct(&key, Engine::Old, 1).unwrap().is_none());
    assert!(s.try_direct(&key, Engine::New, 1).unwrap().is_none());
    for producer in [Engine::Old, Engine::New] {
        assert!(s.bridge_reserve(&key, producer, 0, 1).unwrap().is_none());
    }
    for (engine, dedup) in [(Engine::Old, "tg:1"), (Engine::New, "tg:2")] {
        assert!(matches!(
            say(&mut s, &key, engine, dedup),
            Admission::Journaled { owner: None, .. }
        ));
    }
    for engine in [Engine::Old, Engine::New] {
        assert!(s.claim(engine, 2, 10).unwrap().is_empty());
        let of_it = s.claim_conversation(engine, &key, 2, 10).unwrap();
        assert!(of_it.is_empty(), "{engine}");
    }
    assert!(matches!(
        s.begin(&key, Engine::Old, 2, 100),
        Err(FlagError::NotOwner(_, Engine::Old))
    ));
    // Whoever moves it still sees what waits, and it moves with it.
    s.may_move(std::slice::from_ref(&key), 50).unwrap();
    assert!(s.begin_by_message(&key, 3, 100).unwrap().is_some());
}

#[test]
fn a_stop_still_reaches_what_the_old_engine_left_running() {
    let (mut s, key) = off();
    let stop = |s: &mut FlagStore, dedup: &str| {
        let entry = EntryPoint::Telegram;
        s.stop_admit(&key, Engine::Old, entry, dedup, &json!({}), 1)
            .unwrap()
            .1
    };
    let Admission::Direct { id, .. } = stop(&mut s, "tg:1") else {
        panic!("it may have something to stop");
    };
    s.release_direct(id).unwrap();
    // Never before what waits.
    say(&mut s, &key, Engine::Old, "tg:2");
    assert!(matches!(
        stop(&mut s, "tg:3"),
        Admission::Journaled { owner: None, .. }
    ));
}

#[test]
fn where_the_old_engine_runs_nothing_changes() {
    let (mut s, key) = off();
    say(&mut s, &key, Engine::Old, "tg:1");
    // Switched on again: what waited is the old engine's, as before.
    s.old_engine_off(false).unwrap();
    assert_eq!(s.owner(&key).unwrap(), Owner::DEFAULT);
    let taken = s.claim(Engine::Old, 2, 10).unwrap();
    assert_eq!(taken.len(), 1);
    s.ack(Engine::Old, taken[0].seq).unwrap();
    assert!(s.try_direct(&key, Engine::Old, 3).unwrap().is_some());
    // And a store that never had the mark.
    let mut never = FlagStore::memory().unwrap();
    assert_eq!(never.owner(&key).unwrap(), Owner::DEFAULT);
    assert!(matches!(
        say(&mut never, &key, Engine::Old, "tg:1"),
        Admission::Direct { .. }
    ));
}

#[test]
fn a_record_says_who_owns_it_whatever_the_mark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut s = FlagStore::open(&path).unwrap();
    let [old, new] = [7, 8].map(|t| ConversationKey::topic(100, t));
    // As a store already has it.
    Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO owners(conversation, engine, revision, position, changed_at)
             VALUES(?1, 'old', 2, 0, 1), (?2, 'new', 1, 0, 1)",
            [old.as_str(), new.as_str()],
        )
        .unwrap();
    for mark in [false, true] {
        s.old_engine_off(mark).unwrap();
        let said = [&old, &new].map(|k| s.owner(k).unwrap());
        assert_eq!(
            said.map(|o| (o.engine, o.revision)),
            [(Some(Engine::Old), 2), (Some(Engine::New), 1)]
        );
        assert_eq!(s.owners().unwrap().len(), 2);
    }
    assert!(s.try_direct(&old, Engine::Old, 3).unwrap().is_some());
}
