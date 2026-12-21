use super::*;

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

/// The two tables of the Gateway's store the writer reads and writes, as
/// the old engine creates them (`src/store/integrator_stream.rs`).
fn store(dir: &Path, session: bool) -> PathBuf {
    let path = dir.join("telegram.sqlite3");
    let conn = ok(Connection::open(&path));
    ok(conn.execute_batch(
        "CREATE TABLE sessions(id INTEGER PRIMARY KEY, chat_id INTEGER NOT NULL, thread_id INTEGER);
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
         INSERT INTO sessions(id,chat_id,thread_id) VALUES(3,-1001,7);",
    ));
    if session {
        ok(conn.execute(
            "INSERT INTO sessions(id,chat_id,thread_id) VALUES(5,-1001,8)",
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
        row("status", "o-e0000000001:accepted", 11),
    ];
    assert_eq!(ok(w.write(&rows)), Some(2));
    // Known: nothing is written again; a new writer (a restart) is ignored.
    assert_eq!(ok(w.write(&rows)), Some(0));
    let mut again = ok(Writer::new(&path, "100", "-1001:8"));
    let more = [rows.clone(), vec![row("reply", "d-e0000000002", 12)]].concat();
    assert_eq!(ok(again.write(&more)), Some(1));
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
            (100, 5, "original", "o-e0000000001"),
            (100, 5, "status", "o-e0000000001:accepted"),
            (100, 5, "reply", "d-e0000000002"),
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
        "INSERT INTO sessions(id,chat_id,thread_id) VALUES(9,-1001,8)",
        [],
    ));
    assert_eq!(ok(w.write(&rows)), Some(1));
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
