use super::{rows as rows_of, *};

/// As a being that is on Telegram has them.
fn rows(obs: &Observation, home: &str, space: &str, human: &str, now: Timestamp) -> Vec<Row> {
    rows_of(obs, home, space, human, now, false)
}

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

const STATUS: &str = "127.0.0.1:1";

fn home(id: &str) -> Home {
    ok(serde_json::from_value(
        json!({"id": id, "name": "A", "harness": "h"}),
    ))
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
         CREATE TABLE sessions(id INTEGER PRIMARY KEY, chat_id INTEGER NOT NULL, thread_id INTEGER, codex_thread_id TEXT,
            creator_user_id INTEGER, session_title TEXT);
         CREATE TABLE bot_state(key TEXT PRIMARY KEY, value TEXT NOT NULL);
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
        whole: None,
        doc: json!({"input_id": key}),
        only: Only::Always,
        batch: None,
    }
}

#[test]
fn only_ids_this_core_made_are_its_own() {
    assert!(made_here("o-e0000000012", "e"));
    assert!(made_here("t-e0000000001", "e"));
    // A counter that a handover continued needs more than the ten digits.
    assert!(made_here("o-e10000000000", "e"));
    assert!(made_here("o-e978035931744", "e"));
    // Translated by a handover from the old engine, or another space.
    for id in [
        "o-tg42",
        "d-pub7-0",
        "t-previous-o-tg42",
        "o-ret-x",
        "o-o0000000001",
        "o-e12",
        "o-e00000000012",
        "o-tg978035931744",
        "",
    ] {
        assert!(!made_here(id, "e"), "{id}");
    }
}

#[test]
fn an_ids_number_is_read_whole() {
    assert_eq!(number("o-e0000000012"), Some(12));
    assert_eq!(number("o-e978035931744"), Some(978_035_931_744));
    assert_eq!(number("d-pub7-0"), None);
    assert_eq!(number(""), None);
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
    let lacks = w.lacks.clone().unwrap_or_default();
    assert!(lacks.contains("no session"), "{lacks}");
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

/// The number, the kind, the local key and where the words are, of each row of
/// the being's order; and the same of the old table, which has no words' place.
type Order = Vec<(i64, String, String, Option<String>)>;

fn orders(path: &Path) -> (Order, Order) {
    let read = |path: &Path, sql: &str| {
        let conn = ok(Connection::open(path));
        let mut all = ok(conn.prepare(sql));
        let all = ok(all.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))));
        all.map(ok).collect()
    };
    let index = path.with_file_name(daimon_stream::FILE);
    // The index first: the table may get more in between, and never less.
    (
        read(
            &index,
            "SELECT seq, kind, key, core || '|' || doc || '|' || id || '|' || ifnull(part,'') FROM stream ORDER BY seq",
        ),
        read(
            path,
            "SELECT seq, kind, source_key, NULL FROM integrator_stream WHERE source LIKE 'core%' ORDER BY seq",
        ),
    )
}

/// Whether the order of the being is made. Who looks neither makes it nor waits for it.
fn made(path: &Path) -> bool {
    let read = OpenFlags::SQLITE_OPEN_READ_ONLY;
    Connection::open_with_flags(path.with_file_name(daimon_stream::FILE), read).is_ok_and(|c| {
        let sql = "SELECT count(*) FROM sqlite_schema WHERE name='being'";
        c.query_row(sql, [], |r| r.get(0)) == Ok(1)
    })
}

/// Waits until the order of the being has the rows of the table, no more and no
/// less, and gives the place of the words of each.
fn in_order(path: &Path) -> Vec<(i64, Option<String>)> {
    let bare = |all: &Order| -> Vec<_> {
        let bare = all.iter().map(|r| (r.0, r.1.clone(), r.2.clone()));
        bare.collect()
    };
    let end = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        if made(path) {
            let (index, table) = orders(path);
            if bare(&index) == bare(&table) {
                return index.into_iter().map(|r| (r.0, r.3)).collect();
            }
            assert!(std::time::Instant::now() < end, "{index:?} {table:?}");
        }
        assert!(std::time::Instant::now() < end, "there is none");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The order of the being has each row with the number it has in the table, and
/// where its words are in their place. What was written while it could not be,
/// or by a release that does not know it, comes as soon as it can, with nothing
/// new to write; and meanwhile nobody waits for it.
#[test]
fn the_order_of_the_being_follows_the_table() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let index = path.with_file_name(daimon_stream::FILE);
    let gateways = |key: &str| {
        let conn = ok(Connection::open(&path));
        let sql = "INSERT INTO integrator_stream(human_id,kind,source,source_key,at,doc) VALUES(100,'original','conversation_inputs',?1,'t','{}')";
        ok(conn.execute(sql, [key]));
    };
    let writer = || ok(Writer::new(&path, "100", "-1001:8"));
    let mut mail = row("original", "matrix:m1", 10);
    mail.batch = Some("o-e0000000001".into());
    let mut said = row("reply", "d-e0000000001", 12);
    said.source = "core_deliveries";
    let mut echo = row("reply", "matrix:p1", 12);
    echo.source = "core_deliveries";
    echo.doc["delivery"] = "m-p1".into();
    let state = row("status", "o-e0000000001:accepted:-", 11);

    gateways("web-1"); // a hole: it is not of this entry
    let mut w = writer().followed(&home("-1001:8"), "/c/core.sqlite".into(), STATUS);
    ok(w.write(&[mail.clone(), state]));
    let its = "-1001:8|original|o-e0000000001|m1";
    assert_eq!(in_order(&path), [(2, Some(its.into())), (3, None)]);
    // and what who reads them has to know of the conversation
    let known = || {
        let reader = daimon_stream::Reader::open(&index, "100");
        let all = reader.and_then(|r| r.conversations());
        ok(all.map_err(|e| e.to_string()))
    };
    let its = |native, name: &str| {
        vec![daimon_stream::Conversation {
            id: "-1001:8".into(),
            topic: Some(daimon_stream::topic(5, -1001, Some(8), native)),
            session: Some(5),
            store: "/c/core.sqlite".into(),
            name: name.into(),
            status: Some(STATUS.into()),
        }]
    };
    assert_eq!(known(), its(None, "A"));
    {
        let conn = ok(Connection::open(&path));
        let sql = "UPDATE sessions SET codex_thread_id='n1', session_title='B' WHERE id=5";
        ok(conn.execute_batch(sql));
    }

    // somebody holds it: the app has the rows at once, and when it is let go it
    // has them too, though nothing else comes
    let holds = ok(Connection::open(&index));
    ok(holds.execute_batch("BEGIN IMMEDIATE"));
    let start = std::time::Instant::now();
    for one in [&said, &echo] {
        let done = ok(w.write(std::slice::from_ref(one)));
        assert_eq!(done.map(|d| d.new), Some(1));
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(orders(&path).0.len(), 2);
    ok(holds.execute_batch("COMMIT"));
    let place = "-1001:8|delivery|d-e0000000001|";
    let sent = "-1001:8|delivery|m-p1|";
    assert_eq!(
        in_order(&path)[2..],
        [(4, Some(place.into())), (5, Some(sent.into()))]
    );
    assert_eq!(known(), its(Some("n1"), "B"));
    drop(w);

    // a release that does not know it wrote, and the next has nothing to write
    gateways("web-2");
    ok(writer().write(&[row("original", "o-e0000000002", 13)]));
    assert_eq!(orders(&path).0.len(), 4);
    let w = writer().followed(&home("-1001:8"), "/c/core.sqlite".into(), STATUS);
    let place = "-1001:8|original|o-e0000000002|";
    assert_eq!(in_order(&path)[4..], [(7, Some(place.into()))]);
    drop(w);

    // it is lost: another one is made, whole with what the history tells again
    std::thread::sleep(Duration::from_millis(200));
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", index.display()));
    }
    let mut w = writer().followed(&home("-1001:8"), "/c/core.sqlite".into(), STATUS);
    ok(w.write(&[mail]));
    assert_eq!(in_order(&path).len(), 5);
}

/// What the index calls the conversation 8, which has this title and was given
/// this one by the person, if its entry says this of its door.
fn called(title: Option<&str>, given: Option<&str>, door: Option<&str>) -> String {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let conn = ok(Connection::open(&path));
    ok(conn.execute("UPDATE sessions SET session_title=?1 WHERE id=5", [title]));
    if let Some(given) = given {
        let sql = "INSERT INTO bot_state VALUES('session_title_owner:-1001:8',?1)";
        ok(conn.execute(sql, [given]));
    }
    if let Some(door) = door {
        ok(std::fs::write(dir.path().join("reception.json"), door));
    }
    // what the being is called changes, and the key of its body and memory does not
    let config: crate::Config = ok(serde_json::from_value(json!({
        "dir": dir.path(), "app_stream": {"store": path},
        "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "-1001:8", "name": "L", "harness": "h"},
        "flag_store": "/f", "telegram": "http://127.0.0.1:1/bot", "status": STATUS,
        "ready_file": "/r", "human": "100", "being": "C-137", "embodiment": "e"
    })));
    let core = dir.path().join("core.sqlite");
    let _w = ok(crate::app_writer(&config)).followed(&config.conversation, core, STATUS);
    let index = path.with_file_name(daimon_stream::FILE);
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let all = daimon_stream::Reader::open(&index, "100").and_then(|r| r.conversations());
        if let Ok([one]) = all.as_deref() {
            return one.name.clone();
        }
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
}

