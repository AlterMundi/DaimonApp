use std::sync::Mutex;

use daimon_core::model::{Author, ConsultScope, ConsultationState, Visibility};
use daimon_engine_flag::{Engine, FlagStore, Obligation, writer_lock};

use super::*;

fn holding(kind: HoldKind) -> Holding {
    Holding {
        kind,
        since: Timestamp(1_000),
        lifts: "It goes on after a person's message there.".into(),
        person: kind == HoldKind::Stop,
        waiting: 3,
    }
}

fn by(by: Holding, now_named: Option<&str>) -> HoldingSeen {
    HoldingSeen::Held {
        by,
        now_named: now_named.map(String::from),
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
    let asks = |name: &str| seen(&flag, &ConversationId::new(name), None);
    assert_eq!(asks("Beta"), HoldingSeen::Nothing);
    let held = holding(HoldKind::LoopBrake);
    let mut said = row(held.clone());
    flag.with(|s| s.say_hold(&key, Some(&said)).unwrap());
    for name in ["Beta", "#beta", "100:9"] {
        assert_eq!(asks(name), by(held.clone(), None));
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

/// A request that was sent is of whoever took it, whatever is called so later
/// and also where nothing is; until somebody does, of the one of its name.
#[test]
fn what_is_told_of_a_request_follows_whoever_took_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let flag = Flag(Mutex::new(FlagStore::open(&path).unwrap()));
    let [alpha, beta, gamma] = ["100:1", "100:9", "100:10"].map(ConversationKey::new);
    flag.with(|s| {
        for (key, name) in [(&alpha, "Alpha"), (&beta, "Beta"), (&gamma, "Gamma")] {
            s.assign(key, Engine::New, 1).unwrap();
            s.register_entry(key, name, 1).unwrap();
        }
    });
    let store = std::fs::canonicalize(&path).unwrap();
    let locks = [&beta, &gamma].map(|k| std::fs::File::create(writer_lock(&store, k)).unwrap());
    for lock in &locks {
        lock.try_lock().unwrap();
    }
    let waits = |waiting| Holding {
        waiting,
        ..holding(HoldKind::LoopBrake)
    };
    flag.with(|s| s.say_hold(&beta, Some(&row(waits(1)))).unwrap());
    flag.with(|s| s.say_hold(&gamma, Some(&row(waits(0)))).unwrap());
    let sent: Consultation = serde_json::from_value(serde_json::json!({
        "id": "c-1", "from": "100:1", "to": "Beta", "original": null,
        "effective_author": Author::Core, "return_to": "100:1",
        "visibility": Visibility::Shared, "scope": ConsultScope::Conversation,
        "question": "ready?", "request": "o-1", "state": ConsultationState::Open,
        "deadline": 9,
    }))
    .unwrap();
    let told = || seen(&flag, &sent.to, Some(&sent));
    assert_eq!(told(), by(waits(1), None), "nobody took it yet");
    let taken = Obligation {
        id: "taken".into(),
        requester: alpha,
        executor: beta.clone(),
        instruction: "i".into(),
        author: serde_json::json!({"kind": "session_request", "consultation": "c-1"}),
        state: "open".into(),
        epoch: String::new(),
    };
    flag.with(|s| s.register_obligation(&taken, 2).unwrap());
    assert_eq!(told(), by(waits(1), None));
    flag.with(|s| s.rename_conversation(&beta, "#Garden").unwrap());
    assert_eq!(
        told(),
        by(waits(1), Some("Garden")),
        "nothing has that name"
    );
    flag.with(|s| s.rename_conversation(&gamma, "Beta").unwrap());
    assert_eq!(told(), by(waits(1), Some("Garden")), "another has it");
    assert_eq!(seen(&flag, &sent.to, None), by(waits(0), None));
    flag.with(|s| s.say_hold(&beta, None).unwrap());
    assert_eq!(told(), HoldingSeen::Nothing);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("ALTER TABLE obligations RENAME TO away")
        .unwrap();
    assert_eq!(told(), HoldingSeen::NotKnown);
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
    let mut cut = of("100:6", "Cut", HoldKind::LoopBrake, true);
    cut.said.person = true;
    let rows = [
        cut,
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
        [line("Cut", "by the loop brake"), line("Stop", "by a Stop")]
    );
    assert_eq!(
        all.ours,
        [
            line("Brake", "by the loop brake"),
            line("Failed", "for failed turns"),
            "- #Gone: whether it is held is not known now.".into()
        ]
    );
}
