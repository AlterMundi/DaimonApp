use super::*;

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

/// The tables of the Gateway's store the writer reads and writes, as the
/// old engine creates them (`src/store/integrator_stream.rs`); the paired
/// human 100 is allowed, 200 is not.
fn store(dir: &Path, session: bool) -> PathBuf {
    let path = dir.join("telegram.sqlite3");
    let conn = ok(Connection::open(&path));
    ok(conn.execute_batch(
        "CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY, allowed INTEGER NOT NULL);
         INSERT INTO users VALUES(100,1),(200,0),(300,1);
         CREATE TABLE sessions(id INTEGER PRIMARY KEY, chat_id INTEGER NOT NULL, thread_id INTEGER,
            creator_user_id INTEGER);
         CREATE TABLE integrator_stream(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            human_id INTEGER NOT NULL,
            session_id INTEGER,
            kind TEXT NOT NULL CHECK(kind IN ('original','reply','status')),
            source TEXT NOT NULL,
            source_key TEXT NOT NULL,
            at TEXT NOT NULL,
            text TEXT,
            doc TEXT,
            UNIQUE(source,source_key,kind));
         INSERT INTO sessions(id,chat_id,thread_id,creator_user_id) VALUES(3,-1001,7,100);",
    ));
    if session {
        ok(conn.execute(
            "INSERT INTO sessions(id,chat_id,thread_id,creator_user_id) VALUES(5,-1001,8,100)",
            [],
        ));
    }
    path
}

fn row(kind: &'static str, key: &str, at: u64) -> Row {
    Row {
        kind,
        source: "core_originals",
        key: key.into(),
        at,
        text: Some("hola".into()),
        doc: json!({"input_id": key}),
    }
}

#[test]
fn only_ids_this_core_made_are_its_own() {
    assert!(made_here("o-e0000000012", "e"));
    assert!(made_here("t-e0000000001", "e"));
    // Translated by a handover from the old engine, or another space.
    for id in [
        "o-tg42",
        "d-pub7-0",
        "t-previous-o-tg42",
        "o-ret-x",
        "o-o0000000001",
        "o-e12",
        "",
    ] {
        assert!(!made_here(id, "e"), "{id}");
    }
}

#[test]
fn times_are_written_as_the_old_triggers_write_them() {
    assert_eq!(stamp(1_796_378_400_123), "2026-12-04T10:00:00.123Z");
    assert_eq!(stamp(0), "1970-01-01T00:00:00.000Z");
}

#[test]
fn rows_go_to_the_session_of_the_key_once_and_in_order() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    let rows = vec![
        row("original", "o-e0000000001", 10),
        row("status", "o-e0000000001:accepted:t-e0000000001", 11),
    ];
    assert_eq!(ok(w.write(&rows)).map(|d| d.new), Some(2));
    // Known: nothing is written again; a new writer (a restart) finds the
    // same rows there, a replay.
    assert_eq!(ok(w.write(&rows)), Some(Written::default()));
    let mut again = ok(Writer::new(&path, "100", "-1001:8"));
    let more = [rows.clone(), vec![row("reply", "d-e0000000002", 12)]].concat();
    assert_eq!(
        ok(again.write(&more)),
        Some(Written {
            new: 1,
            replayed: 2,
            conflicting: 0
        })
    );
    let conn = ok(Connection::open(&path));
    let got: Vec<(i64, i64, String, String, String)> = ok(ok(conn.prepare(
        "SELECT human_id,session_id,kind,source_key,at FROM integrator_stream ORDER BY seq",
    ))
    .query_map([], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
    })
    .and_then(Iterator::collect));
    assert_eq!(
        got.iter()
            .map(|g| (g.0, g.1, g.2.as_str(), g.3.as_str()))
            .collect::<Vec<_>>(),
        [
            (100, 5, "original", "100/-1001:8/o-e0000000001"),
            (
                100,
                5,
                "status",
                "100/-1001:8/o-e0000000001:accepted:t-e0000000001"
            ),
            (100, 5, "reply", "100/-1001:8/d-e0000000002"),
        ]
    );
    assert_eq!(got[0].4, "1970-01-01T00:00:00.010Z");
}