const GENERAL: Option<&str> = Some(r#"{"unit": "door.service", "general": true}"#);

#[test]
fn the_general_one_without_a_name_has_the_one_of_the_being() {
    assert_eq!(called(None, None, GENERAL), "L");
    assert_eq!(called(Some(""), None, GENERAL), "L");
}

#[test]
fn a_title_taken_from_what_was_said_is_no_name_of_the_general_one() {
    assert_eq!(called(Some("Hola, me ayudas con…"), None, GENERAL), "L");
}

#[test]
fn a_name_that_the_person_gave_is_the_one() {
    let name = Some("Integradora");
    assert_eq!(called(name, name, GENERAL), "Integradora");
}

#[test]
fn another_conversation_is_called_as_it_was() {
    let other = Some(r#"{"unit": "door.service"}"#);
    for door in [None, other] {
        assert_eq!(called(Some("Hola…"), None, door), "Hola…");
        assert_eq!(called(None, None, door), "L");
    }
}

/// A conversation has in the order only its own rows, and all of them, also
/// where they are more than what is read at once.
#[test]
fn the_order_of_the_being_has_a_long_conversation_whole() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let all: Vec<_> = (0..1203)
        .map(|n| row("original", &format!("o-e{n:010}"), n))
        .collect();
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    ok(w.write(&all));
    // its name starts as the other's
    let conn = ok(Connection::open(&path));
    let sql = "INSERT INTO sessions(id,chat_id,thread_id,creator_user_id) VALUES(6,-1001,80,100)";
    ok(conn.execute(sql, []));
    let mut other = ok(Writer::new(&path, "100", "-1001:80"));
    ok(other.write(&all[..3]));
    let w = w.followed(&home("-1001:8"), "/c/core.sqlite".into(), STATUS);
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while !made(&path) || orders(&path).0.len() < 1203 {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(50));
    }
    let _other = other.followed(&home("-1001:80"), "/c/core.sqlite".into(), STATUS);
    assert_eq!(in_order(&path).len(), 1206);
    drop(w);
}

/// However many messages of Matrix come at once, each has its place, with
/// nothing else to come after them.
#[test]
fn the_order_of_the_being_leaves_no_message_of_matrix_out() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let all: Vec<_> = (0..4097)
        .map(|n| {
            let mut mail = row("original", &format!("matrix:m{n}"), n);
            mail.batch = Some(format!("o-e{n:010}"));
            mail
        })
        .collect();
    let mut w = ok(Writer::new(&path, "100", "-1001:8")).followed(
        &home("-1001:8"),
        "/c/core.sqlite".into(),
        STATUS,
    );
    ok(w.write(&all));
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while !made(&path) || orders(&path).0.len() < all.len() {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(50));
    }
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
    // Said, and its owner left as it is (review of #1932).
    let lacks = w.lacks.clone().unwrap_or_default();
    assert!(
        lacks.contains("belongs to 300") && lacks.contains("human here is 100"),
        "{lacks}"
    );
    let mut refused = ok(Writer::new(&path, "200", "-1001:7"));
    ok(conn.execute("UPDATE sessions SET creator_user_id=200 WHERE id=3", []));
    assert_eq!(ok(refused.write(&rows)), None, "a human not allowed");
    assert!(refused.lacks.is_some_and(|l| l.contains("not allow 200")));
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

use daimon_core::model::{DeliveryState, ProgressText, ResolveAction};

fn observed(deliveries: Vec<daimon_core::model::Delivery>) -> Observation {
    Observation {
        projects: Vec::new(),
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
        progress: None,
        quiet: false,
        speaks_to: None,
        cut: None,
        aloud: None,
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

/// #2189: what was heard of an answer that was read aloud comes later than its
/// reply, which stays as it was: a status names it, and says that a cut is
/// approximate.
#[test]
fn what_was_heard_of_an_answer_is_a_status_that_names_it() {
    use daimon_core::model::{Aloud, AloudOutcome};
    let mut d = answer(&["o-e0000000001"], published());
    let seen = |d: &Delivery| {
        let all = observed(vec![d.clone()]);
        rows(&all, "-1001:8", "e", "100", Timestamp(30))
    };
    let before = seen(&d);
    let text = "Wor".into();
    d.aloud = Some(Aloud {
        outcome: AloudOutcome::Cut { text },
        at: Timestamp(20),
        told: None,
    });
    let (said, rest): (Vec<Row>, Vec<Row>) =
        (seen(&d).into_iter()).partition(|r| r.key.ends_with(":aloud"));
    assert_eq!(rest, before);
    let [said] = said.as_slice() else {
        panic!("{said:?}");
    };
    assert_eq!(
        (said.kind, said.source, said.at),
        ("status", "core_deliveries", 20)
    );
    assert_eq!(said.doc["delivery"], "d-e0000000006");
    let cut = json!({"outcome": "cut", "text": "Wor", "approximate": true, "at": 20});
    assert_eq!(said.doc["aloud"], cut);
    // Nobody saw it yet: nothing is said of it either.
    d.state = DeliveryState::Pending;
    assert!(seen(&d).is_empty());
}

fn turn(
    number: u32,
    continuation: bool,
    result: Option<TurnResult>,
) -> daimon_core::observe::TurnView {
    use daimon_core::ids::{ConversationId, SessionId, TurnId};
    daimon_core::observe::TurnView {
        id: TurnId::new(format!("t-e{number:010}")),
        conversation: ConversationId::new("-1001:8"),
        session: SessionId::new("s-e0000000001"),
        continuation,
        state: if result.is_some() {
            "finished"
        } else {
            "running"
        }
        .into(),
        finished_at: result.as_ref().map(|_| Timestamp(15)),
        result,
        originals: Vec::new(),
        progress: Vec::new(),
        stopped_early: None,
        rest_requested: false,
        project: None,
        provenance: daimon_core::provenance::Provenance::of(daimon_core::provenance::Born::Word {
            about: None,
        }),
        started_at: Timestamp(5),
        goal_revision: None,
        for_another: false,
        compacting: None,
    }
}

fn completed() -> TurnResult {
    TurnResult::Completed {
        parts: Vec::new(),
        files: Vec::new(),
    }
}

/// What the app has, in its order: kind, id and what it says.
fn told(path: &Path) -> Vec<String> {
    let conn = ok(Connection::open(path));
    let mut all = ok(conn.prepare("SELECT source_key,doc FROM integrator_stream ORDER BY seq"));
    let all = ok(all.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))));
    all.map(|row| {
        let (key, doc) = ok(row);
        let doc: Value = ok(serde_json::from_str(&doc));
        let key = key.rsplit('/').next().unwrap_or_default().to_string();
        match doc["kind"].as_str() {
            Some(kind) => format!("{key} {kind}"),
            None => key,
        }
    })
    .collect()
}

/// What a turn says while it runs is in the app as soon as Telegram has it,
/// after its turn is told to run. It is written once: when it proves to be a
/// part of the answer, and when the answer is the same words again.
#[test]
fn what_a_turn_says_is_told_while_it_runs_and_once() {
    use daimon_core::ids::DeliveryId;
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    let said = |id: u32, text: &str, kind| {
        let mut d = answer(&[], published());
        d.id = DeliveryId::new(format!("d-e{id:010}"));
        (d.text, d.kind) = (text.into(), kind);
        d
    };
    let write = |w: &mut Writer, ended: bool, deliveries| {
        let mut obs = observed(deliveries);
        obs.turns = vec![turn(2, false, ended.then(completed))];
        ok(ok(w.write(&rows(&obs, "-1001:8", "e", "100", Timestamp(20)))).ok_or("waits"))
    };
    let (look, last) = ("I look", "It is done");
    let running = vec![
        said(3, look, DeliveryKind::Progress),
        said(4, last, DeliveryKind::Progress),
    ];
    assert_eq!(write(&mut w, false, running).new, 3);
    let live = [
        "t-e0000000002:running",
        "d-e0000000003 progress",
        "d-e0000000004 progress",
    ];
    assert_eq!(told(&path), live);
    // It ended: the first text is a part of the answer, and the last one has
    // a message of its own now.
    let mut ended = vec![
        said(3, look, DeliveryKind::Answer),
        said(4, last, DeliveryKind::Progress),
        said(5, last, DeliveryKind::Answer),
    ];
    ended[0].parts = 2;
    (ended[2].part, ended[2].parts) = (1, 2);
    ended[1].progress = Some(ProgressText::Gone);
    assert_eq!(write(&mut w, true, ended.clone()).new, 2);
    let own = ["d-e0000000005 answer"];
    let all = [&live[..], &own, &["t-e0000000002:completed"]].concat();
    assert_eq!(told(&path), all);
    // A restart finds the same.
    let mut again = ok(Writer::new(&path, "100", "-1001:8"));
    let done = write(&mut again, true, ended.clone());
    assert_eq!((done.new, done.conflicting), (0, 0));
    assert_eq!(told(&path), all);

    // One that ended before it was seen has its answer whole, as always.
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    write(&mut w, true, ended);
    assert_eq!(
        told(&path),
        [
            "t-e0000000002:running",
            "d-e0000000003 answer",
            "d-e0000000005 answer",
            "t-e0000000002:completed"
        ]
    );
}

/// A step of the goal is told to run though it said nothing yet, and then how
/// it ended. One that ended before, with nothing to show, is not told.
#[test]
fn a_step_of_the_goal_is_told_while_it_runs() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    for ended in [false, true] {
        let mut obs = observed(Vec::new());
        obs.turns = vec![
            turn(2, true, Some(completed())),
            turn(3, true, ended.then(completed)),
            turn(4, false, None),
        ];
        ok(w.write(&rows(&obs, "-1001:8", "e", "100", Timestamp(20))));
    }
    assert_eq!(
        told(&path),
        ["t-e0000000003:running", "t-e0000000003:completed"]
    );
}

