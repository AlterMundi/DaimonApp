//! The numbers of the Topics that no Telegram gives.

use daimon_engine_flag::{ConversationKey, Engine, FlagStore};

#[test]
fn one_number_for_each_topic_whoever_asks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let mut entry = FlagStore::open(&path).unwrap();
    // Nobody said which are taken: none is given.
    assert_eq!(entry.local_topic(1, "a", None).unwrap(), None);
    entry.local_topics_until(1, 4).unwrap();
    assert_eq!(entry.local_topic(1, "a", None).unwrap(), Some(5));
    // Asked again, as after a crash, it is that one.
    assert_eq!(entry.local_topic(1, "a", None).unwrap(), Some(5));
    let mut gateway = FlagStore::open(&path).unwrap();
    assert_eq!(gateway.local_topic(1, "b", Some(4)).unwrap(), Some(6));
    // What is known never goes back, and one that has an owner is taken.
    gateway.local_topics_until(1, 2).unwrap();
    entry
        .assign(&ConversationKey::topic(1, 9), Engine::New, 1)
        .unwrap();
    entry
        .assign(&ConversationKey::topic(12, 30), Engine::New, 1)
        .unwrap();
    assert_eq!(entry.local_topic(1, "c", None).unwrap(), Some(10));
    assert_eq!(gateway.local_topic(1, "d", Some(20)).unwrap(), Some(21));
}