#[test]
fn without_a_session_of_the_key_nothing_is_written_until_there_is_one() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), false);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    let rows = vec![row("original", "o-e0000000001", 10)];
    assert_eq!(ok(w.write(&rows)), None);
    let conn = ok(Connection::open(&path));
    ok(conn.execute(
        "INSERT INTO sessions(id,chat_id,thread_id,creator_user_id) VALUES(9,-1001,8,100)",
        [],
    ));
    assert_eq!(ok(w.write(&rows)).map(|d| d.new), Some(1));
    let session: i64 =
        ok(conn.query_row("SELECT session_id FROM integrator_stream", [], |r| r.get(0)));
    assert_eq!(session, 9);
}

#[test]
fn the_gateway_store_is_never_created_and_a_bad_key_is_refused() {
    let dir = ok(tempfile::tempdir());
    let path = dir.path().join("absent.sqlite3");
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    assert!(w.write(&[row("original", "o-e0000000001", 1)]).is_err());
    assert!(!path.exists());
    assert!(Writer::new(&path, "someone", "-1001:8").is_err());
    assert!(Writer::new(&path, "100", "general").is_err());
}

fn keys(path: &Path) -> Vec<(i64, String)> {
    let conn = ok(Connection::open(path));
    ok(
        ok(conn.prepare("SELECT session_id,source_key FROM integrator_stream ORDER BY seq"))
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .and_then(Iterator::collect),
    )
}

/// Review of #1849, finding 1: two cores both count from 1, so two topics'
/// first originals are both `o-e0000000001`. Each topic keeps its own row,
/// across a restart of either.
#[test]
fn two_conversations_with_the_same_local_ids_each_keep_their_rows() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let rows = vec![row("original", "o-e0000000001", 10)];
    let mut seven = ok(Writer::new(&path, "100", "-1001:7"));
    let mut eight = ok(Writer::new(&path, "100", "-1001:8"));
    assert_eq!(ok(seven.write(&rows)).map(|d| d.new), Some(1));
    assert_eq!(ok(eight.write(&rows)).map(|d| d.new), Some(1));
    for again in ["-1001:7", "-1001:8"] {
        let mut w = ok(Writer::new(&path, "100", again));
        assert_eq!(ok(w.write(&rows)).map(|d| d.replayed), Some(1));
    }
    assert_eq!(
        keys(&path),
        [
            (3, "100/-1001:7/o-e0000000001".to_string()),
            (5, "100/-1001:8/o-e0000000001".to_string())
        ]
    );
}

/// A key holding other content is a conflict: told, not taken as written,
/// and never overwritten.
#[test]
fn a_key_holding_other_content_is_a_conflict_not_a_replay() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    assert_eq!(
        ok(w.write(&[row("original", "o-e0000000001", 10)])).map(|d| d.new),
        Some(1)
    );
    // Another core of the same conversation (a store started again) counts
    // from 1 too.
    let mut other = ok(Writer::new(&path, "100", "-1001:8"));
    let mut changed = row("original", "o-e0000000001", 20);
    changed.text = Some("otra cosa".into());
    let done = ok(other.write(&[changed.clone()]));
    assert_eq!(
        done,
        Some(Written {
            new: 0,
            replayed: 0,
            conflicting: 1
        })
    );
    assert!(!other.written.contains(&changed.id()));
    let conn = ok(Connection::open(&path));
    let text: String = ok(conn.query_row("SELECT text FROM integrator_stream", [], |r| r.get(0)));
    assert_eq!(text, "hola");
}