/// That its harness compacts is told once as it begins and once as it ends,
/// as a turn that runs all the while; one that ended says only its end.
#[test]
fn a_turn_whose_harness_compacts_says_so_while_it_runs() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    let mut obs = observed(Vec::new());
    let mut at = |since: u64, until: Option<u64>, ended: bool| {
        obs.turns = vec![turn(3, true, ended.then(completed))];
        obs.turns[0].compacting = Some(daimon_core::model::Compacting {
            since: Timestamp(since),
            until: until.map(Timestamp),
        });
        let rows = rows(&obs, "-1001:8", "e", "100", Timestamp(20));
        ok(w.write(&rows));
        rows
    };
    let began = at(7, None, false);
    assert_eq!(began[1].doc["status"], "running");
    assert_eq!(began[1].doc["compacting"], true);
    let ended = at(7, Some(9), false);
    assert_eq!(ended[2].doc["compacting"], false);
    at(11, None, false);
    at(11, None, true);
    assert_eq!(
        told(&path),
        [
            "t-e0000000003:running",
            "t-e0000000003:compacting:7",
            "t-e0000000003:compacted:7",
            "t-e0000000003:compacting:11",
            "t-e0000000003:completed"
        ]
    );
}

/// Round 2, finding 2: only what Telegram acknowledged (or the human
/// settled as seen) is a reply in the app.
#[test]
fn only_an_acknowledged_reply_is_written() {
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
            since: Timestamp(11),
            edits: None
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

/// Asked in the app with this topic selected, it is answered in the app's
/// general: the topic's own view has the answer too. One asked in the app's
/// general itself is the Gateway's to record, never written twice.
#[test]
fn an_answer_in_the_app_to_this_topic_is_in_its_view() {
    let shown = |conversation: &str| {
        let mut told = answer(&[], published());
        told.kind = DeliveryKind::Notice;
        told.turn = None;
        told.destination.surface = Surface::Web;
        told.destination.conversation = conversation.into();
        rows(&observed(vec![told]), "-1001:8", "e", "100", Timestamp(20)).len()
    };
    assert_eq!(shown("-1001:1"), 1, "asked from the general");
    assert_eq!(shown("-1001:8"), 0, "the general itself");
}

/// What the app has of this conversation: its own ids, once, and no other
/// topic's, also of one whose key starts the same.
#[test]
fn the_ids_the_app_has_are_this_conversations() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    assert_eq!(ok(w.told()).len(), 0);
    let rows = [
        row("original", "o-e0000000001", 1),
        row("status", "o-e0000000001:answered:t-e0000000002", 2),
    ];
    assert_eq!(ok(w.write(&rows)).map(|d| d.new), Some(2));
    ok(ok(Connection::open(&path)).execute(
        "INSERT INTO integrator_stream(human_id,kind,source,source_key,at)
         VALUES(100,'original','core_originals','100/-1001:80/o-e0000000009','x'),
               (100,'original','old','100/-1001:8/o-e0000000008','x')",
        [],
    ));
    assert_eq!(ok(w.told()), ["o-e0000000001".to_string()].into());
    let gone = dir.path().join("none.sqlite3");
    assert!(ok(Writer::new(&gone, "100", "-1001:8")).told().is_err());
}

/// A turn that ended with its answer still on its way is told to have ended
/// once the answer is there, by the same writer: before, there was nothing to
/// show of it. One that never shows anything stays out of the app.
#[test]
fn the_end_of_a_turn_is_told_once_whenever_its_answer_arrives() {
    let whole = [
        "t-e0000000002:running",
        "d-e0000000006 answer",
        "t-e0000000002:completed",
    ];
    let failed = [whole[0], whole[1], "t-e0000000002:failed"];
    let refused = || TurnResult::Uncertain;
    let pending = || DeliveryState::Pending;
    for (seen, result, want) in [
        // Published before it is looked at, after one look, after several.
        (
            vec![published()],
            completed as fn() -> TurnResult,
            &whole[..],
        ),
        (vec![pending(), published()], completed, &whole),
        (
            vec![pending(), pending(), published(), published()],
            completed,
            &whole,
        ),
        (vec![pending(), published()], refused, &failed),
        // Never, or only taken out of the way.
        (vec![pending(), pending()], completed, &[]),
        (
            vec![
                pending(),
                DeliveryState::Resolved {
                    action: ResolveAction::Dismissed,
                },
            ],
            completed,
            &[],
        ),
    ] {
        let dir = ok(tempfile::tempdir());
        let path = store(dir.path(), true);
        let mut w = ok(Writer::new(&path, "100", "-1001:8"));
        let observe = |state: &DeliveryState| {
            let mut obs = observed(vec![answer(&[], state.clone())]);
            // The other one served something internal, and shows nothing ever.
            obs.turns = vec![
                turn(2, false, Some(result())),
                turn(3, false, Some(completed())),
            ];
            rows(&obs, "-1001:8", "e", "100", Timestamp(20))
        };
        for state in &seen {
            ok(w.write(&observe(state)));
        }
        assert_eq!(told(&path), want, "{seen:?}");
        // A restart finds the same.
        let mut again = ok(Writer::new(&path, "100", "-1001:8"));
        let done = ok(ok(again.write(&observe(&seen[seen.len() - 1]))).ok_or("waits"));
        assert_eq!((done.new, done.conflicting), (0, 0));
    }
}

/// The same for a step of the goal and for one that was told to run: its end
/// is there before its answer, and is not told again with it.
#[test]
fn an_end_that_was_told_is_not_told_again_with_the_answer() {
    for before in [true, false] {
        let dir = ok(tempfile::tempdir());
        let path = store(dir.path(), true);
        let mut w = ok(Writer::new(&path, "100", "-1001:8"));
        let mut look = |ended: bool, state| {
            let mut obs = observed(Vec::new());
            obs.deliveries.extend(ended.then(|| answer(&[], state)));
            obs.turns = vec![turn(2, true, ended.then(completed))];
            ok(w.write(&rows(&obs, "-1001:8", "e", "100", Timestamp(20))));
        };
        if before {
            look(false, DeliveryState::Pending);
        }
        look(true, DeliveryState::Pending);
        look(true, published());
        look(true, published());
        let mut all = told(&path);
        all.sort();
        let want = [
            "d-e0000000006 answer",
            "t-e0000000002:completed",
            "t-e0000000002:running",
        ];
        assert_eq!(all, want, "seen while it ran: {before}");
    }
}

