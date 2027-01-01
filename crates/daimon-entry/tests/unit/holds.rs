use std::sync::Mutex;

use daimon_engine_flag::{Engine, FlagStore, writer_lock};

use super::*;

fn holding(kind: HoldKind) -> Holding {
    Holding {
        kind,
        since: Timestamp(1_000),
        lifts: "It goes on after a person's message there.".into(),
        waiting: 3,
    }
}

#[test]
fn what_is_written_is_read_back() {
    for kind in [HoldKind::Stop, HoldKind::LoopBrake, HoldKind::FailedTurns] {
        assert_eq!(read(&row(holding(kind))), Some(holding(kind)));
    }
}

/// What cannot be read, or nobody stands behind, is not known: never that
/// nothing holds it.
#[test]
fn what_is_not_known_is_never_told_as_free() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let flag = Flag(Mutex::new(FlagStore::open(&path).unwrap()));
    let key = ConversationKey::new("100:9");
    flag.with(|s| {
        s.assign(&key, Engine::New, 1).unwrap();
        s.register_entry(&key, "Beta", 1).unwrap();
    });
    let store = std::fs::canonicalize(&path).unwrap();
    let lock = std::fs::File::create(writer_lock(&store, &key)).unwrap();
    lock.try_lock().unwrap();
    let asks = |name: &str| seen(&flag, &ConversationId::new(name));
    assert_eq!(asks("Beta"), HoldingSeen::Nothing);
    let held = holding(HoldKind::LoopBrake);
    let mut said = row(held.clone());
    flag.with(|s| s.say_hold(&key, Some(&said)).unwrap());
    for name in ["Beta", "#beta", "100:9"] {
        assert_eq!(asks(name), HoldingSeen::Held(held.clone()));
    }
    assert_eq!(asks("Gamma"), HoldingSeen::Nothing);
    // A kind of a later release, then an entry that ended.
    said.kind = "later".into();
    flag.with(|s| s.say_hold(&key, Some(&said)).unwrap());
    assert_eq!(asks("Beta"), HoldingSeen::NotKnown);
    flag.with(|s| s.say_hold(&key, Some(&row(held))).unwrap());
    drop(lock);
    assert_eq!(asks("Beta"), HoldingSeen::NotKnown);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE holds").unwrap();
    assert_eq!(asks("Beta"), HoldingSeen::NotKnown);
}

/// Only what the person lifts waits for them; the one that lists is in its
/// own list already.
#[test]
fn the_general_lists_apart_what_needs_nothing_of_the_person() {
    let of = |id: &str, name: &str, kind, current| HoldRow {
        conversation: ConversationKey::new(id),
        name: name.into(),
        said: row(holding(kind)),
        current,
    };
    let rows = [
        of("100:1", "General", HoldKind::LoopBrake, true),
        of("100:2", "#Brake", HoldKind::LoopBrake, true),
        of("100:3", "Stop", HoldKind::Stop, true),
        of("100:4", "Failed", HoldKind::FailedTurns, true),
        of("100:5", "Gone", HoldKind::Stop, false),
    ];
    let all = listed(&rows, "100:1");
    let line = |name: &str, held: &str| {
        format!(
            "- #{name} is held {held} since 1970-01-01T00:00:01Z. Requests that wait there: 3. It goes on after a person's message there."
        )
    };
    assert_eq!(
        all.theirs,
        [
            line("Brake", "by the loop brake"),
            line("Stop", "by a Stop")
        ]
    );
    assert_eq!(
        all.ours,
        [
            line("Failed", "for failed turns"),
            "- #Gone: whether it is held is not known now.".into()
        ]
    );
}