/// Review of #1849, finding 2: the session is the paired human's binding of
/// the topic, as the dashboard shows it. A session of the same topic that
/// another human created, or of a human no longer allowed, gets nothing.
#[test]
fn only_the_paired_humans_allowed_binding_gets_rows() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), false);
    let conn = ok(Connection::open(&path));
    ok(conn.execute(
        "INSERT INTO sessions(id,chat_id,thread_id,creator_user_id) VALUES(6,-1001,8,300)",
        [],
    ));
    let rows = vec![row("original", "o-e0000000001", 10)];
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    assert_eq!(ok(w.write(&rows)), None, "another human's session");
    let mut refused = ok(Writer::new(&path, "200", "-1001:7"));
    ok(conn.execute("UPDATE sessions SET creator_user_id=200 WHERE id=3", []));
    assert_eq!(ok(refused.write(&rows)), None, "a human not allowed");
    assert!(keys(&path).is_empty());
    ok(conn.execute(
        "INSERT INTO sessions(id,chat_id,thread_id,creator_user_id) VALUES(9,-1001,8,100)",
        [],
    ));
    assert_eq!(ok(w.write(&rows)).map(|d| d.new), Some(1));
    assert_eq!(keys(&path), [(9, "100/-1001:8/o-e0000000001".to_string())]);
}

#[test]
fn only_a_delivery_for_everyone_or_the_paired_human_is_shown() {
    use daimon_core::ids::{ConversationId, HumanId};
    assert!(visible_to(&Audience::Everyone, "100"));
    assert!(visible_to(
        &Audience::Human {
            id: HumanId::new("100")
        },
        "100"
    ));
    assert!(!visible_to(
        &Audience::Human {
            id: HumanId::new("200")
        },
        "100"
    ));
    assert!(!visible_to(
        &Audience::Conversation {
            id: ConversationId::new("-1001:8")
        },
        "100"
    ));
}

// ---- review of #1849, round 2 ----------------------------------------

use daimon_core::model::DeliveryState;

fn observed(deliveries: Vec<daimon_core::model::Delivery>) -> Observation {
    Observation {
        conversations: Vec::new(),
        originals: Vec::new(),
        turns: Vec::new(),
        deliveries,
        consultations: Vec::new(),
        goals: Vec::new(),
        holds: Vec::new(),
        topics: Vec::new(),
        reserved_attachment_bytes: 0,
    }
}

fn answer(
    covers: &[&str],
    state: daimon_core::model::DeliveryState,
) -> daimon_core::model::Delivery {
    use daimon_core::ids::{DeliveryId, OriginalId, TurnId};
    daimon_core::model::Delivery {
        id: DeliveryId::new("d-e0000000006"),
        conversation: None,
        turn: Some(TurnId::new("t-e0000000002")),
        covers: covers.iter().map(|c| OriginalId::new(*c)).collect(),
        destination: daimon_core::model::ReturnAddress {
            surface: Surface::Telegram,
            conversation: "-1001:8".into(),
            message: Some("1".into()),
        },
        audience: Audience::Everyone,
        part: 0,
        parts: 1,
        kind: DeliveryKind::Answer,
        text: "World".into(),
        file: None,
        state,
        created_at: Timestamp(10),
        late: None,
        said: None,
    }
}

fn published() -> DeliveryState {
    DeliveryState::Published {
        message: Some("7".into()),
        at: Timestamp(12),
    }
}

/// Round 2, finding 3: a steer acknowledged after the answer was written
/// makes the answer cover one more original. A restart writes the history
/// again: a replay, never a conflict, and the answer stays one reply.
#[test]
fn an_answer_whose_coverage_grows_is_replayed_not_a_conflict() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let now = Timestamp(20);
    let first = rows(
        &observed(vec![answer(&["o-e0000000001"], published())]),
        "-1001:8",
        "e",
        "100",
        now,
    );
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    assert_eq!(ok(w.write(&first)).map(|d| d.new), Some(1));
    let grown = rows(
        &observed(vec![answer(
            &["o-e0000000001", "o-e0000000004"],
            published(),
        )]),
        "-1001:8",
        "e",
        "100",
        now,
    );
    assert_eq!(ok(w.write(&grown)).map(|d| d.new), Some(0));
    let mut again = ok(Writer::new(&path, "100", "-1001:8"));
    assert_eq!(
        ok(again.write(&grown)),
        Some(Written {
            new: 0,
            replayed: 1,
            conflicting: 0
        })
    );
    assert_eq!(keys(&path).len(), 1);
}