/// The last text of a turn is its answer once, in whatever pass that is seen:
/// named where it was said on the way and is the same delivery, with a row of
/// its own where it is another one. Never because something says the same.
#[test]
fn the_row_that_proves_to_be_the_answer_is_named() {
    let of = |n: u32, kind, text: &str, state| {
        let mut one = answer(&[], state);
        (one.id, one.kind) = (
            daimon_core::ids::DeliveryId::new(format!("d-e{n:010}")),
            kind,
        );
        one.text = text.into();
        one
    };
    let (progress, said) = (DeliveryKind::Progress, DeliveryKind::Answer);
    let seen = |n, kind, text| of(n, kind, text, published());
    let id = |n: u32| daimon_core::ids::DeliveryId::new(format!("d-e{n:010}"));
    // the text of a progress message that an answer took, and that answer
    let gone = |n, text| {
        let mut one = seen(n, progress, text);
        one.progress = Some(ProgressText::Gone);
        one
    };
    let moves = |n, to| {
        let mut one = seen(n, progress, "World");
        one.progress = Some(ProgressText::Moved { to: id(to) });
        one
    };
    // the same answer for a message read late, that came by the app's general
    let elsewhere = |n, text| {
        let mut one = seen(n, said, text);
        (one.destination.surface, one.destination.conversation) = (Surface::Web, "100:0".into());
        one
    };
    let apart = |n, text| {
        let mut one = seen(n, said, text);
        one.late = Some("late".into());
        one
    };
    let part = |mut one: daimon_core::model::Delivery, part| {
        (one.part, one.parts) = (part, 2);
        one.said = Some(part);
        one
    };
    let last = |mut one: daimon_core::model::Delivery| {
        (one.part, one.parts) = (1, 2);
        one
    };
    let piece = |mut one: daimon_core::model::Delivery, part| {
        (one.part, one.parts, one.said) = (part, 2, Some(3));
        one
    };
    let settled = DeliveryState::Resolved {
        action: ResolveAction::Settled,
    };
    let dismissed = DeliveryState::Resolved {
        action: ResolveAction::Dismissed,
    };
    // what there was while it ran; how it ended; the rows named and the answers written
    for (case, ran, ended, named, written) in [
        (
            "its own row",
            vec![seen(4, progress, "I look"), seen(5, progress, "World")],
            vec![seen(4, progress, "I look"), seen(5, said, "World")],
            vec![5],
            vec![],
        ),
        (
            "sent apart, and its words were there",
            vec![seen(5, progress, "World")],
            vec![gone(5, "World"), seen(6, said, "World")],
            vec![],
            vec![6],
        ),
        (
            "the same, seen before it is taken out",
            vec![seen(5, progress, "World")],
            vec![moves(5, 6), seen(6, said, "World")],
            vec![],
            vec![6],
        ),
        (
            "the same, settled by a person",
            vec![seen(5, progress, "World")],
            vec![
                seen(5, progress, "World"),
                of(6, said, "World", settled.clone()),
            ],
            vec![],
            vec![6],
        ),
        (
            "only the second place has it, and the words stay there",
            vec![seen(5, progress, "World")],
            vec![seen(5, progress, "World"), elsewhere(7, "World")],
            vec![],
            vec![7],
        ),
        (
            "two texts that say the same",
            vec![seen(5, progress, "World"), seen(6, progress, "World")],
            vec![
                part(seen(5, said, "World"), 0),
                gone(6, "World"),
                last(seen(7, said, "World")),
            ],
            vec![],
            vec![7],
        ),
        (
            "written outside the turn, and it says what was said",
            vec![seen(4, progress, "I look"), seen(5, progress, "World")],
            vec![
                seen(4, progress, "I look"),
                gone(5, "World"),
                seen(6, said, "World"),
                apart(7, "I look"),
                apart(8, "World"),
            ],
            vec![],
            vec![6, 7, 8],
        ),
        (
            "sent apart, and its words were never there",
            vec![],
            vec![gone(5, "World"), seen(6, said, "World")],
            vec![],
            vec![6],
        ),
        (
            "two texts, and only the first was there",
            vec![seen(5, progress, "World")],
            vec![
                part(seen(5, said, "World"), 0),
                part(seen(6, said, "and more"), 1),
            ],
            vec![],
            vec![6],
        ),
        (
            "two texts, both there and in place",
            vec![seen(5, progress, "World"), seen(6, progress, "and more")],
            vec![
                part(seen(5, said, "World"), 0),
                part(seen(6, said, "and more"), 1),
            ],
            vec![6],
            vec![],
        ),
        (
            "one text in two pieces",
            vec![seen(5, progress, "World"), seen(6, progress, "and more")],
            vec![
                piece(seen(5, said, "World"), 0),
                piece(seen(6, said, "and more"), 1),
            ],
            vec![5, 6],
            vec![],
        ),
        (
            "it waits for another one",
            vec![seen(5, progress, "World")],
            vec![seen(5, progress, "World")],
            vec![],
            vec![],
        ),
        (
            "nobody saw it",
            vec![seen(5, progress, "World")],
            vec![
                seen(5, progress, "World"),
                of(6, said, "World", dismissed.clone()),
            ],
            vec![],
            vec![],
        ),
    ] {
        let dir = ok(tempfile::tempdir());
        let path = store(dir.path(), true);
        let look = |deliveries, result| {
            let mut obs = observed(deliveries);
            obs.turns = vec![turn(2, false, result)];
            rows(&obs, "-1001:8", "e", "100", Timestamp(20))
        };
        let mut w = ok(Writer::new(&path, "100", "-1001:8"));
        ok(w.write(&look(ran, None)));
        // what is still to be acknowledged says nothing yet
        let mut waits = ended.clone();
        for d in waits.iter_mut().filter(|d| d.kind == said && d.id != id(5)) {
            d.state = DeliveryState::Pending;
        }
        ok(w.write(&look(waits, Some(completed()))));
        let ended = look(ended, Some(completed()));
        ok(w.write(&ended));
        let docs = || -> Vec<(String, String, Value)> {
            let conn = ok(Connection::open(&path));
            let mut all =
                ok(conn.prepare("SELECT kind,source,doc FROM integrator_stream ORDER BY seq"));
            let all = ok(all.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?))));
            all.map(ok)
                .map(|(kind, source, doc)| (kind, source, ok(serde_json::from_str(&doc))))
                .collect()
        };
        let ids = |all: Vec<i32>| -> Vec<Value> {
            all.into_iter()
                .map(|n| json!(format!("d-e{n:010}")))
                .collect()
        };
        let there = docs();
        let status = there
            .iter()
            .filter(|(k, s, _)| k == "status" && s == "core_deliveries");
        let status: Vec<_> = status.map(|(_, _, doc)| doc["answer"].clone()).collect();
        assert_eq!(status, ids(named), "{case}");
        let answers = there.iter().filter(|(_, _, doc)| doc["kind"] == "answer");
        let answers: Vec<_> = answers.map(|(_, _, doc)| doc["delivery"].clone()).collect();
        assert_eq!(answers, ids(written), "{case}");
        // each one named is a reply that is there
        for id in &status {
            assert!(
                there.iter().any(|(_, _, doc)| doc["delivery"] == *id),
                "{case}"
            );
        }
        // a restart says nothing more
        let mut again = ok(Writer::new(&path, "100", "-1001:8"));
        let done = ok(ok(again.write(&ended)).ok_or("waits"));
        assert_eq!((done.new, done.conflicting), (0, 0), "{case}");
        assert_eq!(docs(), there, "{case}");
    }
}

/// Which delivery is the answer is not known where it is given at two places:
/// the stream says what an earlier release says of it, and names none.
#[test]
fn an_answer_given_at_two_places_is_told_as_before() {
    use daimon_core::ids::DeliveryId;
    let of = |n: u32, kind, text: &str, state| {
        let mut one = answer(&[], state);
        (one.id, one.kind) = (DeliveryId::new(format!("d-e{n:010}")), kind);
        one.text = text.into();
        one
    };
    let (progress, said) = (DeliveryKind::Progress, DeliveryKind::Answer);
    let app = |n, text, state| {
        let mut one = of(n, said, text, state);
        (one.destination.surface, one.destination.conversation) = (Surface::Web, "100:0".into());
        one
    };
    let here = |n, kind, text| of(n, kind, text, published());
    let words = || here(4, progress, "World");
    let waits = DeliveryState::Pending;
    for (case, passes, want) in [
        (
            "one took the words that were there: the other has a row",
            vec![
                vec![words()],
                vec![here(4, said, "World"), app(5, "World", waits.clone())],
                vec![here(4, said, "World"), app(5, "World", published())],
            ],
            vec!["d-e0000000005"],
        ),
        (
            "sent apart, and its words were there",
            vec![
                vec![words()],
                vec![
                    words(),
                    here(5, said, "World"),
                    app(6, "World", published()),
                ],
            ],
            vec![],
        ),
        (
            "its words were not there: each place has it",
            vec![vec![here(5, said, "World"), app(6, "World", published())]],
            vec!["d-e0000000005", "d-e0000000006"],
        ),
        (
            "the limit: told before the second place had it",
            vec![
                vec![words()],
                vec![here(4, said, "World")],
                vec![here(4, said, "World"), app(5, "World", published())],
            ],
            vec!["d-e0000000004:answer", "d-e0000000005"],
        ),
    ] {
        let dir = ok(tempfile::tempdir());
        let path = store(dir.path(), true);
        let look = |deliveries: &Vec<daimon_core::model::Delivery>| {
            let ended = deliveries.iter().any(|d| d.kind == said);
            let mut obs = observed(deliveries.clone());
            obs.turns = vec![turn(2, false, ended.then(completed))];
            rows(&obs, "-1001:8", "e", "100", Timestamp(20))
        };
        let answers = || -> Vec<String> {
            let all = told(&path).into_iter();
            all.filter(|t| t.ends_with(" answer") || t.ends_with(":answer"))
                .map(|t| {
                    t.trim_start_matches("e:")
                        .trim_end_matches(" answer")
                        .to_owned()
                })
                .collect()
        };
        let mut w = ok(Writer::new(&path, "100", "-1001:8"));
        for one in &passes {
            ok(w.write(&look(one)));
        }
        assert_eq!(answers(), want, "{case}");
        let mut again = ok(Writer::new(&path, "100", "-1001:8"));
        ok(again.write(&look(&passes[passes.len() - 1])));
        assert_eq!(answers(), want, "{case}, after a restart");
    }
}

/// An answer of before this release stays as it was told, or left out, and is not
/// named: it would be news of long ago. One that was open then is told.
#[test]
fn the_answers_of_before_stay_as_they_were_told() {
    use daimon_core::ids::DeliveryId;
    let one = |n: u32, kind, text: &str, state| {
        let mut one = answer(&[], state);
        (one.id, one.kind) = (DeliveryId::new(format!("d-e{n:010}")), kind);
        one.text = text.into();
        one
    };
    let (progress, said) = (DeliveryKind::Progress, DeliveryKind::Answer);
    // its words were there, and it is another message; it is the same one
    for (last, own, name) in [
        (6, "d-e0000000006 answer", None),
        (5, "", Some("d-e0000000005:answer")),
    ] {
        for (before, open) in [(true, false), (true, true), (false, false)] {
            let dir = ok(tempfile::tempdir());
            let path = store(dir.path(), true);
            let look = |deliveries: Vec<_>, result, since: &Point| {
                let mut obs = observed(deliveries);
                obs.turns = vec![turn(2, false, result)];
                let mut all = rows(&obs, "-1001:8", "e", "100", Timestamp(20));
                as_before(&mut all, &obs, since);
                all
            };
            let waits = observed(vec![one(last, said, "World", DeliveryState::Pending)]);
            let none = observed(Vec::new());
            let point = Point::after(
                "",
                if before { 9 } else { 1 },
                if open { &waits } else { &none },
            );
            let mut w = ok(Writer::new(&path, "100", "-1001:8"));
            ok(w.write(&look(
                vec![one(5, progress, "World", published())],
                None,
                &point,
            )));
            let mut ended = vec![one(last, said, "World", published())];
            if last == 6 {
                ended.push(one(5, progress, "World", published()));
            }
            ok(w.write(&look(ended, Some(completed()), &point)));
            let told = told(&path);
            let is = |what: &str| told.iter().any(|t| t == what);
            let now = !before || open;
            assert!(is("d-e0000000005 progress"), "{told:?}");
            assert_eq!(is(own), now && last == 6, "{last} {before} {open} {told:?}");
            assert_eq!(
                name.is_some_and(is),
                now && last == 5,
                "{last} {before} {open} {told:?}"
            );
        }
    }
}

