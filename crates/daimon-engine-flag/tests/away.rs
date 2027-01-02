//! What the person puts away and brings back.

#![allow(clippy::unwrap_used)]

use daimon_engine_flag::{ConversationKey, FlagStore};

fn said(s: &FlagStore) -> Vec<(String, bool, u64, String)> {
    let all = s.all_put_away().unwrap().into_iter();
    all.map(|p| (p.conversation.as_str().to_owned(), p.away, p.at, p.who))
        .collect()
}

#[test]
fn the_last_that_was_said_stands_and_no_conversation_is_made_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let s = FlagStore::open(&path).unwrap();
    // one that sleeps, which this store knows nothing of
    let key = ConversationKey::topic(100, 8);
    assert_eq!(said(&s), []);
    s.put_away(&key, true, "phone", 10).unwrap();
    s.put_away(&key, true, "computer", 20).unwrap();
    let row = |away, at, who: &str| vec![("100:8".to_owned(), away, at, who.to_owned())];
    assert_eq!(said(&s), row(true, 20, "computer"));
    s.put_away(&key, false, "computer", 30).unwrap();
    // one that is told late, as by who moves what was said before, changes nothing
    s.put_away(&key, true, "earlier engine", 25).unwrap();
    let reads = FlagStore::read_only(&path).unwrap();
    assert_eq!(said(&reads), row(false, 30, "computer"));
    let made = "SELECT count(*) FROM conversations";
    let made = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row(made, [], |r| r.get::<_, i64>(0));
    assert_eq!(made.unwrap(), 0);
}

#[test]
fn a_store_of_an_earlier_release_has_none_and_is_read_all_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    drop(FlagStore::open(&path).unwrap());
    let earlier = rusqlite::Connection::open(&path).unwrap();
    earlier.execute_batch("DROP TABLE put_away").unwrap();
    assert_eq!(said(&FlagStore::read_only(&path).unwrap()), []);
}