/// Round 2, finding 2: only what Telegram acknowledged (or the human
/// settled as seen) is a reply in the app.
#[test]
fn only_an_acknowledged_reply_is_written() {
    use daimon_core::model::ResolveAction;
    let now = Timestamp(20);
    let shown = |state: DeliveryState| {
        rows(
            &observed(vec![answer(&["o-e0000000001"], state)]),
            "-1001:8",
            "e",
            "100",
            now,
        )
        .iter()
        .filter(|r| r.kind == "reply")
        .count()
    };
    assert_eq!(shown(DeliveryState::Pending), 0, "pending");
    assert_eq!(
        shown(DeliveryState::Sending {
            since: Timestamp(11)
        }),
        0,
        "sending"
    );
    assert_eq!(
        shown(DeliveryState::Uncertain {
            since: Timestamp(11),
            revision: 1
        }),
        0,
        "uncertain"
    );
    assert_eq!(
        shown(DeliveryState::Resolved {
            action: ResolveAction::Dismissed
        }),
        0,
        "dismissed"
    );
    assert_eq!(shown(published()), 1, "acknowledged");
    assert_eq!(
        shown(DeliveryState::Resolved {
            action: ResolveAction::Settled
        }),
        1,
        "settled as seen"
    );
}

// ---- where the stream starts ------------------------------------------

/// What was acknowledged before the switch is not written; what was not, its
/// turn's other parts and what comes after are, also when it is settled by a
/// person under its earlier date.
#[test]
fn the_stream_starts_at_the_switch_with_what_was_open() {
    use daimon_core::ids::{DeliveryId, TurnId};
    use daimon_core::model::ResolveAction;
    let part = |id: &str, turn: &str, state: DeliveryState| daimon_core::model::Delivery {
        id: DeliveryId::new(id),
        turn: Some(TurnId::new(turn)),
        ..answer(&["o-e0000000001"], state)
    };
    let (old, sent, waits, next) = (
        "d-e0000000001",
        "d-e0000000002",
        "d-e0000000003",
        "d-e0000000004",
    );
    let before = observed(vec![
        part(old, "t-e0000000001", published()),
        part(sent, "t-e0000000002", published()),
        part(waits, "t-e0000000002", DeliveryState::Pending),
    ]);
    let start = Start::at(&before, Timestamp(20));
    assert_eq!(start.open, [sent, waits].map(String::from).into());
    let settled = DeliveryState::Resolved {
        action: ResolveAction::Settled,
    };
    let later = DeliveryState::Published {
        message: None,
        at: Timestamp(20),
    };
    let mut after = observed(vec![
        part(old, "t-e0000000001", published()),
        part(sent, "t-e0000000002", published()),
        part(waits, "t-e0000000002", settled),
        part(next, "t-e0000000003", later),
    ]);
    start.keep(&mut after);
    let told: Vec<_> = after.deliveries.iter().map(|d| d.id.0.as_str()).collect();
    assert_eq!(told, [sent, waits, next]);
}

/// The first start decides; a later one, or one after a time without the
/// stream, reads it. One that cannot be read is told, never decided again.
#[test]
fn the_start_is_decided_once() {
    let dir = ok(tempfile::tempdir());
    let core = ok(Core::open(
        ok(daimon_core::Store::memory()),
        daimon_core::CoreConfig::default(),
        Timestamp(5),
    ));
    let first = ok(Start::of(dir.path(), &core, Timestamp(7)));
    assert_eq!((first.from, first.open.len()), (7, 0));
    assert_eq!(ok(Start::of(dir.path(), &core, Timestamp(9))), first);
    ok(std::fs::write(dir.path().join("app-stream.json"), "{"));
    assert!(Start::of(dir.path(), &core, Timestamp(9)).is_err());
}