/// Every row by its key: the text, the whole text and the doc.
fn wholes(path: &Path) -> Vec<(String, Option<String>, Value)> {
    let conn = ok(Connection::open(path));
    let mut all = ok(conn.prepare("SELECT text,whole,doc FROM integrator_stream ORDER BY seq"));
    let all = ok(all.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?))));
    all.map(ok)
        .map(|(text, whole, doc)| (text, whole, ok(serde_json::from_str(&doc))))
        .collect()
}

/// An answer over the bound is cut in its row, which says so and how long it
/// is, and is whole beside. One an earlier release wrote gets it at the next
/// start, with no conflict; and that release writes on where the column is.
#[test]
fn a_cut_answer_is_whole_in_its_row() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let long = "ñandú ".repeat(1000);
    let made = |surface, conversation: &str, text: &str| {
        let mut d = answer(&[], published());
        d.text = text.into();
        (d.destination.surface, d.destination.conversation) = (surface, conversation.into());
        rows(&observed(vec![d]), "-1001:8", "e", "100", Timestamp(20))
    };
    let new = made(Surface::Telegram, "-1001:8", &long);
    let mut old = new.clone();
    old[0].whole = None;
    old[0].doc = json!({"delivery": "d-e0000000006", "kind": "answer", "part": 0, "parts": 1,
        "local_turn": "t-e0000000002", "conversation": "-1001:8", "engine": "new"});
    assert_eq!(
        ok(ok(Writer::new(&path, "100", "-1001:8")).write(&old)).map(|d| d.new),
        Some(1)
    );
    for _ in 0..2 {
        let done = ok(ok(Writer::new(&path, "100", "-1001:8")).write(&new));
        assert_eq!(done.map(|d| (d.replayed, d.conflicting)), Some((1, 0)));
    }
    let [(text, whole, _)] = &wholes(&path)[..] else {
        panic!("one row")
    };
    assert_eq!(text.chars().count(), TEXT_BOUND);
    assert_eq!(whole.as_deref(), Some(&*long));
    assert_eq!(
        (&new[0].doc["cut"], &new[0].doc["chars"]),
        (&json!(true), &json!(6000))
    );
    ok(ok(Writer::new(&path, "100", "-1001:8")).write(&[row("reply", "d-e0000000009", 30)]));
    assert_eq!(wholes(&path).len(), 2);
    // One asked in the app too, and one that only fills the bound: nothing else
    // tells it from a cut one of an earlier release, which says nothing.
    let web = made(Surface::Web, "-1001:1", &long);
    assert_eq!(web[0].whole.as_deref(), Some(&*long));
    let full = "x".repeat(TEXT_BOUND);
    let filled = made(Surface::Web, "-1001:1", &full);
    assert_eq!(
        (&filled[0].whole, &filled[0].doc["cut"]),
        (&Some(full.clone()), &Value::Null)
    );
    let under = made(Surface::Web, "-1001:1", &full[1..]);
    assert_eq!(under[0].whole, None);
}

/// What the being sent to another one is one row, that answers nobody.
#[test]
fn what_the_being_sent_is_there_once_and_answers_nothing() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let echo = |text: &str| Echo {
        obligation: "a".repeat(64),
        text: text.into(),
        at: 5,
        parts: Vec::new(),
    };
    let long = "Mensaje directo a Noodles\n\n".to_owned() + &"ñandú ".repeat(1000);
    let row = sent(&echo(&long), "-1001:8");
    for new in [1, 0] {
        let done = ok(ok(Writer::new(&path, "100", "-1001:8")).write(std::slice::from_ref(&row)));
        assert_eq!(done.map(|d| (d.new, d.conflicting)), Some((new, 0)));
    }
    let [(text, whole, doc)] = &wholes(&path)[..] else {
        panic!("one row")
    };
    assert_eq!(
        (text.chars().count(), whole.as_deref()),
        (TEXT_BOUND, Some(&*long))
    );
    assert_eq!(
        (&doc["kind"], &doc["sent"], &doc["local_turn"]),
        (&json!("notice"), &json!("matrix"), &Value::Null)
    );
}

/// One that an earlier release wrote names no document: it is the same one, and
/// it is not owed for ever.
#[test]
fn an_echo_from_before_it_was_in_the_core_is_the_same() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let echo = Echo {
        obligation: "a".repeat(64),
        text: "the tide".into(),
        at: 5,
        parts: Vec::new(),
    };
    let now = sent(&echo, "-1001:8");
    assert_eq!(now.doc["delivery"], format!("m-{}", echo.obligation));
    let mut before = now.clone();
    ok(before.doc.as_object_mut().ok_or("no doc")).remove("delivery");
    ok(ok(Writer::new(&path, "100", "-1001:8")).write(&[before]));
    let mut writer = ok(Writer::new(&path, "100", "-1001:8"));
    let done = ok(writer.write(&[now]));
    assert_eq!(done.map(|d| (d.replayed, d.conflicting)), Some((1, 0)));
    assert_eq!(writer.shown, [true]);
}

/// An echo is there only by its own row, with every word: not by its key, by
/// its start, or by another one that came with it.
#[test]
fn an_echo_is_shown_only_by_its_own_words() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let echo = |obligation: &str, text: &str| {
        let echo = Echo {
            obligation: obligation.repeat(64),
            text: text.into(),
            at: 5,
            parts: Vec::new(),
        };
        sent(&echo, "-1001:8")
    };
    let long = |end: &str| "a".repeat(TEXT_BOUND) + end;
    let mine = [
        echo("a", &long("X")),
        echo("b", "short"),
        echo("c", "the same"),
    ];
    let mut writer = ok(Writer::new(&path, "100", "-1001:8"));
    let mut shown = |rows: &[Row]| {
        ok(writer.write(rows));
        let known = writer.shown.clone();
        // A writer that knows nothing says the same.
        let mut new = ok(Writer::new(&path, "100", "-1001:8"));
        ok(new.write(rows));
        assert_eq!(new.shown, known);
        known
    };
    assert_eq!(shown(&mine), [true; 3]);
    assert_eq!(shown(&mine), [true; 3]);
    // The same start and length, other words, and one that is not cut.
    let others = [echo("a", &long("Y")), echo("b", "other"), mine[2].clone()];
    assert_eq!(shown(&others), [false, false, true]);
    // Two under one key, that come together.
    let two = [
        echo("d", "one"),
        echo("d", "two"),
        echo("d", "one"),
        row("answer", "d-e0000000001", 9),
    ];
    assert_eq!(shown(&two), [true, false, true]);
    // What was changed in the store is seen, and seen again once it is right.
    let set = |whole: &str| {
        let conn = ok(Connection::open(&path));
        ok(conn.execute(
            "UPDATE integrator_stream SET whole=?1 WHERE whole IS NOT NULL",
            [whole],
        ));
    };
    set(&long("Y"));
    assert_eq!(shown(&mine), [false, true, true]);
    set(&long("X"));
    assert_eq!(shown(&mine), [true; 3]);
    assert_eq!(shown(&[row("answer", "d-e0000000002", 9)]), [false; 0]);
}

/// Who wrote over Matrix is called as the owner names them; the same message
/// from before it had a name is the same.
#[test]
fn a_peer_that_the_owner_named_is_called_so() {
    // As the being itself writes it, in small letters too.
    let names = std::collections::BTreeMap::from([("dm:being:v1:B".into(), "eKo".into())]);
    let of = |author: &str| {
        let mail = words::mail("m1", &json!({"being_ref": author}), &json!("Hi"));
        peer(&ok(mail.ok_or("none")), 3, "h")
    };
    let mut rows = [of("dm:being:v1:B"), of("dm:being:v1:C")];
    let before = rows[0].clone();
    name_peers(&mut rows, &names);
    assert_eq!(rows[0].doc["name"], "eKo");
    assert_eq!(rows[1].doc.get("name"), None);
    let mut answers = [rows[0].clone()];
    answers[0].doc = json!({"asked_by": {"kind": "being", "author": "dm:being:v1:B"}});
    name_peers(&mut answers, &names);
    assert_eq!(answers[0].doc["asked_by"]["name"], "eKo");
    assert!(said(&before.doc.to_string(), &rows[0].doc));
    assert!(said(&rows[0].doc.to_string(), &before.doc));
}

/// An answer says which conversation asked for it, if only others did; and
/// whether that is known or not, it is the same answer.
#[test]
fn an_answer_to_another_conversation_says_whose_request_it_was() {
    let asks = |id: &str, owed: bool| {
        let from = Author::Session {
            id: "-1001:9".into(),
            name: Some("Rewrite".into()),
            request: "r".into(),
            parent: None,
            depth: 0,
            arbiter: false,
            words: None,
        };
        let mut o = written(id, from, Surface::Internal, "Is it ready?");
        o.obligation = owed.then(|| daimon_core::model::Obligation {
            owner: daimon_core::ids::ConversationId::new("-1001:8"),
            state: daimon_core::model::ObligationState::Open,
        });
        o
    };
    let person = Author::Human {
        id: daimon_core::ids::HumanId::new("100"),
    };
    let person = written("o-e0000000003", person, Surface::Telegram, "And mine?");
    let reply = |originals: Vec<OriginalView>, known: bool| {
        let mut obs = observed(vec![answer(&[], published())]);
        let mut turn = turn(2, false, Some(completed()));
        turn.originals = originals.iter().map(|o| o.id.clone()).collect();
        obs.turns = vec![turn];
        obs.originals = if known { originals } else { Vec::new() };
        let rows = rows(&obs, "-1001:8", "e", "100", Timestamp(20));
        ok(rows.into_iter().find(|r| r.kind == "reply").ok_or("none"))
    };
    let request = || asks("o-e0000000001", true);
    let named = reply(vec![request()], true);
    assert_eq!(
        named.doc["asked_by"],
        json!({"kind": "topic", "conversation": "-1001:9", "name": "Rewrite"})
    );
    let forgotten = reply(vec![request()], false);
    for with_the_person in [
        reply(vec![request(), person.clone()], true),
        // what a consultation of its own brought back
        reply(vec![asks("o-e0000000001", false)], true),
        reply(Vec::new(), true),
        forgotten.clone(),
    ] {
        assert_eq!(with_the_person.doc.get("asked_by"), None);
    }
    for (first, again) in [(&named, &forgotten), (&forgotten, &named)] {
        let dir = ok(tempfile::tempdir());
        let path = store(dir.path(), true);
        for (row, new) in [(first, 1), (again, 0)] {
            let mut writer = ok(Writer::new(&path, "100", "-1001:8"));
            let done = ok(writer.write(std::slice::from_ref(row)));
            assert_eq!(done.map(|d| (d.new, d.conflicting)), Some((new, 0)));
        }
    }
}

