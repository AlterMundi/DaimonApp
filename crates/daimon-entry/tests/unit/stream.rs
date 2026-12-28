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
        only: Only::Always,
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

use daimon_core::model::DeliveryState;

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
    assert_eq!(write(&mut w, true, ended.clone()).new, 1);
    let all = [&live[..], &["t-e0000000002:completed"]].concat();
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