/// #2189: the answer of a turn on nothing but what microphones heard says so,
/// since it is read aloud where they are; also each text on the way. One that a
/// person wrote into too is theirs, and so is what a request of such a turn
/// brings back.
#[test]
fn an_answer_to_what_was_heard_says_so_unless_a_person_wrote_too() {
    let module = |name: &str| Author::Module { name: name.into() };
    let voice = |id: &str| {
        let by = module("heard, on somebody else's words");
        let mut o = written(id, by, Surface::Internal, "Are you there?");
        o.heard = ok(serde_json::from_value(
            json!({"place": "kitchen", "microphone": "table", "at": 1}),
        ));
        o
    };
    let person = Author::Human {
        id: daimon_core::ids::HumanId::new("100"),
    };
    let person = written("o-e0000000003", person, Surface::Telegram, "And mine?");
    let result = module("session_result from -1001:7");
    let result = written("o-e0000000004", result, Surface::Internal, "It is ready");
    let of = |originals: Vec<OriginalView>, kind: DeliveryKind| {
        let mut said = answer(&[], published());
        said.kind = kind;
        let mut obs = observed(vec![said]);
        let over = (kind != DeliveryKind::Progress).then(completed);
        let mut turn = turn(2, false, over);
        turn.originals = originals.iter().map(|o| o.id.clone()).collect();
        obs.turns = vec![turn];
        obs.originals = originals;
        obs.consultations = vec![ok(serde_json::from_value(json!({
            "id": "c-e0000000001", "from": "-1001:8", "to": "-1001:7", "original": null,
            "effective_author": module("heard, on somebody else's words"),
            "return_to": "-1001:8", "visibility": "shared", "scope": "conversation",
            "question": "Is it?", "request": "o-e0000000099", "state": {"state": "open"},
            "deadline": 1, "opened_at": 1, "answer": null, "goal_revision": null,
            "chain_revoked": false, "depth": 0,
            "commission": {"state": "progress", "returns": ["o-e0000000004"]}
        })))];
        let rows = rows(&obs, "-1001:8", "e", "100", Timestamp(20));
        let reply = ok(rows.into_iter().find(|r| r.kind == "reply").ok_or("none"));
        assert_eq!(reply.text.as_deref(), Some("World"), "it is shown");
        reply.doc.get("asked_by").cloned()
    };
    let (one, two) = (voice("o-e0000000001"), voice("o-e0000000002"));
    let heard = Some(json!({"kind": "heard"}));
    for kind in [DeliveryKind::Progress, DeliveryKind::Answer] {
        assert_eq!(of(vec![one.clone(), two.clone()], kind), heard);
    }
    for with in [person, result.clone()] {
        assert_eq!(of(vec![one.clone(), with], DeliveryKind::Answer), None);
    }
    assert_eq!(of(vec![result], DeliveryKind::Answer), None);
}

/// What the heartbeat, another being or a request made for one of them brought
/// is not said to the person; what they asked for, or their goal, is. A notice
/// is always for them.
#[test]
fn what_was_not_made_for_the_person_says_whose_it_is() {
    let module = |name: &str| Author::Module { name: name.into() };
    let person = || Author::Human {
        id: daimon_core::ids::HumanId::new("100"),
    };
    let session = || Author::Session {
        id: "-1001:9".into(),
        name: Some("Rewrite".into()),
        request: "r".into(),
        parent: None,
        depth: 0,
        arbiter: false,
        words: None,
    };
    let of = |authors: Vec<Author>, made_for: Option<(Author, bool)>, kind: DeliveryKind| {
        let mut said = answer(&[], published());
        said.kind = kind;
        let mut obs = observed(vec![said]);
        let mut turn = turn(2, false, Some(completed()));
        for (n, author) in authors.into_iter().enumerate() {
            let id = format!("o-e000000000{n}");
            obs.originals
                .push(written(&id, author, Surface::Internal, "It is ready"));
            turn.originals.push(OriginalId::new(id));
        }
        if let Some((author, goal)) = made_for {
            obs.consultations = vec![ok(serde_json::from_value(json!({
                "id": "c-e0000000001", "from": "-1001:8", "to": "-1001:7", "original": null,
                "effective_author": author, "return_to": "-1001:8", "visibility": "shared",
                "scope": "conversation", "question": "Is it?", "request": "o-e0000000099",
                "state": {"state": "open"}, "deadline": 1, "opened_at": 1, "answer": null,
                "goal_revision": goal.then_some(1), "chain_revoked": false, "depth": 0,
                "commission": {"state": "progress", "returns": ["o-e0000000000"]}
            })))];
        }
        obs.turns = vec![turn];
        let rows = rows(&obs, "-1001:8", "e", "100", Timestamp(20));
        let row = ok(rows.into_iter().find(|r| r.kind == "reply").ok_or("none"));
        row.doc.get("asked_by").cloned()
    };
    let kind = |kind: &str| Some(json!({ "kind": kind }));
    let topic = Some(json!({"kind": "topic", "conversation": "-1001:9", "name": "Rewrite"}));
    let result = || module("session_result from -1001:7");
    let said = || DeliveryKind::Answer;
    assert_eq!(
        of(vec![module("heartbeat")], None, said()),
        kind("heartbeat")
    );
    assert_eq!(of(vec![module("alerts")], None, said()), kind("heartbeat"));
    assert_eq!(of(vec![module(PEER_MESSAGES)], None, said()), kind("being"));
    assert_eq!(
        of(
            vec![module("heartbeat"), module(PEER_MESSAGES)],
            None,
            said()
        ),
        kind("being")
    );
    for (made_for, whose) in [
        (module("heartbeat"), kind("heartbeat")),
        (session(), topic),
        (person(), None),
        (result(), None),
    ] {
        assert_eq!(of(vec![result()], Some((made_for, false)), said()), whose);
    }
    assert_eq!(of(vec![result()], Some((session(), true)), said()), None);
    // What it asked in its own name says it when its round had it at work.
    let itself = Author::Conversation {
        id: daimon_core::ids::ConversationId::new("-1001:8"),
    };
    assert_eq!(
        of(vec![result()], Some((itself, false)), said()),
        None,
        "not known"
    );
    let matrix = Author::Human {
        id: daimon_core::ids::HumanId::new(TRIBE_MEMBER),
    };
    assert_eq!(
        of(vec![result()], Some((matrix, false)), said()),
        kind("being")
    );
    assert_eq!(of(vec![result()], None, said()), None);
    assert_eq!(of(vec![module("heartbeat"), person()], None, said()), None);
    assert_eq!(
        of(vec![module("heartbeat")], None, DeliveryKind::Notice),
        None
    );
}

/// A message that an earlier release wrote with the model's note stays as it is
/// and is no conflict, cut in the note too; other words under its key are one.
#[test]
fn a_row_with_the_models_note_is_a_replay() {
    let note = "\n[Gateway kept the Telegram video of this message for you at /w/v.mp4: ...";
    let (long, some) = ("x".repeat(TEXT_BOUND - 9), json!([{"name": "v.mp4"}]));
    for (was, now, files, conflicts) in [
        (format!("Look{note}"), "Look", &some, 0),
        (note[1..].to_owned(), "", &some, 0),
        (format!("{long}{}", &note[..9]), &*long, &some, 0),
        // With no file, or cut where the bound does not.
        (format!("Look{note}"), "Look", &Value::Null, 1),
        (format!("{long}{}", &note[..9]), &*long, &Value::Null, 1),
        (format!("Look{}", &note[..9]), "Look", &some, 1),
        ("Look[".to_owned(), "Look", &some, 1),
        ("Look\n".to_owned(), "Look", &some, 1),
        (format!("Look{}", &note[1..]), "Look", &some, 1),
        (format!("{long} and more."), &*long, &some, 1),
        ("Look at it".to_owned(), "Look", &some, 1),
        (format!("Other{note}"), "Look", &some, 1),
    ] {
        let dir = ok(tempfile::tempdir());
        let path = store(dir.path(), true);
        let with = |text: &str| {
            let mut r = row("original", "o-e0000000001", 10);
            r.text = Some(text.into());
            if files.is_array() {
                r.doc["files"] = files.clone();
            }
            r
        };
        ok(ok(Writer::new(&path, "100", "-1001:8")).write(&[with(&was)]));
        let done = ok(ok(Writer::new(&path, "100", "-1001:8")).write(&[with(now)]));
        assert_eq!(done.map(|d| d.conflicting), Some(conflicts), "{was}");
        let conn = ok(Connection::open(&path));
        let kept: String =
            ok(conn.query_row("SELECT text FROM integrator_stream", [], |r| r.get(0)));
        assert_eq!(kept, was);
    }
}

/// What came with a message or an answer is named, and nothing else is said.
#[test]
fn a_file_is_named_with_its_type_size_and_digest() {
    let mut sent = answer(&[], published());
    let named =
        |d| rows(&observed(vec![d]), "-1001:8", "e", "100", Timestamp(20))[0].doc["files"].clone();
    assert_eq!(named(sent.clone()), Value::Null);
    sent.kind = DeliveryKind::File;
    sent.file = Some(daimon_core::model::TurnFile {
        path: "/private/r.pdf".into(),
        name: "r.pdf".into(),
        media_type: "application/pdf".into(),
        bytes: 3,
        digest: format!("sha256:{}", "a".repeat(64)),
        audience: None,
    });
    let want = json!([{"name": "r.pdf", "media_type": "application/pdf", "bytes": 3, "sha256": "a".repeat(64)}]);
    assert_eq!(named(sent), want);
}

/// How an answer that a person settled ended (#1861): only once nothing of it
/// is open, and dismissed if any part was.
#[test]
fn an_answer_settled_by_hand_ends_as_the_person_said() {
    let id = OriginalId::new("o-e0000000001");
    let by = |action| DeliveryState::Resolved { action };
    let ended = |states: Vec<DeliveryState>| {
        let parts = states.into_iter().map(|s| answer(&["o-e0000000001"], s));
        by_hand(&observed(parts.collect()), &id).map(|(hand, _)| hand)
    };
    let (seen, gone) = (ResolveAction::Settled, ResolveAction::Dismissed);
    assert_eq!(ended(vec![published(), by(seen)]), Some("settled"));
    assert_eq!(ended(vec![by(gone), by(seen)]), Some("dismissed"));
    assert_eq!(ended(vec![by(seen), DeliveryState::Pending]), None);
    assert_eq!(ended(vec![published()]), None);

    // What the app is told of the message, beside the reply or its absence.
    let told = |action| {
        let mut obs = observed(vec![answer(&["o-e0000000001"], by(action))]);
        obs.originals = vec![daimon_core::observe::OriginalView {
            id: id.clone(),
            conversation: daimon_core::ids::ConversationId::new("-1001:8"),
            author: Author::Human {
                id: daimon_core::ids::HumanId::new("100"),
            },
            surface: Surface::Telegram,
            kind: daimon_core::model::InputKind::Text,
            text: "Hello".into(),
            attachments: Vec::new(),
            outcome: "settled".into(),
            phase: daimon_core::model::Phase::Answered,
            obligation: None,
            refers_to: None,
            attempts: Vec::new(),
            answers: 1,
            receipts: daimon_core::model::Receipts::default(),
            dedup: None,
            answers_at: daimon_core::model::ReturnAddress {
                surface: Surface::Web,
                conversation: "-1001:8".into(),
                message: None,
            },
            client: None,
            commission: None,
            again: None,
            project: None,
            heard: None,
        }];
        let rows = rows(&obs, "-1001:8", "e", "100", Timestamp(20));
        let last = rows.last().map(|r| (r.key.clone(), r.doc.clone()));
        (rows.iter().any(|r| r.kind == "reply"), last)
    };
    let doc = |more: Value| {
        let mut doc = json!({"input_id": "o-e0000000001", "local_turn": null});
        for (k, v) in more.as_object().into_iter().flatten() {
            doc[k] = v.clone();
        }
        doc
    };
    let end = doc(json!({"phase": "answered", "published": true, "by_hand": "settled"}));
    let key = "o-e0000000001:settled:-".to_string();
    assert_eq!(told(seen), (true, Some((key, end))));
    let end = doc(json!({"phase": "uncertain", "by_hand": "dismissed"}));
    let key = "o-e0000000001:dismissed:-".to_string();
    assert_eq!(told(gone), (false, Some((key, end))));
}

/// A message as the core has it, given at `door` (its dedup key).
fn asked(author: &str, surface: Surface, door: &str) -> daimon_core::observe::OriginalView {
    use daimon_core::ids::{ConversationId, HumanId};
    use daimon_core::model::{Attempt, AttemptState, AttemptVia, InputKind, Phase, Receipts};
    daimon_core::observe::OriginalView {
        id: OriginalId::new("o-e0000000001"),
        conversation: ConversationId::new("-1001:8"),
        author: Author::Human {
            id: HumanId::new(author),
        },
        surface,
        kind: InputKind::Text,
        text: "Hello".into(),
        attachments: Vec::new(),
        outcome: "in_flight".into(),
        phase: Phase::Accepted,
        obligation: None,
        refers_to: None,
        attempts: vec![Attempt {
            id: daimon_core::ids::AttemptId::new("a-e0000000003"),
            original: OriginalId::new("o-e0000000001"),
            turn: daimon_core::ids::TurnId::new("t-e0000000002"),
            via: AttemptVia::Submit,
            state: AttemptState::Pending,
            evidence: Vec::new(),
        }],
        answers: 0,
        receipts: Receipts {
            reception: Timestamp(3),
            ..Receipts::default()
        },
        dedup: Some(door.into()),
        answers_at: daimon_core::model::ReturnAddress {
            surface: Surface::Web,
            conversation: "-1001:8".into(),
            message: None,
        },
        client: None,
        commission: None,
        again: None,
        project: None,
        heard: None,
    }
}

// ---- what peers wrote over Matrix ------------------------------------

fn written(id: &str, author: Author, surface: Surface, text: &str) -> OriginalView {
    OriginalView {
        id: OriginalId::new(id),
        conversation: daimon_core::ids::ConversationId::new("-1001:8"),
        author,
        surface,
        kind: daimon_core::model::InputKind::Text,
        text: text.into(),
        attachments: Vec::new(),
        outcome: "queued".into(),
        phase: daimon_core::model::Phase::Queued,
        obligation: None,
        refers_to: None,
        attempts: Vec::new(),
        answers: 0,
        receipts: daimon_core::model::Receipts::default(),
        dedup: None,
        answers_at: daimon_core::model::ReturnAddress {
            surface: Surface::Web,
            conversation: "-1001:8".into(),
            message: None,
        },
        client: None,
        commission: None,
        again: None,
        project: None,
        heard: None,
    }
}

/// A being that is only in the app: what its person wrote there is in the
/// conversation, under the app's own id, with the turn that works on it from
/// its start and the end once the app has the answer. Neither what somebody
/// else wrote nor, on a being with Telegram, anything of the app is.
#[test]
fn what_the_person_wrote_in_the_app_is_in_its_stream() {
    let mut obs = observed(Vec::new());
    obs.originals = vec![asked("100", Surface::Web, "web:in-1")];
    obs.turns = vec![turn(2, false, None)];
    let seen = |obs: &Observation, human: &str, in_app: bool| {
        rows_of(obs, "-1001:8", "e", human, Timestamp(20), in_app)
    };
    let kinds = |rows: &[Row]| -> Vec<(String, Value)> {
        let short = |r: &Row| (format!("{}/{}", r.source, r.key), r.doc["event_id"].clone());
        rows.iter().map(short).collect()
    };
    let first = seen(&obs, "100", true);
    assert_eq!(
        kinds(&first),
        [
            ("core_originals/o-e0000000001".to_string(), json!("in-1")),
            (
                "core_originals/o-e0000000001:accepted:t-e0000000002".into(),
                json!("in-1")
            ),
            ("core_turns/t-e0000000002:running".into(), Value::Null),
        ]
    );
    assert_eq!(first[0].doc["channel"], "conversation");
    assert_eq!(first[0].text.as_deref(), Some("Hello"));
    // Answered: the Gateway has the answer, whose place is the general.
    obs.originals[0].outcome = "settled".into();
    obs.originals[0].receipts.publication = Some(Timestamp(12));
    obs.turns = vec![turn(
        2,
        false,
        Some(TurnResult::Completed {
            parts: Vec::new(),
            files: Vec::new(),
        }),
    )];
    let end = seen(&obs, "100", true);
    let answered = end.iter().find(|r| r.doc["published"] == true).unwrap();
    assert_eq!(answered.doc["event_id"], "in-1");
    let over = end.iter().find(|r| r.doc["status"] == "completed").unwrap();
    assert_eq!(over.at, 15, "it ends when it ended, not when it began");

    // On Telegram too, or by somebody else: as it was.
    assert!(
        seen(&obs, "100", false)
            .iter()
            .all(|r| r.source != "core_originals")
    );
    obs.originals = vec![asked("200", Surface::Web, "web:in-1")];
    assert!(
        seen(&obs, "100", true)
            .iter()
            .all(|r| r.source != "core_originals")
    );
    // By its own door: no Gateway shows it, on Telegram too.
    obs.originals = vec![asked("100", Surface::Web, "door:in-1")];
    obs.originals[0].answers_at.message = Some("door:in-1".into());
    let mine = seen(&obs, "100", false);
    assert_eq!(kinds(&mine), kinds(&seen(&obs, "100", true)));
    assert_eq!(mine[0].text.as_deref(), Some("Hello"));
    assert_eq!(mine[0].doc["client"], json!(null));
    obs.originals[0].client = daimon_core::model::ClientSurface::reported(
        &json!({"surface": "daimonapp", "device": "phone"}),
    );
    let client = &seen(&obs, "100", false)[0].doc["client"];
    assert_eq!(*client, json!({"surface": "daimonapp", "device": "phone"}));
    // One sent on to this Topic is there by the Gateway: only what becomes of it.
    obs.originals = vec![asked("100", Surface::Web, "instruction:i-1")];
    let sent = seen(&obs, "100", true);
    assert!(sent.iter().all(|r| r.kind != "original"));
    assert!(sent.iter().any(|r| r.doc["instruction"] == "i-1"));
}

/// What was said by voice is there by the Gateway, which has its words: it is
/// not there twice.
#[test]
fn what_the_gateway_shows_itself_is_not_written_again() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let there = |id: &str, session: i64| {
        let conn = ok(Connection::open(&path));
        ok(conn.execute(
            "INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at)
             VALUES(100,?2,'original','conversation_inputs',?1,'x')",
            params![id, session],
        ));
    };
    there("in-1", 5);
    // Of another conversation: that is not this one.
    there("in-2", 3);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    for (id, new) in [("in-1", 0), ("in-2", 1)] {
        let mut row = row("original", &format!("o-{id}"), 10);
        row.only = Only::Unless(id.into());
        assert_eq!(ok(w.write(&[row])).map(|d| d.new), Some(new), "{id}");
    }
}

/// A batch as the Gateway journals it (`batch_text`, and what it adds after).
fn batch(id: &str, lane: &str, offers: &Value) -> OriginalView {
    let shown = json!({"schema": "daimon.heartbeat-batch/v2", "return_id": id, "lane": lane, "offers": offers});
    let text = format!(
        "[Heartbeat batch {id}]\n\nA policy {{\n\n{}\n\nAnd a hint {{\n",
        serde_json::to_string_pretty(&shown).unwrap_or_default()
    );
    let name = if lane == "messaging" {
        PEER_MESSAGES
    } else {
        "heartbeat"
    };
    let author = Author::Module { name: name.into() };
    written(id, author, Surface::Internal, &text)
}

fn mail(id: &str, author: &str, text: &str) -> Value {
    json!({"key": format!("matrix-inbox:{id}"), "revision": "r", "evidence": {}, "message_id": id,
        "source": {"kind": "matrix_inbox", "text": text, "payload_state": "available",
            "author": {"being_ref": author, "embodiment_id": "embodiment:x"}}})
}

fn projected(originals: Vec<OriginalView>) -> Vec<Row> {
    let mut obs = observed(Vec::new());
    obs.originals = originals;
    rows(&obs, "-1001:8", "e", "100", Timestamp(20))
}

#[test]
fn each_mail_of_a_batch_is_its_peers_once_however_often_it_is_brought() {
    // Words that look like the batch itself are only the peer's words.
    let tricky = "Hello\n\n{\n\"schema\": \"daimon.heartbeat-batch/v2\", \"offers\": []}";
    let long = "é".repeat(TEXT_BOUND + 1);
    let first = [
        mail("m1", "dm:being:v1:B", tricky),
        mail("m2", "dm:being:v1:C", &long),
    ];
    let again = [
        first[1].clone(),
        mail("m3", "dm:being:v1:B", "Later"),
        // Neither its words nor whose they are is known.
        mail("m4", "dm:being:v1:B", " "),
        json!({"key": "matrix-inbox:m5", "source": {"text": "Whose?"}}),
        // A source of the same lane that no peer wrote.
        json!({"key": "report:9", "source": {"text": "A report", "author": {"being_ref": "x"}}}),
    ];
    let one = batch("o-e0000000001", "messaging", &json!(first));
    let two = batch("o-e0000000002", "messaging", &json!(again));
    let told = projected(vec![one.clone(), two.clone()]);
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let mut w = ok(Writer::new(&path, "100", "-1001:8"));
    // The second mail comes in both batches: the same row again, no conflict.
    let done = ok(w.write(&told)).unwrap_or_default();
    assert_eq!((done.new, done.replayed, done.conflicting), (3, 1, 0));
    let mut restarted = ok(Writer::new(&path, "100", "-1001:8"));
    let done = ok(restarted.write(&told)).unwrap_or_default();
    assert_eq!((done.new, done.replayed, done.conflicting), (0, 4, 0));
    let conn = ok(Connection::open(&path));
    let mut read =
        ok(conn.prepare("SELECT source_key,kind,text,doc FROM integrator_stream ORDER BY seq"));
    let got: Vec<(String, String, String, String)> =
        ok(ok(read.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))).collect());
    let of = |n: usize| -> (&str, &str, Value) {
        (&got[n].0, &got[n].2, ok(serde_json::from_str(&got[n].3)))
    };
    assert!(got.iter().all(|r| r.1 == "original"), "{got:?}");
    let doc = |id: &str, author: &str| {
        json!({"channel": "matrix", "role": "peer", "author": author, "message_id": id,
            "conversation": "-1001:8", "engine": "new"})
    };
    assert_eq!(
        of(0),
        ("100/-1001:8/matrix:m1", tricky, doc("m1", "dm:being:v1:B"))
    );
    assert_eq!(of(1).2["cut"], json!(true));
    assert_eq!(
        of(2),
        ("100/-1001:8/matrix:m3", "Later", doc("m3", "dm:being:v1:B"))
    );
}

/// The answer to a request, as the heartbeat brings it (`matrix_result`).
fn reply(id: &str, author: &str, text: &str) -> Value {
    json!({"key": format!("matrix:{id}"), "revision": "r", "evidence": {},
        "source": {"kind": "matrix_result", "text": text, "payload_state": null,
            "author": {"being_ref": author, "embodiment_id": "embodiment:x"}}})
}

#[test]
fn an_answer_to_a_request_is_the_same_row_as_its_mail() {
    let dir = ok(tempfile::tempdir());
    let path = store(dir.path(), true);
    let ana = "dm:being:v1:B";
    let one = json!([mail("r1", ana, "Answer 1"), reply("r2", ana, "Answer 2")]);
    let two = json!([reply("r1", ana, "Answer 1"), mail("r2", ana, "Answer 2")]);
    let told = projected(vec![
        batch("o-e0000000001", "messaging", &one),
        batch("o-e0000000002", "messaging", &two),
    ]);
    for (new, replayed) in [(2, 2), (0, 4)] {
        // The second time, after a restart.
        let mut w = ok(Writer::new(&path, "100", "-1001:8"));
        let done = ok(w.write(&told)).unwrap_or_default();
        assert_eq!(
            (done.new, done.replayed, done.conflicting),
            (new, replayed, 0)
        );
    }
    let keys: Vec<_> = told.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, ["matrix:r1", "matrix:r2", "matrix:r1", "matrix:r2"]);
}

#[test]
fn what_no_peer_wrote_over_matrix_stays_out() {
    let offers = json!([mail("m1", "dm:being:v1:B", "Hello")]);
    // Another lane, another conversation, one that a handover brought, and
    // what another body asks (`/we`), whatever they carry.
    let other = batch("o-e0000000001", "review", &offers);
    let mut elsewhere = batch("o-e0000000002", "messaging", &offers);
    elsewhere.conversation = daimon_core::ids::ConversationId::new("-1001:9");
    let moved = batch("o-tg7", "messaging", &offers);
    let asks = Author::Session {
        id: "matrix:x".into(),
        name: None,
        request: "r".into(),
        parent: None,
        depth: 0,
        arbiter: false,
        words: None,
    };
    let asked = written("o-e0000000003", asks, Surface::Internal, "Is it ready?");
    assert_eq!(projected(vec![other, elsewhere, moved, asked]), []);
}

#[test]
fn a_tribu_request_is_a_peers_with_its_phases_and_without_the_note() {
    // Words that quote the note are only words.
    let note = words::TRIBE_NOTE;
    let words = format!("@one what is new?{note}, it said");
    let text = format!("{words}{note} from public Tribu (Matrix), ...]");
    // An earlier entry kept it under the paired human's own identifier.
    for id in [TRIBE_MEMBER, "100"] {
        let author = Author::Human {
            id: daimon_core::ids::HumanId::new(id),
        };
        let told = projected(vec![written(
            "o-e0000000001",
            author,
            Surface::Matrix,
            &text,
        )]);
        assert_eq!(
            told.iter().map(|r| r.kind).collect::<Vec<_>>(),
            ["original", "status"]
        );
        assert_eq!(told[0].text.as_deref(), Some(words.as_str()));
        let doc = &told[0].doc;
        assert_eq!(
            (&doc["role"], &doc["author"], &doc["channel"]),
            (&json!("peer"), &json!(TRIBE_MEMBER), &json!("matrix"))
        );
    }
}

/// #2189: what a microphone heard is there as what comes in, with where it was
/// heard; nothing says that the person wrote it. Any other module's is not.
#[test]
fn what_was_heard_comes_in_with_its_origin() {
    let name = "heard, on somebody else's words".into();
    let by = Author::Module { name };
    let mut o = written("o-e0000000001", by, Surface::Internal, "Are you there?");
    let mut obs = observed(Vec::new());
    obs.originals = vec![o.clone()];
    let seen = |obs: &Observation| rows(obs, "-1001:8", "e", "100", Timestamp(20));
    assert!(seen(&obs).is_empty());
    let heard = json!({"place": "kitchen", "microphone": "table", "at": 1_798_000_000_000_u64,
        "seems": "Ana", "sure": 0.82});
    o.heard = Some(ok(serde_json::from_value(heard.clone())));
    o.kind = daimon_core::model::InputKind::VoiceTranscript;
    obs.originals = vec![o];
    let rows = seen(&obs);
    assert_eq!(rows[0].text.as_deref(), Some("Are you there?"));
    assert_eq!(
        rows[0].doc,
        json!({"channel": "heard", "role": "peer", "client": {"surface": "heard"}, "heard": heard,
            "input_id": "o-e0000000001", "update_id": null, "conversation": "-1001:8",
            "engine": "new", "voice": true})
    );
    assert_eq!(rows[1].key, "o-e0000000001:queued:-");
}
