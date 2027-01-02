//! Old-engine admission under the engine flag (core M4; cross-check of
//! 2026-12-13, items 2 and 11): routes that mutate a conversation hold a
//! direct admission for the whole operation, retained returns are handed
//! once by their stable id, and the journal keeps a conversation's order.
use super::*;
use crate::engine_flag::{EngineFlag, EngineFlagConfig, key, now};
use daimon_engine_flag::{Engine, EntryPoint, FlagStore, IngressKind, WriterEvidence};
use serde_json::{Value, json};
use std::sync::Mutex as StdMutex;
use tempfile::{NamedTempFile, TempDir};

const A: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 7,
};
const B: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 8,
};

/// An app whose engine flag engages every conversation, and the handover
/// driver's view of the same flag store.
pub(super) fn flagged_app() -> (App, NamedTempFile, TempDir, FlagStore) {
    flagged_app_cross(false)
}

/// As [`flagged_app`], with requests across engines on or off.
fn flagged_app_cross(cross_engine: bool) -> (App, NamedTempFile, TempDir, FlagStore) {
    let (mut app, db) = super::tests::sample_app();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
        store: path.clone(),
        topics: vec!["*".into()],
        cross_engine,
        doors: Default::default(),
        old_engine_off: false,
        global_stop: None,
        goes_on: Default::default(),
        new_topic_door: None,
    }))
    .unwrap()
    .into();
    let flag = shared.engine_flag.clone();
    shared.store.set_engine_flag(flag).unwrap();
    for k in [A, B] {
        shared
            .store
            .ensure_session(k, 100, &shared.session_defaults)
            .unwrap();
    }
    (app, db, dir, FlagStore::open(&path).unwrap())
}

/// Takes handover `id` one step further: 1 = at rest ... 6 = verified.
fn advance(driver: &mut FlagStore, id: &str, step: usize) {
    let t = now();
    match step {
        1 => driver.at_rest(id, t).map(drop),
        2 => driver
            .writer_yielded(id, Some(WriterEvidence::NotDeclared), t)
            .map(drop),
        3 => driver.exported(id, "digest", t).map(drop),
        4 => driver.positioned(id, t).map(drop),
        5 => driver.imported(id, t).map(drop),
        6 => driver.verified(id, true, t).map(drop),
        _ => unreachable!(),
    }
    .unwrap();
}

/// No direct admission of `k` is left: a new handover reaches rest.
fn released(driver: &mut FlagStore, k: SessionKey) {
    let h = driver.begin(&key(k), Engine::New, now(), 60_000).unwrap();
    driver.at_rest(&h.id, now()).unwrap();
    driver.abort(&h.id, "test", now()).unwrap();
}

fn refused(result: Result<Value>) {
    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("being handed over"), "{error}");
}

fn phase(db: &NamedTempFile, dedup: &str) -> String {
    rusqlite::Connection::open(db.path())
        .unwrap()
        .query_row(
            "SELECT phase FROM engine_flag_returns WHERE dedup=?1",
            [dedup],
            |r| r.get(0),
        )
        .unwrap()
}

fn returns(db: &NamedTempFile) -> Vec<String> {
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    let mut q = conn
        .prepare("SELECT dedup FROM engine_flag_returns ORDER BY dedup")
        .unwrap();
    q.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// A worker of `k` whose queue the test reads; `None` when it is gone (its
/// receiver dropped: every send hands the turn back).
async fn worker(
    app: &App,
    k: SessionKey,
    live: bool,
) -> Option<mpsc::UnboundedReceiver<QueuedTurn>> {
    let (sender, receiver) = mpsc::unbounded_channel();
    app.workers.lock().await.insert(
        k,
        SessionWorkerHandle {
            sender,
            cancel: Arc::new(StdMutex::new(None)),
            steer: Arc::new(StdMutex::new(None)),
        },
    );
    live.then_some(receiver)
}

fn queued(receiver: &mut mpsc::UnboundedReceiver<QueuedTurn>) -> Vec<String> {
    std::iter::from_fn(|| receiver.try_recv().ok())
        .map(|turn| turn.request.prompt)
        .collect()
}

#[tokio::test]
async fn owner_socket_commands_of_one_conversation_hold_the_direct_right_and_release_it() {
    let (app, _db, _dir, mut driver) = flagged_app();
    let commands = [
        "topics own-goal-allowed 100 7",
        "topics own-goal-withdraw 100 7",
        "topics console-output 100 7 0193b0f4-58c1-7000-8000-000000000001 aGk=",
        "attach-active 100 7 native-thread native-turn",
    ];
    let h = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    for step in 0..=6 {
        if step > 0 {
            advance(&mut driver, &h.id, step);
        }
        for command in commands {
            refused(stopping::command(&app, 100, command, None).await);
        }
    }
    driver.abort(&h.id, "test", now()).unwrap();
    // Admitted now; whatever the outcome (an answer, or a later failure: no
    // interaction profile, no native server), the admission is released.
    for command in commands {
        if let Err(error) = stopping::command(&app, 100, command, None).await {
            let error = format!("{error:#}");
            assert!(!error.contains("being handed over"), "{error}");
        }
        released(&mut driver, A);
    }
}

#[tokio::test]
async fn controller_calls_hold_the_direct_right_and_release_it() {
    let (app, _db, _dir, mut driver) = flagged_app();
    controller::test_lease(&app.shared, "token", A, 100);
    let call = r#"{"token":"token","operation":"capabilities","arguments":{}}"#;
    let h = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    for step in 0..=6 {
        if step > 0 {
            advance(&mut driver, &h.id, step);
        }
        refused(controller::command(&app, 100, call).await);
    }
    driver.abort(&h.id, "test", now()).unwrap();
    // Admitted; no execution of the lease's turn: refused after admission,
    // which is released.
    let error = format!(
        "{:#}",
        controller::command(&app, 100, call).await.unwrap_err()
    );
    assert!(!error.contains("being handed over"), "{error}");
    released(&mut driver, A);
}

#[tokio::test]
async fn a_retained_return_waits_for_a_handover_and_is_handed_once_after_it() {
    let (app, db, _dir, mut driver) = flagged_app();
    let mut receiver = worker(&app, A, true).await.unwrap();
    app.shared
        .store
        .engine_flag_return_retain(A, 100, "ret:1", "first return")
        .unwrap();
    let h = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    for step in 0..=6 {
        if step > 0 {
            advance(&mut driver, &h.id, step);
        }
        telegram_ingress::deliver_flag_returns(&app).await;
        assert!(queued(&mut receiver).is_empty());
        assert_eq!(phase(&db, "ret:1"), "retained");
    }
    driver.abort(&h.id, "test", now()).unwrap();
    telegram_ingress::deliver_flag_returns(&app).await;
    telegram_ingress::deliver_flag_returns(&app).await;
    let handed = queued(&mut receiver);
    assert_eq!(handed.len(), 1);
    assert!(handed[0].contains("first return"));
    // In the worker's channel only: not yet submitted.
    assert_eq!(phase(&db, "ret:1"), "queued");
    released(&mut driver, A);
}

#[tokio::test]
async fn a_return_its_worker_handed_back_stays_retained_and_is_handed_once_later() {
    let (app, db, _dir, mut driver) = flagged_app();
    assert!(worker(&app, A, false).await.is_none());
    app.shared
        .store
        .engine_flag_return_retain(A, 100, "ret:2", "second return")
        .unwrap();
    telegram_ingress::deliver_flag_returns(&app).await;
    // Known unsent: the same row (same id) is retained again.
    assert_eq!(phase(&db, "ret:2"), "retained");
    assert_eq!(returns(&db), ["ret:2"]);
    released(&mut driver, A);
    let mut receiver = worker(&app, A, true).await.unwrap();
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    let handed = queued(&mut receiver);
    assert_eq!(handed.len(), 1);
    assert!(handed[0].contains("second return"));
    assert_eq!(phase(&db, "ret:2"), "queued");
}

#[tokio::test]
async fn a_return_its_worker_drops_for_a_new_admission_epoch_is_retained_and_handed_once_later() {
    let (app, db, _dir, _driver) = flagged_app();
    let mut receiver = worker(&app, A, true).await.unwrap();
    app.shared
        .store
        .engine_flag_return_retain(A, 100, "ret:3", "third return")
        .unwrap();
    telegram_ingress::deliver_flag_returns(&app).await;
    let turn = receiver.try_recv().unwrap();
    assert_eq!(turn.flag_return.as_deref(), Some("ret:3"));
    assert_eq!(phase(&db, "ret:3"), "queued");
    // A Stop between the channel and the worker gives a new admission epoch:
    // the worker drops the turn before its submission point.
    app.shared
        .store
        .save_bot_state("stop_admission_epoch:100", "after-stop")
        .unwrap();
    let cancel = Arc::new(StdMutex::new(None));
    let steer = Arc::new(StdMutex::new(None));
    let result = turns::process_turn(app.clone(), cancel, steer, turn, None, None).await;
    super::flag_return_outcome(&app.shared, "ret:3", &result);
    assert_eq!(phase(&db, "ret:3"), "retained");
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    let handed: Vec<QueuedTurn> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
    assert_eq!(handed.len(), 1);
    assert_eq!(handed[0].admission_epoch, "after-stop");
    assert_eq!(phase(&db, "ret:3"), "queued");
}

#[tokio::test]
async fn a_return_in_the_channel_when_a_handover_reaches_rest_never_reaches_submission_here() {
    let (app, db, _dir, mut driver) = flagged_app();
    let mut receiver = worker(&app, A, true).await.unwrap();
    app.shared
        .store
        .engine_flag_return_retain(A, 100, "ret:9", "ninth return")
        .unwrap();
    telegram_ingress::deliver_flag_returns(&app).await;
    let turn = receiver.try_recv().unwrap();
    // R2 begins and reaches rest while the turn waits in the channel: the
    // hand-off's admission is gone, so nothing holds the rest.
    let h = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    driver.at_rest(&h.id, now()).unwrap();
    let cancel = Arc::new(StdMutex::new(None));
    let steer = Arc::new(StdMutex::new(None));
    let result = turns::process_turn(app.clone(), cancel, steer, turn, None, None).await;
    super::flag_return_outcome(&app.shared, "ret:9", &result);
    assert_eq!(phase(&db, "ret:9"), "retained");
    telegram_ingress::deliver_flag_returns(&app).await;
    assert!(queued(&mut receiver).is_empty());
    // The handover is aborted: the return is handed once more, only once.
    driver.abort(&h.id, "test", now()).unwrap();
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    assert_eq!(queued(&mut receiver).len(), 1);
    assert_eq!(phase(&db, "ret:9"), "queued");
}

#[tokio::test]
async fn at_a_restart_a_return_in_the_channel_is_retained_and_one_past_submission_is_uncertain() {
    let (app, db, _dir, _driver) = flagged_app();
    let mut receiver = worker(&app, A, true).await.unwrap();
    let store = &app.shared.store;
    for (dedup, text) in [("ret:4", "fourth"), ("ret:5", "fifth")] {
        store
            .engine_flag_return_retain(A, 100, dedup, text)
            .unwrap();
    }
    telegram_ingress::deliver_flag_returns(&app).await;
    assert_eq!(queued(&mut receiver).len(), 2);
    // The worker reached ret:5's submission point; then the process died.
    assert!(
        store
            .engine_flag_return_move("ret:5", ",handing,queued,", "submitting")
            .unwrap()
    );
    assert_eq!(store.engine_flag_returns_recover().unwrap(), ["ret:5"]);
    assert_eq!(phase(&db, "ret:4"), "retained");
    assert_eq!(phase(&db, "ret:5"), "uncertain");
    let mut receiver = worker(&app, A, true).await.unwrap();
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    let handed = queued(&mut receiver);
    assert_eq!(handed.len(), 1);
    assert!(handed[0].contains("fourth"));
}

#[tokio::test]
async fn a_return_past_its_submission_point_ends_by_its_turns_outcome() {
    let (app, db, _dir, _driver) = flagged_app();
    let store = &app.shared.store;
    let cases: [(&str, Result<()>, &str); 3] = [
        ("ret:6", Ok(()), "submitted"),
        (
            "ret:7",
            Err(anyhow::anyhow!("failed after submission")),
            "uncertain",
        ),
        (
            "ret:8",
            Err(anyhow::Error::new(crate::codex::NativeInputNotSubmitted)),
            "retained",
        ),
    ];
    for (dedup, result, expected) in cases {
        store.engine_flag_return_retain(A, 100, dedup, "x").unwrap();
        for (from, to) in [
            (",retained,", "handing"),
            (",handing,", "queued"),
            (",queued,", "submitting"),
        ] {
            assert!(store.engine_flag_return_move(dedup, from, to).unwrap());
        }
        super::flag_return_outcome(&app.shared, dedup, &result);
        assert_eq!(phase(&db, dedup), expected);
    }
}

#[tokio::test]
async fn sixteen_returns_of_conversations_not_served_here_do_not_starve_the_next() {
    let (app, db, _dir, mut driver) = flagged_app();
    const C: SessionKey = SessionKey {
        chat_id: 100,
        thread_id: 9,
    };
    let mut receiver = worker(&app, A, true).await.unwrap();
    // C is being handed over: none of its returns may be handed here.
    driver.begin(&key(C), Engine::New, now(), 60_000).unwrap();
    for n in 0..16 {
        app.shared
            .store
            .engine_flag_return_retain(C, 100, &format!("ret:c{n:02}"), "for C")
            .unwrap();
    }
    app.shared
        .store
        .engine_flag_return_retain(A, 100, "ret:a", "for A")
        .unwrap();
    telegram_ingress::deliver_flag_returns(&app).await;
    assert_eq!(queued(&mut receiver).len(), 1);
    assert_eq!(phase(&db, "ret:a"), "queued");
    for n in 0..16 {
        assert_eq!(phase(&db, &format!("ret:c{n:02}")), "retained");
    }
}

#[tokio::test]
async fn a_recoverable_journal_failure_holds_its_conversation_and_others_advance() {
    let (app, db, _dir, mut driver) = flagged_app();
    let _a = worker(&app, A, true).await;
    let _b = worker(&app, B, true).await;
    // Journaled for this engine during handovers that are then aborted.
    let ha = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    let hb = driver.begin(&key(B), Engine::New, now(), 60_000).unwrap();
    for (k, entry, kind, dedup, payload) in [
        (
            A,
            EntryPoint::Web,
            IngressKind::Human,
            "web:a1",
            json!({"submit": "{}"}),
        ),
        (
            A,
            EntryPoint::Mailbox,
            IngressKind::Return,
            "mail:a2",
            json!({"text": "A second"}),
        ),
        (
            B,
            EntryPoint::Mailbox,
            IngressKind::Return,
            "mail:b1",
            json!({"text": "B first"}),
        ),
    ] {
        driver
            .admit(&key(k), Engine::New, entry, kind, dedup, &payload, now())
            .unwrap();
    }
    driver.abort(&ha.id, "test", now()).unwrap();
    driver.abort(&hb.id, "test", now()).unwrap();
    // A's first item fails recoverably (no entry profile yet): A's second
    // item waits behind it, B's advances; the same on the retry.
    for _ in 0..2 {
        telegram_ingress::engine_flag_pass(&app).await;
        assert_eq!(returns(&db), ["mail:b1"]);
    }
}

/// A journal row of the flag store, as the test reads or damages it.
fn flag_db(dir: &TempDir) -> rusqlite::Connection {
    rusqlite::Connection::open(dir.path().join("flag.sqlite")).unwrap()
}

/// A Telegram API that accepts every call (a sent message is message 1), and
/// the calls it received, in order (method and body).
pub(super) async fn telegram_stub() -> (String, Arc<StdMutex<Vec<String>>>) {
    telegram_that_refuses(Default::default()).await
}

/// The same, which first answers so many messages with that it takes none for a
/// second.
async fn telegram_that_refuses(
    messages: Arc<std::sync::atomic::AtomicUsize>,
) -> (String, Arc<StdMutex<Vec<String>>>) {
    let calls = Arc::new(StdMutex::new(Vec::new()));
    let log = calls.clone();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (log, messages) = (log.clone(), messages.clone());
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let Ok(n) = socket.read(&mut buffer).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&request);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&request);
                let method = text.split_whitespace().nth(1).unwrap_or_default();
                let method = method.rsplit('/').next().unwrap_or_default().to_string();
                let sent = text.split("\r\n\r\n").nth(1).unwrap_or_default();
                use std::sync::atomic::Ordering::SeqCst;
                let less = |left: usize| left.checked_sub(1);
                let (status, body) = if method == "sendMessage"
                    && messages.fetch_update(SeqCst, SeqCst, less).is_ok()
                {
                    log.lock().unwrap().push(format!("refused {sent}"));
                    (
                        "429 Too Many Requests",
                        r#"{"ok":false,"error_code":429,"description":"Too Many Requests: retry after 1","parameters":{"retry_after":1}}"#,
                    )
                } else {
                    log.lock().unwrap().push(format!("{method} {sent}"));
                    (
                        "200 OK",
                        r#"{"ok":true,"result":{"message_id":1,"date":0,"chat":{"id":100,"type":"supergroup"}}}"#,
                    )
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    (format!("http://{address}"), calls)
}

fn tg_update(k: SessionKey, update: i64, text: &str) -> Value {
    json!({"update_id": update, "message": {
        "message_id": update, "message_thread_id": k.thread_id,
        "chat": {"id": k.chat_id, "type": "supergroup", "is_forum": true},
        "from": {"id": 100, "is_bot": false, "first_name": "Human"}, "text": text}})
}

/// SabioGPT review of #1576 (blocking): when the items this engine already
/// reserved cannot be read, a pass claims nothing new, so a later human
/// message never passes a reserved Stop; once readable, the Stop runs first.
#[test]
fn an_unreadable_reserved_stop_holds_every_fresh_claim_and_then_runs_first() {
    // The whole ingress pass (Stop, then a human turn) runs on this test's
    // stack; debug builds need more than the 2 MiB default on CI runners.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(an_unreadable_reserved_stop_body());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn an_unreadable_reserved_stop_body() {
    let (mut app, db, dir, mut driver) = flagged_app();
    // A local Telegram API that accepts the Stop's status message.
    let (api, calls) = telegram_stub().await;
    // A local Codex that answers its login status, so the human message's
    // authentication check needs no host binary or credentials.
    use std::os::unix::fs::PermissionsExt;
    let codex_dir = tempfile::tempdir().unwrap();
    let codex = codex_dir.path().join("codex");
    std::fs::write(
        &codex,
        "#!/bin/sh\nif [ \"$1 $2\" = \"login status\" ]; then echo 'Logged in via local test'; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.telegram = TelegramClient::new("test-token".into(), api);
    shared.codex = CodexRunner::new(codex);
    let mut receiver = worker(&app, A, true).await.unwrap();
    // A bare /stop journaled for this engine and reserved by it (claimed, not
    // yet applied), as after a crash or an aborted outbound move.
    let h = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    driver
        .admit(
            &key(A),
            Engine::New,
            EntryPoint::Telegram,
            IngressKind::Control,
            "tg:1",
            &tg_update(A, 1, "/stop"),
            now(),
        )
        .unwrap();
    driver.abort(&h.id, "test", now()).unwrap();
    let reserved = app.shared.engine_flag.claim(50).unwrap();
    assert_eq!(reserved.len(), 1);
    // A later human message of the same conversation, not yet claimed.
    let h = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    driver
        .admit(
            &key(A),
            Engine::New,
            EntryPoint::Telegram,
            IngressKind::Human,
            "tg:2",
            &tg_update(A, 2, "after the stop"),
            now(),
        )
        .unwrap();
    driver.abort(&h.id, "test", now()).unwrap();
    // One read failure of the reserved items.
    let flag = flag_db(&dir);
    let entry: String = flag
        .query_row("SELECT entry FROM journal WHERE dedup='tg:1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    flag.execute(
        "UPDATE journal SET entry='unreadable' WHERE dedup='tg:1'",
        [],
    )
    .unwrap();
    assert!(app.shared.engine_flag.unapplied().is_err());
    Box::pin(telegram_ingress::engine_flag_pass(&app)).await;
    // Zero native work: nothing claimed, taken or queued.
    let unclaimed: Option<String> = flag
        .query_row("SELECT taken_by FROM journal WHERE dedup='tg:2'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(unclaimed, None);
    let taken: i64 = rusqlite::Connection::open(db.path())
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM incoming_updates WHERE update_id IN (1,2)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(taken, 0);
    assert!(queued(&mut receiver).is_empty());
    assert!(calls.lock().unwrap().is_empty());
    // Readable again: the Stop is applied first (its reply is the first call),
    // then the human message.
    flag.execute("UPDATE journal SET entry=?1 WHERE dedup='tg:1'", [&entry])
        .unwrap();
    Box::pin(telegram_ingress::engine_flag_pass(&app)).await;
    // The Stop's reply is the first Telegram call. The human message is then
    // admitted as native work (below); any status it sends comes after.
    let calls = calls.lock().unwrap().clone();
    assert!(!calls.is_empty(), "{calls:#?}");
    assert!(calls[0].contains("No active turn"), "{calls:#?}");
    assert!(
        calls[1..].iter().all(|c| !c.contains("No active turn")),
        "{calls:#?}"
    );
    assert_eq!(queued(&mut receiver).len(), 1);
    let applied: i64 = flag
        .query_row(
            "SELECT COUNT(*) FROM journal WHERE applied=1 AND dedup IN ('tg:1','tg:2')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(applied, 2);
}

/// SabioGPT review of #1576 (P1): a worker's direct admission for a retained
/// return is guarded from the moment it is granted, so a phase update that
/// fails or matches no row returns the conversation to rest at once.
#[tokio::test]
async fn a_failed_or_empty_submission_phase_update_releases_the_direct_admission() {
    let (app, db, _dir, mut driver) = flagged_app();
    let mut receiver = worker(&app, A, true).await.unwrap();
    for (dedup, fail) in [("ret:empty", false), ("ret:fail", true)] {
        app.shared
            .store
            .engine_flag_return_retain(A, 100, dedup, "x")
            .unwrap();
        telegram_ingress::deliver_flag_returns(&app).await;
        let turn = receiver.try_recv().unwrap();
        assert_eq!(turn.flag_return.as_deref(), Some(dedup));
        let conn = rusqlite::Connection::open(db.path()).unwrap();
        if fail {
            conn.execute_batch(
                "CREATE TRIGGER fail_phase BEFORE UPDATE ON engine_flag_returns
                 BEGIN SELECT RAISE(ABORT, 'injected phase failure'); END;",
            )
            .unwrap();
        } else {
            // Zero matched rows: the return is no longer handing or queued.
            assert!(
                app.shared
                    .store
                    .engine_flag_return_move(dedup, ",queued,", "submitted")
                    .unwrap()
            );
        }
        let cancel = Arc::new(StdMutex::new(None));
        let steer = Arc::new(StdMutex::new(None));
        let result = turns::process_turn(app.clone(), cancel, steer, turn, None, None).await;
        if fail {
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.contains("injected phase failure"), "{error}");
            conn.execute_batch("DROP TRIGGER fail_phase;").unwrap();
        } else {
            result.unwrap();
        }
        // Back to rest: a new handover reaches it.
        released(&mut driver, A);
        assert!(queued(&mut receiver).is_empty());
    }
}

/// The new core's conversation that consults `A` (rewrite entry).
const REWRITE: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 77,
};

/// A consultation of `A` from the new core: its obligation in the ledger,
/// retained here under `obligation:<id>`. Its dedup.
fn consultation(app: &App, id: &str, text: &str) -> String {
    app.shared
        .engine_flag
        .register_obligation(&crate::engine_flag::obligation(
            id,
            REWRITE,
            A,
            &format!("instr-{id}"),
            "epoch",
        ))
        .unwrap();
    let dedup = format!("obligation:{id}");
    app.shared
        .store
        .engine_flag_return_retain(A, 100, &dedup, text)
        .unwrap();
    dedup
}

/// The ledger events of obligation `id`: (event id, body).
fn ledger_events(dir: &TempDir, id: &str) -> Vec<(String, Value)> {
    let db = flag_db(dir);
    let mut q = db
        .prepare(
            "SELECT event_id, body FROM obligation_events WHERE obligation=?1 ORDER BY event_id",
        )
        .unwrap();
    q.query_map([id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            serde_json::from_str(&r.get::<_, String>(1)?).unwrap(),
        ))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

/// Rewrite entry (#1582) on #1576's hand-off: with requests across engines
/// off, a consultation is refused before the ownership check (here, while a
/// handover holds the conversation), with one refusal event, its row closed
/// `retained` -> `answered`; it never reaches a worker and holds none of
/// the conversation's later returns.
#[tokio::test]
async fn a_consultation_with_cross_engine_off_is_refused_before_the_ownership_check() {
    let (app, db, dir, mut driver) = flagged_app_cross(false);
    let mut receiver = worker(&app, A, true).await.unwrap();
    let dedup = consultation(&app, "c1", "What is the build status?");
    let h = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    assert!(queued(&mut receiver).is_empty());
    assert_eq!(phase(&db, &dedup), "answered");
    let events = ledger_events(&dir, "c1");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, "c1:final_unconfirmed:refused");
    assert!(
        events[0].1["text"]
            .as_str()
            .unwrap()
            .contains("does not take requests from the new engine"),
        "{events:?}"
    );
    driver.abort(&h.id, "test", now()).unwrap();
    app.shared
        .store
        .engine_flag_return_retain(A, 100, "ret:after", "a later return")
        .unwrap();
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    let handed = queued(&mut receiver);
    assert_eq!(handed.len(), 1, "{handed:?}");
    assert!(handed[0].contains("a later return"));
    assert_eq!(ledger_events(&dir, "c1").len(), 1);
}

/// Rewrite entry (#1582) on #1576's hand-off: with requests across engines
/// on, a consultation is handed by its stable id with a prompt naming its
/// obligation; once its turn ended (`submitted`, or `uncertain` after a
/// failure past submission) its answer is one ledger event, emitted once.
#[tokio::test]
async fn a_consultation_with_cross_engine_on_is_answered_once_after_its_turn() {
    let (app, db, dir, _driver) = flagged_app_cross(true);
    let mut receiver = worker(&app, A, true).await.unwrap();
    let store = &app.shared.store;
    let ok = consultation(&app, "c2", "What is the build status?");
    let failed = consultation(&app, "c3", "And the deploy?");
    telegram_ingress::deliver_flag_returns(&app).await;
    let handed: Vec<QueuedTurn> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
    assert_eq!(handed.len(), 2);
    assert_eq!(handed[0].flag_return.as_deref(), Some(ok.as_str()));
    assert!(handed[0].request.prompt.contains("[obligation c2]"));
    assert!(
        handed[0]
            .request
            .prompt
            .contains("What is the build status?")
    );
    assert!(handed[1].request.prompt.contains("[obligation c3]"));
    assert_eq!(phase(&db, &ok), "queued");
    let session: i64 = rusqlite::Connection::open(db.path())
        .unwrap()
        .query_row(
            "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            [A.chat_id, A.thread_id],
            |r| r.get(0),
        )
        .unwrap();
    // Each turn passes its submission point, runs and ends.
    for (turn, (status, answer, result)) in handed.iter().zip([
        ("completed", Some("All green."), Ok(())),
        (
            "failed",
            None,
            Err(anyhow::anyhow!("failed after submission")),
        ),
    ]) {
        let dedup = turn.flag_return.as_deref().unwrap();
        assert!(
            store
                .engine_flag_return_move(dedup, ",queued,", "submitting")
                .unwrap()
        );
        // Not answered while its turn runs.
        telegram_ingress::answer_flag_obligations(&app);
        assert_eq!(phase(&db, dedup), "submitting");
        // Its local turn is recorded linked to it (item 5 of the #1582
        // review), as the worker records it.
        let local = store
            .record_turn_started_mode(session, &turn.request, None, Some(dedup))
            .unwrap();
        store.record_turn_finished(local, status, answer).unwrap();
        super::flag_return_outcome(&app.shared, dedup, &result);
    }
    // The completed one may already be answered (the pass above, while the
    // second ran); the failed one ended past its submission point.
    assert!(["submitted", "answered"].contains(&phase(&db, &ok).as_str()));
    assert_eq!(phase(&db, &failed), "uncertain");
    for _ in 0..3 {
        telegram_ingress::answer_flag_obligations(&app);
    }
    assert_eq!(phase(&db, &ok), "answered");
    assert_eq!(phase(&db, &failed), "answered");
    let answered = ledger_events(&dir, "c2");
    assert_eq!(answered.len(), 1, "{answered:?}");
    assert_eq!(answered[0].1["text"], "All green.");
    assert_eq!(answered[0].1["answer"], "All green.");
    let unanswered = ledger_events(&dir, "c3");
    assert_eq!(unanswered.len(), 1, "{unanswered:?}");
    assert!(
        unanswered[0].1["text"]
            .as_str()
            .unwrap()
            .contains("ended failed without an answer"),
        "{unanswered:?}"
    );
    assert!(unanswered[0].1.get("answer").is_none());
}

/// #1580's stop fence with #1582's refusal: while requests across engines
/// are off, a consultation to a topic stopped here is still refused (and
/// closed) at once, so the asking side never waits on that stop; an ordinary
/// return of the topic stays held by the stop.
#[tokio::test]
async fn a_consultation_to_a_stopped_topic_is_refused_while_its_returns_wait() {
    let (app, db, dir, _driver) = flagged_app_cross(false);
    let mut receiver = worker(&app, A, true).await.unwrap();
    let id = "core-stop-100-7-1";
    let doc = json!({"id": id, "human": 100, "phase": "stopped", "scope": "topic", "targets": [{
        "key": {"chat_id": 100, "thread_id": 7}, "native": null, "was_busy": false, "before": null,
        "paused": null, "phase": "native_stopped", "reason": "stopped on the new engine",
        "resume_turn": null, "physical": null}]});
    rusqlite::Connection::open(db.path())
        .unwrap()
        .execute(
            "INSERT INTO stop_operations(id,human,nonce,phase,document) VALUES(?1,100,?1,'stopped',?2)",
            rusqlite::params![id, doc.to_string()],
        )
        .unwrap();
    assert!(app.shared.store.stop_fenced(A).unwrap());
    app.shared
        .store
        .engine_flag_return_retain(A, 100, "ret:held", "held by the stop")
        .unwrap();
    let dedup = consultation(&app, "c4", "Are you there?");
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    assert!(queued(&mut receiver).is_empty());
    assert_eq!(phase(&db, &dedup), "answered");
    assert_eq!(phase(&db, "ret:held"), "retained");
    let events = ledger_events(&dir, "c4");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, "c4:final_unconfirmed:refused");
}

/// A conversation with a heartbeat over one owned report, and its first batch.
fn heartbeat_batch(app: &App, k: SessionKey) -> (NamedTempFile, crate::store::ReturnDispatch) {
    let report = NamedTempFile::new().unwrap();
    std::fs::write(
        report.path(),
        br#"{"offers":[{"incident_id":"i-1","severity":"high","producer_id":"Eko"}]}"#,
    )
    .unwrap();
    let store = &app.shared.store;
    store.set_session_codex_thread(k, "native-entry").unwrap();
    store.configure_test_report_heartbeat(100, k, report.path());
    let selected = store.heartbeat_produce(100, k).unwrap().unwrap();
    (report, selected)
}

/// #1785: the new core owns the heartbeat's conversation. Its batch is
/// journaled once, self-contained, and never reaches a native turn here;
/// once the new core's entry applied it, it is reviewed and the lane moves on.
#[tokio::test]
async fn a_heartbeat_batch_of_a_new_core_conversation_is_journaled_not_a_native_turn() {
    let (app, _db, dir, mut driver) = flagged_app();
    let mut receiver = worker(&app, A, true).await.unwrap();
    let (_report, selected) = heartbeat_batch(&app, A);
    driver.assign(&key(A), Engine::New, now()).unwrap();
    workflows::deliver(&app, selected.clone()).await.unwrap();
    assert!(queued(&mut receiver).is_empty(), "no native turn here");
    let journal = driver.journal(&key(A)).unwrap();
    assert_eq!(journal.len(), 1, "{journal:?}");
    let item = &journal[0];
    assert_eq!(
        (item.entry, item.kind),
        (EntryPoint::Heartbeat, IngressKind::Return)
    );
    assert!(
        item.dedup
            .starts_with(&format!("heartbeat:{}:", selected.id))
    );
    let text = item.payload["text"].as_str().unwrap();
    assert!(text.contains("i-1") && text.contains("Eko"), "{text}");
    assert!(text.contains("matrix_chat"), "{text}");
    assert!(!text.contains("heartbeat_reported"), "{text}");
    assert_eq!(item.payload["heartbeat"]["return_id"], selected.id.as_str());
    assert_eq!(item.payload["dedup"], item.dedup.as_str());
    let store = &app.shared.store;
    assert_eq!(store.heartbeat_journaled_returns(100, A).unwrap().len(), 1);

    // Not applied yet: nothing is reviewed.
    new_core::settle_heartbeat(&app, 100, A).unwrap();
    assert_eq!(store.heartbeat_journaled_returns(100, A).unwrap().len(), 1);
    // The entry takes and applies it: still held until it is answered.
    let taken = driver
        .claim_conversation(Engine::New, &key(A), now(), 10)
        .unwrap();
    driver.ack(Engine::New, taken[0].seq).unwrap();
    new_core::settle_heartbeat(&app, 100, A).unwrap();
    assert_eq!(store.heartbeat_journaled_returns(100, A).unwrap().len(), 1);
    // Answered in the new core: reviewed once.
    driver
        .record_outcome(
            &key(A),
            &taken[0].dedup,
            daimon_engine_flag::JournalOutcome::Reviewed,
            now(),
        )
        .unwrap();
    new_core::settle_heartbeat(&app, 100, A).unwrap();
    new_core::settle_heartbeat(&app, 100, A).unwrap();
    assert!(
        store
            .heartbeat_journaled_returns(100, A)
            .unwrap()
            .is_empty()
    );
    let status = store
        .heartbeat_control(100, A, crate::store::HeartbeatCommand::Status)
        .unwrap();
    assert_eq!(status["producer"]["pending"], false, "{status}");
    assert_eq!(status["producer"]["cursor_entries"], 1, "{status}");
    // Nothing else was journaled for it.
    assert_eq!(
        flag_db(&dir)
            .query_row("SELECT COUNT(*) FROM journal", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

/// #1785: with the flag, a heartbeat of a conversation this engine owns
/// still goes to its native session, as before: nothing is journaled.
#[tokio::test]
async fn a_heartbeat_batch_of_an_old_engine_conversation_is_unchanged() {
    let (app, _db, _dir, driver) = flagged_app();
    let mut receiver = worker(&app, B, true).await.unwrap();
    let (_report, selected) = heartbeat_batch(&app, B);
    let _ = workflows::deliver(&app, selected).await;
    assert!(driver.journal(&key(B)).unwrap().is_empty());
    assert!(
        app.shared
            .store
            .heartbeat_journaled_returns(100, B)
            .unwrap()
            .is_empty()
    );
    let handed = queued(&mut receiver);
    assert_eq!(handed.len(), 1, "the native session took the batch");
}

/// #1785: a new-core answer for the app is shown once in the conversation
/// where the human wrote, with this Gateway's receipt in the flag store.
#[tokio::test]
async fn a_new_core_answer_is_shown_in_the_app_once_with_a_receipt() {
    let (mut app, _db, _dir, mut driver) = flagged_app();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": 1})).unwrap(),
    );
    let entry = super::routing::profile(&app.shared).unwrap().entry();
    app.shared
        .store
        .ensure_session(entry, 100, &app.shared.session_defaults)
        .unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "native-entry")
        .unwrap();
    let answer = daimon_engine_flag::GatewayDelivery {
        id: "e-d9".into(),
        conversation: key(B),
        surface: "web".into(),
        destination: key(entry).as_str().into(),
        message: Some("in-9".into()),
        text: "the answer".into(),
        part: 0,
        parts: 1,
        receipt: None,
        asked_by: None,
        file: None,
    };
    driver.hand_to_gateway(&answer, now()).unwrap();
    new_core::show_answers(&app);
    new_core::show_answers(&app);
    let receipt = driver
        .gateway_delivery(&key(B), "e-d9")
        .unwrap()
        .unwrap()
        .receipt;
    assert!(
        receipt.as_deref().is_some_and(|r| r.starts_with("native:")),
        "{receipt:?}"
    );
    let page = app
        .shared
        .store
        .interaction_presentation_page_publications(100, entry, 0, 0, None, None, None, None, false)
        .unwrap();
    let shown: Vec<&Value> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "integrator_answer")
        .collect();
    assert_eq!(shown.len(), 1, "{page}");
    assert!(
        shown[0]["preview"]
            .as_str()
            .unwrap()
            .ends_with("the answer"),
        "{page}"
    );
}

/// Review of #1922, 3: a command's own answer that arrives once the command
/// was read as unconfirmed, and before the app is told so. The app shows the
/// notice and then the answer, as the notice says, each once.
#[tokio::test]
async fn an_answer_that_arrives_while_its_command_is_told_unconfirmed_follows_it() {
    let (mut app, _db, _dir, mut driver) = flagged_app();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": 1})).unwrap(),
    );
    let entry = super::routing::profile(&app.shared).unwrap().entry();
    app.shared
        .store
        .ensure_session(entry, 100, &app.shared.session_defaults)
        .unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "native-entry")
        .unwrap();
    // Taken and started by its entry, which did not confirm it in time.
    let asked = now() - daimon_engine_flag::COMMAND_WAIT_MS - 1_000;
    driver.assign(&key(B), Engine::New, asked - 1).unwrap();
    driver.register_entry(&key(B), "Bee", asked).unwrap();
    let at = key(entry).as_str().to_owned();
    let command =
        json!({"command": "/status", "client_id": "in-9", "return": {"conversation": at}});
    driver.admit_command(&key(B), "c", &command, asked).unwrap();
    let taken = driver
        .claim_conversation(Engine::New, &key(B), asked, 50)
        .unwrap();
    assert!(driver.start_command(taken[0].seq, false, asked).unwrap());
    let closed = app.shared.engine_flag.closed_commands().unwrap();
    assert!(closed.len() == 1 && closed[0].uncertain, "{closed:?}");
    let answer = daimon_engine_flag::GatewayDelivery {
        id: "e-d9".into(),
        conversation: key(B),
        surface: "web".into(),
        destination: at,
        message: Some("in-9".into()),
        text: "the answer".into(),
        part: 0,
        parts: 1,
        receipt: None,
        asked_by: None,
        file: None,
    };
    driver.hand_to_gateway(&answer, now()).unwrap();
    new_core::answer_closed(&app, &closed);
    for _ in 0..2 {
        new_core::show_answers(&app);
        new_core::answer_closed_commands(&app);
    }
    let page = app
        .shared
        .store
        .interaction_presentation_page_publications(100, entry, 0, 0, None, None, None, None, false)
        .unwrap();
    let mut shown: Vec<(i64, &str)> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "integrator_answer")
        .map(|i| {
            (
                i["sequence"].as_i64().unwrap(),
                i["preview"].as_str().unwrap(),
            )
        })
        .collect();
    shown.sort_unstable();
    assert_eq!(shown.len(), 2, "{page}");
    assert!(
        shown[0]
            .1
            .contains("/status: its result is not confirmed yet"),
        "{page}"
    );
    assert!(shown[1].1.ends_with("the answer"), "{page}");
}

/// SabioAstra r3 #1797-4: a new-core answer's file reaches the app as the
/// file itself: its staged bytes are retained in the app's artifact store and
/// registered on the answer, once, before the receipt.
#[tokio::test]
async fn a_new_core_answer_file_is_retained_for_the_app() {
    let (mut app, _db, dir, mut driver) = flagged_app();
    let artifacts = dir.path().join("artifacts");
    std::fs::create_dir(&artifacts).unwrap();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({
            "human_id": 100, "chat_id": 100, "topic_id": 1,
            "artifact_store": {"directory": artifacts}
        }))
        .unwrap(),
    );
    let entry = super::routing::profile(&app.shared).unwrap().entry();
    app.shared
        .store
        .ensure_session(entry, 100, &app.shared.session_defaults)
        .unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "native-entry")
        .unwrap();
    let body = b"the report itself";
    let sha =
        daimon_engine_flag::stage_gateway_file(&dir.path().join("flag.sqlite"), body).unwrap();
    let answer = daimon_engine_flag::GatewayDelivery {
        id: "e-f9".into(),
        conversation: key(B),
        surface: "web".into(),
        destination: key(entry).as_str().into(),
        message: Some("in-9".into()),
        text: String::new(),
        part: 0,
        parts: 1,
        receipt: None,
        asked_by: None,
        file: Some(daimon_engine_flag::GatewayFile {
            name: "report.txt".into(),
            media_type: "text/plain".into(),
            sha256: sha.clone(),
            bytes: body.len() as u64,
        }),
    };
    driver.hand_to_gateway(&answer, now()).unwrap();
    new_core::show_answers(&app);
    new_core::show_answers(&app);
    let receipt = driver
        .gateway_delivery(&key(B), "e-f9")
        .unwrap()
        .unwrap()
        .receipt;
    assert!(
        receipt.as_deref().is_some_and(|r| r.starts_with("native:")),
        "{receipt:?}"
    );
    assert_eq!(std::fs::read(artifacts.join(&sha)).unwrap(), body);
    let listed = app.shared.store.artifact_list(100, entry).unwrap();
    let items: Vec<&Value> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["sha256"] == sha.as_str())
        .collect();
    assert_eq!(items.len(), 1, "registered once: {listed}");
    assert_eq!(items[0]["name"], "report.txt", "{listed}");
}

/// SabioAstra r4 #1797-4: an answer with a file, shown while the app
/// conversation has no native thread, ends as a notice that says the file is
/// not shown; binding the thread later changes nothing and nothing stays
/// pending.
#[tokio::test]
async fn a_new_core_file_without_a_thread_ends_with_a_notice() {
    let (mut app, db, dir, mut driver) = flagged_app();
    let artifacts = dir.path().join("artifacts");
    std::fs::create_dir(&artifacts).unwrap();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({
            "human_id": 100, "chat_id": 100, "topic_id": 1,
            "artifact_store": {"directory": artifacts}
        }))
        .unwrap(),
    );
    let entry = super::routing::profile(&app.shared).unwrap().entry();
    app.shared
        .store
        .ensure_session(entry, 100, &app.shared.session_defaults)
        .unwrap();
    let body = b"the report itself";
    let sha =
        daimon_engine_flag::stage_gateway_file(&dir.path().join("flag.sqlite"), body).unwrap();
    let answer = daimon_engine_flag::GatewayDelivery {
        id: "e-f10".into(),
        conversation: key(B),
        surface: "web".into(),
        destination: key(entry).as_str().into(),
        message: Some("in-10".into()),
        text: "here it is".into(),
        part: 0,
        parts: 1,
        receipt: None,
        asked_by: None,
        file: Some(daimon_engine_flag::GatewayFile {
            name: "report.txt".into(),
            media_type: "text/plain".into(),
            sha256: sha.clone(),
            bytes: body.len() as u64,
        }),
    };
    driver.hand_to_gateway(&answer, now()).unwrap();
    new_core::show_answers(&app);
    let first = driver
        .gateway_delivery(&key(B), "e-f10")
        .unwrap()
        .unwrap()
        .receipt;
    assert!(
        first.as_deref().is_some_and(|r| r.starts_with("notice:")),
        "{first:?}"
    );
    // The text is the answer's own, and the notice names the file, which the
    // app opens from where the new core left it.
    let said: String = rusqlite::Connection::open(db.path())
        .unwrap()
        .query_row(
            "SELECT details_json FROM audit_log WHERE action='canonical_routing_notice' AND json_extract(details_json,'$.new_core_delivery')='e-f10'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let said: Value = serde_json::from_str(&said).unwrap();
    assert!(!said["text"].to_string().contains("not shown"), "{said}");
    assert_eq!(said["files"][0]["name"], "report.txt");
    assert_eq!(said["files"][0]["sha256"], sha);
    app.shared
        .store
        .set_session_codex_thread(entry, "native-entry")
        .unwrap();
    new_core::show_answers(&app);
    assert!(
        driver.gateway_pending(10).unwrap().is_empty(),
        "the delivery stays pending"
    );
    let again = driver
        .gateway_delivery(&key(B), "e-f10")
        .unwrap()
        .unwrap()
        .receipt;
    assert_eq!(first, again);
}

/// SabioAstra r4 #1797-4: answers that cannot be shown (more than one pass
/// takes) never hold back a later answer of another conversation.
#[tokio::test]
async fn failing_new_core_answers_never_block_later_ones() {
    let (mut app, _db, _dir, mut driver) = flagged_app();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": 1})).unwrap(),
    );
    let entry = super::routing::profile(&app.shared).unwrap().entry();
    app.shared
        .store
        .ensure_session(entry, 100, &app.shared.session_defaults)
        .unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "native-entry")
        .unwrap();
    let answer = |id: String, conversation: SessionKey, destination: &str| {
        daimon_engine_flag::GatewayDelivery {
            id,
            conversation: key(conversation),
            surface: "web".into(),
            destination: destination.into(),
            message: None,
            text: "t".into(),
            part: 0,
            parts: 1,
            receipt: None,
            asked_by: None,
            file: None,
        }
    };
    for n in 0..20 {
        driver
            .hand_to_gateway(&answer(format!("bad-{n:02}"), B, "nowhere"), now())
            .unwrap();
    }
    driver
        .hand_to_gateway(&answer("good".into(), A, key(entry).as_str()), now() + 1)
        .unwrap();
    for _ in 0..3 {
        new_core::show_answers(&app);
    }
    let good = driver
        .gateway_delivery(&key(A), "good")
        .unwrap()
        .unwrap()
        .receipt;
    assert!(
        good.as_deref().is_some_and(|r| r.starts_with("native:")),
        "{good:?}"
    );
    assert_eq!(driver.gateway_pending(100).unwrap().len(), 20);
}

/// #1785: a Stop of the new core ended the batch it held. One that no turn had
/// is offered again at the next check. One that was interrupted may have worked,
/// so it stays unreviewed and its source is not offered again: an explicit
/// resume of its lane first or after says the same
/// (`an_outcome_after_a_resume_ended_the_batch_is_recorded_once`).
#[tokio::test]
async fn a_heartbeat_batch_a_stop_ended_is_offered_again_only_if_it_never_ran() {
    use daimon_engine_flag::JournalOutcome;
    for outcome in [JournalOutcome::NotRun, JournalOutcome::Dropped] {
        let unrun = outcome == JournalOutcome::NotRun;
        let (app, _db, _dir, mut driver) = flagged_app();
        let _receiver = worker(&app, A, true).await.unwrap();
        let (_report, selected) = heartbeat_batch(&app, A);
        driver.assign(&key(A), Engine::New, now()).unwrap();
        workflows::deliver(&app, selected.clone()).await.unwrap();
        let taken = driver
            .claim_conversation(Engine::New, &key(A), now(), 10)
            .unwrap();
        driver.ack(Engine::New, taken[0].seq).unwrap();
        driver
            .record_outcome(&key(A), &taken[0].dedup, outcome, now())
            .unwrap();
        for _ in 0..2 {
            new_core::settle_heartbeat(&app, 100, A).unwrap();
        }
        let store = &app.shared.store;
        assert!(
            store
                .heartbeat_journaled_returns(100, A)
                .unwrap()
                .is_empty()
        );
        let control = |command| store.heartbeat_control(100, A, command).unwrap();
        let status = control(crate::store::HeartbeatCommand::Status);
        assert_eq!(status["producer"]["pending"], false, "{status}");
        assert_eq!(
            status["producer"]["cursor_entries"],
            i32::from(!unrun),
            "fenced only where it may have worked: {status}"
        );
        // Nor does a resume of its lane that comes later offer it.
        control(crate::store::HeartbeatCommand::ResumeLane {
            lane: crate::store::HeartbeatLane::Reports,
            generation: status["lanes"]["reports"]["generation"].as_u64().unwrap(),
        });
        store.heartbeat_test_due(100, A).unwrap();
        let again = store.heartbeat_produce(100, A).unwrap();
        assert_eq!(again.is_some(), unrun, "{}", outcome.as_str());
        let Some(again) = again else { continue };
        assert_ne!(again.id, selected.id);
        workflows::deliver(&app, again).await.unwrap();
        let journal = driver.journal(&key(A)).unwrap();
        assert_eq!(journal.len(), 2, "under its own key: {journal:?}");
        assert!(journal[1].payload["text"].as_str().unwrap().contains("Eko"));
    }
}

/// SabioAstra r4 #1797-5: the new core settled the batch without an answer:
/// it stays unreviewed, the lane moves on and its source is not offered again.
#[tokio::test]
async fn a_heartbeat_batch_the_new_core_did_not_answer_stays_unreviewed() {
    let (app, _db, _dir, mut driver) = flagged_app();
    let _receiver = worker(&app, A, true).await.unwrap();
    let (_report, selected) = heartbeat_batch(&app, A);
    driver.assign(&key(A), Engine::New, now()).unwrap();
    workflows::deliver(&app, selected.clone()).await.unwrap();
    let taken = driver
        .claim_conversation(Engine::New, &key(A), now(), 10)
        .unwrap();
    driver.ack(Engine::New, taken[0].seq).unwrap();
    driver
        .record_outcome(
            &key(A),
            &taken[0].dedup,
            daimon_engine_flag::JournalOutcome::Unreviewed,
            now(),
        )
        .unwrap();
    new_core::settle_heartbeat(&app, 100, A).unwrap();
    let store = &app.shared.store;
    assert!(
        store
            .heartbeat_journaled_returns(100, A)
            .unwrap()
            .is_empty()
    );
    let status = store
        .heartbeat_control(100, A, crate::store::HeartbeatCommand::Status)
        .unwrap();
    assert_eq!(status["producer"]["pending"], false, "{status}");
    assert_eq!(status["producer"]["cursor_entries"], 1, "fenced: {status}");
    store.heartbeat_test_due(100, A).unwrap();
    assert!(
        store.heartbeat_produce(100, A).unwrap().is_none(),
        "offered again"
    );
    assert_eq!(driver.journal(&key(A)).unwrap().len(), 1);
}

/// The same crash, and this engine has the conversation back before the next
/// pass: the batch is the new core's still. It is not sent natively nor offered
/// again under another id, and what became of it there settles it here.
#[tokio::test]
async fn a_batch_journaled_before_a_crash_is_not_sent_by_the_engine_that_is_back() {
    let (mut app, _db, _dir, mut driver) = flagged_app();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({
            "human_id": 100, "chat_id": A.chat_id, "topic_id": A.thread_id
        }))
        .unwrap(),
    );
    let mut receiver = worker(&app, A, true).await.unwrap();
    let (_report, selected) = heartbeat_batch(&app, A);
    driver.assign(&key(A), Engine::New, now()).unwrap();
    let store = &app.shared.store;
    let revision = store
        .heartbeat_return_revision(&selected.id)
        .unwrap()
        .unwrap();
    let dedup = format!("heartbeat:{}:{revision}", selected.id);
    app.shared
        .engine_flag
        .admit(A, EntryPoint::Heartbeat, IngressKind::Return, &dedup, || {
            json!({"heartbeat": {"return_id": selected.id, "revision": revision}, "dedup": dedup, "text": "batch"})
        })
        .unwrap();
    let taken = driver
        .claim_conversation(Engine::New, &key(A), now(), 10)
        .unwrap();
    driver.ack(Engine::New, taken[0].seq).unwrap();
    handed(&mut driver, A, Engine::Old);
    store
        .workflow_native_outcome_attempt(&selected.id, 1, "retained_unsent", None)
        .unwrap();
    super::heartbeat::recover_unsent(&app).await.unwrap();
    assert!(queued(&mut receiver).is_empty(), "not sent natively");
    assert_eq!(
        store.heartbeat_journaled_returns(100, A).unwrap(),
        vec![(selected.id.clone(), revision)],
        "held as the new core's"
    );
    // Its fate there is known: the next pass settles it.
    driver
        .record_outcome(
            &key(A),
            &dedup,
            daimon_engine_flag::JournalOutcome::Reviewed,
            now(),
        )
        .unwrap();
    super::heartbeat::recover_unsent(&app).await.unwrap();
    let status = store
        .heartbeat_control(100, A, crate::store::HeartbeatCommand::Status)
        .unwrap();
    assert_eq!(status["producer"]["pending"], false, "{status}");
    assert!(queued(&mut receiver).is_empty());
}

/// The conversation goes back to this engine before the new core took the
/// batch: this engine takes the item, as a return of its own that reaches the
/// conversation once, and the batch ends there, marked or not. The next
/// incident is offered.
#[tokio::test]
async fn a_journaled_batch_this_engine_takes_back_ends_and_holds_nothing() {
    for marked in [true, false] {
        let (app, _db, _dir, mut driver) = flagged_app();
        let mut receiver = worker(&app, A, true).await.unwrap();
        let (report, selected) = heartbeat_batch(&app, A);
        driver.assign(&key(A), Engine::New, now()).unwrap();
        let store = &app.shared.store;
        if marked {
            workflows::deliver(&app, selected.clone()).await.unwrap();
        } else {
            let revision = store
                .heartbeat_return_revision(&selected.id)
                .unwrap()
                .unwrap();
            let dedup = format!("heartbeat:{}:{revision}", selected.id);
            app.shared
                .engine_flag
                .admit(A, EntryPoint::Heartbeat, IngressKind::Return, &dedup, || {
                    json!({"heartbeat": {"return_id": selected.id, "revision": revision}, "dedup": dedup, "text": "batch"})
                })
                .unwrap();
        }
        handed(&mut driver, A, Engine::Old);
        for _ in 0..3 {
            telegram_ingress::engine_flag_pass(&app).await;
            new_core::settle_heartbeat(&app, 100, A).unwrap();
        }
        assert_eq!(queued(&mut receiver).len(), 1, "marked {marked}: once");
        let status = store
            .heartbeat_control(100, A, crate::store::HeartbeatCommand::Status)
            .unwrap();
        assert_eq!(status["producer"]["pending"], false, "{marked}: {status}");
        store.heartbeat_test_due(100, A).unwrap();
        assert!(
            store.heartbeat_produce(100, A).unwrap().is_none(),
            "{marked}: the same incident is not offered twice"
        );
        std::fs::write(
            report.path(),
            br#"{"offers":[{"incident_id":"i-2","severity":"high","producer_id":"Eko"}]}"#,
        )
        .unwrap();
        store.heartbeat_test_due(100, A).unwrap();
        let next = store.heartbeat_produce(100, A).unwrap().unwrap();
        assert_ne!(next.id, selected.id, "{marked}");
    }
}

/// Only a resume of its lane ends a journaled batch with no outcome. What the
/// new core records later is kept once: neither a reviewed batch nor one that a
/// Stop interrupted, maybe after some work, is offered again; one that never
/// ran is, once.
#[tokio::test]
async fn an_outcome_after_a_resume_ended_the_batch_is_recorded_once() {
    for outcome in [
        daimon_engine_flag::JournalOutcome::Reviewed,
        daimon_engine_flag::JournalOutcome::Dropped,
        daimon_engine_flag::JournalOutcome::NotRun,
    ] {
        let (app, db, _dir, mut driver) = flagged_app();
        let _receiver = worker(&app, A, true).await.unwrap();
        let (_report, mut selected) = heartbeat_batch(&app, A);
        // Made two hours ago.
        let (prefix, _) = selected.id.rsplit_once(':').unwrap();
        let at = uuid::Timestamp::from_unix(uuid::NoContext, now() / 1000 - 7200, 0);
        let old = format!("{prefix}:{}", uuid::Uuid::new_v7(at));
        rusqlite::Connection::open(db.path())
            .unwrap()
            .execute(
                "UPDATE bot_state SET value=replace(value,?1,?2)",
                [&selected.id, &old],
            )
            .unwrap();
        selected.id = old;
        driver.assign(&key(A), Engine::New, now()).unwrap();
        workflows::deliver(&app, selected.clone()).await.unwrap();
        let store = &app.shared.store;
        let control = |command| store.heartbeat_control(100, A, command).unwrap();
        let lane = crate::store::HeartbeatLane::Reports;
        let status = control(crate::store::HeartbeatCommand::Status);
        let generation = status["lanes"]["reports"]["generation"].as_u64().unwrap();
        let paused = control(crate::store::HeartbeatCommand::Pause);
        let global = control(crate::store::HeartbeatCommand::Resume {
            generation: paused["generation"].as_u64().unwrap(),
        });
        assert_eq!(global["resume"]["ended"], json!([]), "not a plain resume");
        assert_eq!(global["resume"]["still_held"][0]["return_id"], selected.id);
        let resumed = control(crate::store::HeartbeatCommand::ResumeLane { lane, generation });
        assert_eq!(resumed["resume"]["ended"][0]["return_id"], selected.id);
        new_core::settle_heartbeat(&app, 100, A).unwrap();
        store.heartbeat_test_due(100, A).unwrap();
        assert!(store.heartbeat_produce(100, A).unwrap().is_none(), "fenced");
        let item = driver.journal(&key(A)).unwrap()[0].dedup.clone();
        driver
            .record_outcome(&key(A), &item, outcome, now())
            .unwrap();
        for _ in 0..2 {
            new_core::settle_heartbeat(&app, 100, A).unwrap();
        }
        let status = control(crate::store::HeartbeatCommand::Status);
        let receipt = &status["producer"]["lane_health"]["reports"]["ended_by_resume"];
        assert_eq!(
            receipt["arrived_later"]["new_core"],
            outcome.as_str(),
            "{receipt}"
        );
        let unrun = outcome == daimon_engine_flag::JournalOutcome::NotRun;
        assert_eq!(receipt["sources_offered_again"], unrun, "{receipt}");
        store.heartbeat_test_due(100, A).unwrap();
        let again = store.heartbeat_produce(100, A).unwrap();
        assert_eq!(again.is_some(), unrun, "{}", outcome.as_str());
        new_core::settle_heartbeat(&app, 100, A).unwrap();
        store.heartbeat_test_due(100, A).unwrap();
        assert!(store.heartbeat_produce(100, A).unwrap().is_none(), "once");
    }
}

/// SabioAstra r4 #1797-5: the Gateway crashed after journaling a batch and
/// before marking it, and its source moved on. Recovery finds it in the flag
/// and holds it for the new core: it is never retired as stale and offered
/// again under another id.
#[tokio::test]
async fn a_batch_journaled_before_a_crash_is_never_offered_again() {
    let (app, _db, _dir, mut driver) = flagged_app();
    let _receiver = worker(&app, A, true).await.unwrap();
    let (report, selected) = heartbeat_batch(&app, A);
    driver.assign(&key(A), Engine::New, now()).unwrap();
    let store = &app.shared.store;
    let revision = store
        .heartbeat_return_revision(&selected.id)
        .unwrap()
        .unwrap();
    let dedup = format!("heartbeat:{}:{revision}", selected.id);
    // The admission of the crashed process: in the flag, unmarked here.
    let route = app
        .shared
        .engine_flag
        .admit(A, EntryPoint::Heartbeat, IngressKind::Return, &dedup, || {
            json!({"heartbeat": {"return_id": selected.id, "revision": revision}, "dedup": dedup, "text": "batch"})
        })
        .unwrap();
    assert_eq!(route, crate::engine_flag::Route::Journaled);
    std::fs::write(
        report.path(),
        br#"{"offers":[{"incident_id":"i-2","severity":"high","producer_id":"Eko"}]}"#,
    )
    .unwrap();
    workflows::deliver(&app, selected.clone()).await.unwrap();
    assert_eq!(
        store.heartbeat_journaled_returns(100, A).unwrap(),
        vec![(selected.id.clone(), revision)],
        "held for the new core, not retired"
    );
    store.heartbeat_test_due(100, A).unwrap();
    assert!(
        store.heartbeat_produce(100, A).unwrap().is_none(),
        "a second batch while it is held"
    );
    assert_eq!(driver.journal(&key(A)).unwrap().len(), 1);
}

/// An app whose general is A, owned by `engine`.
fn general_on(engine: Engine) -> (App, NamedTempFile, TempDir, FlagStore) {
    let (mut app, db, dir, mut driver) = flagged_app();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id}))
            .unwrap(),
    );
    app.shared
        .store
        .ensure_session(A, 100, &app.shared.session_defaults)
        .unwrap();
    app.shared
        .store
        .set_session_codex_thread(A, "native-entry")
        .unwrap();
    if engine == Engine::New {
        driver.assign(&key(A), Engine::New, now()).unwrap();
    }
    (app, db, dir, driver)
}

/// #1785: the general's duties reach a new-core general through the owner
/// socket: its catalog and the heartbeat's control, with no turn here.
#[tokio::test]
async fn a_new_core_general_reaches_the_gateway_duties() {
    let (app, _db, _dir, _driver) = general_on(Engine::New);
    let call = |operation: &str, arguments: Value| {
        format!(
            "new-core controller {}",
            json!({"conversation": "100:7", "operation": operation, "arguments": arguments})
        )
    };
    let catalog = stopping::command(&app, 100, &call("capabilities", json!({})), None)
        .await
        .unwrap();
    assert_eq!(catalog["schema"], new_core_controller::SCHEMA);
    let status = stopping::command(
        &app,
        100,
        &call("heartbeat_control", json!({"action": "status"})),
        None,
    )
    .await
    .unwrap();
    assert!(status.get("producer").is_some(), "{status}");
    // Not in the catalog: refused, with the core tool to use instead.
    let refused = stopping::command(&app, 100, &call("dispatch", json!({})), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("consult"), "{refused}");
}

/// A general that began on the new core has no native session of this engine,
/// and every duty answers it as it answers one that had a session.
#[tokio::test]
async fn a_general_with_no_native_session_reaches_the_same_duties() {
    let id = "018f0000-0000-7000-8000-000000000001";
    let calls = [
        ("heartbeat_control", json!({"action": "status"})),
        (
            "heartbeat_source",
            json!({"return_id": id, "source": id, "revision": "r", "offset": 0}),
        ),
        ("matrix_response", json!({"action": "pending"})),
        ("matrix_status", json!({"message_id": id})),
        (
            "matrix_reported",
            json!({"message_id": id, "revision": "r"}),
        ),
        ("workflow_status", json!({"workflow": id})),
        ("workflow_attention", json!({})),
        ("workflow_advance", json!({"workflow": id, "revision": "r"})),
        (
            "workflow_question",
            json!({"question": id, "revision": "r", "offset": 0}),
        ),
        (
            "workflow_supersede",
            json!({"workflow": id, "revision": "r", "input_ref": id}),
        ),
        (
            "workflow_finish",
            json!({"workflow": id, "revision": "r", "checkpoint": "done"}),
        ),
        (
            "workflow_result",
            json!({"workflow": id, "step": "s", "revision": "r", "offset": 0}),
        ),
        (
            "attention_source",
            json!({"return_id": id, "revision": "r", "offset": 0}),
        ),
        (
            "attention_reported",
            json!({"return_id": id, "revision": "r"}),
        ),
        ("goal_inspect", json!({"selector": "self"})),
        ("coordination_graph", json!({})),
        (
            "live_context",
            json!({"action": "read", "dialogue": id, "full": true}),
        ),
    ];
    let mut answers = Vec::new();
    for had_one in [true, false] {
        let (mut app, db, _dir, _driver) = general_on(Engine::New);
        let body = json!({"kind": "body", "being_ref": format!("dm:being:v1:{}", "A".repeat(43)), "embodiment_id": id});
        Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
            serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id,
                "matrix_inbox_channel": "tribe",
                "matrix_transport": {"command": ["/bin/false"], "source": body, "timeout_seconds": 5}}))
            .unwrap(),
        );
        if !had_one {
            let sql = rusqlite::Connection::open(db.path()).unwrap();
            // As a topic is made: nothing of a native session, no generation spent.
            sql.execute_batch(
                "DROP TRIGGER conversation_entry_replaced;
                 UPDATE sessions SET codex_thread_id=NULL WHERE thread_id=7;",
            )
            .unwrap();
        }
        let mut said = Vec::new();
        for (operation, arguments) in &calls {
            let call =
                json!({"conversation": "100:7", "operation": operation, "arguments": arguments});
            let answer =
                stopping::command(&app, 100, &format!("new-core controller {call}"), None).await;
            let answer = match answer {
                Ok(value) => format!(
                    "{:?}",
                    value.as_object().map(|v| v.keys().collect::<Vec<_>>())
                ),
                Err(error) => {
                    let error = format!("{error:#}");
                    let refused = error.contains("binding") || error.contains("identity");
                    assert!(!refused, "{operation}: {error}");
                    error
                }
            };
            said.push((*operation, answer));
        }
        answers.push(said);
    }
    assert_eq!(answers[0], answers[1]);
    // They were reached: what can be read with nothing there is read.
    let read: Vec<_> = (answers[1].iter())
        .filter(|(_, answer)| answer.starts_with("Some("))
        .map(|(operation, _)| *operation)
        .collect();
    assert_eq!(
        read,
        [
            "heartbeat_control",
            "matrix_response",
            "workflow_attention",
            "goal_inspect",
            "coordination_graph"
        ]
    );
}

/// The Gateway of a fixture, with the old engine switched off.
fn switch_off(app: &mut App, dir: &TempDir) {
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
        store: dir.path().join("flag.sqlite"),
        topics: vec!["*".into()],
        cross_engine: false,
        doors: Default::default(),
        new_topic_door: None,
        old_engine_off: true,
        global_stop: None,
        goes_on: Default::default(),
    }))
    .unwrap()
    .into();
}

/// Whether the heartbeat can offer to a general of the new core is read from
/// its source and its resources: it has no native
/// session of this engine, and the native server is not asked.
#[tokio::test]
async fn the_heartbeat_is_ready_for_a_new_core_general_without_a_native_session() {
    let (mut app, db, dir, _driver) = general_on(Engine::New);
    // Born on the new core: no native session was ever bound to it here.
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    conn.execute("UPDATE sessions SET codex_thread_id = NULL", [])
        .unwrap();
    switch_off(&mut app, &dir);
    let pending = tokio::spawn(std::future::pending::<()>());
    *app.shared.heartbeat_loop.lock().unwrap() = Some(pending.abort_handle());
    let held = std::sync::atomic::Ordering::Release;
    app.shared.heartbeat_owner_held.store(true, held);
    let now = Utc::now().timestamp_millis();
    app.shared.heartbeat_loop_started_at.store(now - 9000, held);
    let status = || {
        json!({"generation": 4, "admission_paused": false,
            "lanes": {"messaging": {"generation": 2, "paused": false}},
            "resources": {"state": "available", "mode": "continuous", "remaining_provider_attempts": 12,
                "contract": {"provider_attempts_per_execution": 12}},
            "producer": {"state": "configured", "mode": "continuous", "pending": false,
                "contract": {"interval_seconds": 30},
                "last_check": {"generation": 4, "activation": {"lane": "messaging", "generation": 2},
                    "outcome": "succeeded", "started_at_unix_ms": now - 5000, "completed_at_unix_ms": now - 4000}}})
    };
    let told = async |entry| {
        let mut value = status();
        let store = &app.shared.store;
        let fenced =
            super::heartbeat::fence::status(&app.shared.engine_flag, store, 100, entry).unwrap();
        for field in ["fence", "migration_hold"] {
            value[field] = fenced[field].clone();
        }
        super::heartbeat::annotate_readiness(&app, 100, entry, &mut value).await;
        value["operational_evidence"]["reason"].clone()
    };
    assert_eq!(told(A).await, "ready");
    // One that nobody serves takes no batch.
    assert_eq!(told(B).await, "native_support_unavailable");
    // While its producer is held nothing is offered, and it does not say that it is.
    let store = &app.shared.store;
    store
        .set_heartbeat_migration_hold(100, A, Some("moving"), now)
        .unwrap();
    assert_eq!(told(A).await, "migration_hold");
    store
        .set_heartbeat_migration_hold(100, A, None, now)
        .unwrap();
    assert_eq!(told(A).await, "ready");
}

/// The goal of a topic of the new core is that core's: reading it here says
/// so, and asks nothing of the old engine's native server.
#[tokio::test]
async fn the_goal_of_a_new_core_topic_is_read_without_the_old_engines_harness() {
    let (mut app, _db, dir, mut driver) = general_on(Engine::New);
    let (binary, asked) = (dir.path().join("codex"), dir.path().join("asked"));
    std::fs::write(
        &binary,
        format!("#!/bin/sh\necho x >> {}\n", asked.display()),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.codex = CodexRunner::new(binary);
    shared.config.interaction = Some(
        serde_json::from_value(
            json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id,
            "targets": [{"topic_id": B.thread_id, "name": "Garden"}]}),
        )
        .unwrap(),
    );
    app.shared
        .store
        .set_session_codex_thread(B, "native-garden")
        .unwrap();
    let call = json!({"conversation": "100:7", "operation": "goal_inspect",
        "arguments": {"selector": "t8"}});
    let call = format!("new-core controller {call}");
    // Of the old engine still: its native server is asked, as always.
    let old = stopping::command(&app, 100, &call, None).await.unwrap();
    assert_eq!(old["availability"], "unknown", "{old}");
    assert!(asked.exists());
    std::fs::remove_file(&asked).unwrap();
    // With that engine off, one that nobody serves has no goal that runs, and
    // neither that question nor its new name starts the native server.
    switch_off(&mut app, &dir);
    let asleep = stopping::command(&app, 100, &call, None).await.unwrap();
    assert_eq!(asleep["availability"], "not_served", "{asleep}");
    assert_eq!(asleep["target_binding"], old["target_binding"]);
    let named = super::rename::apply(&app.shared, B, "Orchard")
        .await
        .unwrap();
    assert!(named.to_string().contains("saved"), "{named}");
    driver.assign(&key(B), Engine::New, now()).unwrap();
    let new = stopping::command(&app, 100, &call, None).await.unwrap();
    assert_eq!(new["availability"], "new_core", "{new}");
    assert_eq!(new["target_binding"], old["target_binding"]);
    assert_eq!(new["native_thread"], old["native_thread"]);
    assert!(!asked.exists(), "the old engine's harness was asked");
}

/// #1785: only this Gateway's general, only while the new core owns it, and
/// only for its owner.
#[tokio::test]
async fn the_gateway_duties_refuse_another_conversation_or_owner() {
    let (app, _db, _dir, _driver) = general_on(Engine::New);
    let call = |conversation: &str| {
        format!(
            "new-core controller {}",
            json!({"conversation": conversation, "operation": "capabilities"})
        )
    };
    let other = stopping::command(&app, 100, &call("100:8"), None).await;
    assert!(other.unwrap_err().to_string().contains("general"));
    let owner = stopping::command(&app, 200, &call("100:7"), None).await;
    assert!(owner.is_err());
    // A general of the old engine: its own controller serves it, not this one.
    let (app, _db, _dir, _driver) = general_on(Engine::Old);
    let old = stopping::command(&app, 100, &call("100:7"), None).await;
    assert!(old.unwrap_err().to_string().contains("new core"));
}

/// SabioAstra r3 #1797-2: in the app, a typed stop to a new-core general is
/// the conversation's Stop, journaled as a control (as Telegram's is), never
/// a message that would wait in or join its turn; a reply that selects a
/// session goes where it selects, not into the entry's turn.
#[tokio::test]
async fn a_web_stop_is_a_control_and_a_selection_is_not_the_entry_turn() {
    let (app, _db, _dir, driver) = general_on(Engine::New);
    let submit = |text: &str, reply: Value| {
        let id = uuid::Uuid::now_v7().to_string();
        let mut request = json!({"binding": page_binding(&app), "id": id, "text": text});
        if !reply.is_null() {
            request["reply"] = reply;
        }
        format!("submit {request}")
    };
    for stop in ["/interrupt", "/STOP"] {
        let answer = conversation_inputs::command_input(&app, 100, &submit(stop, Value::Null))
            .await
            .unwrap();
        assert_eq!(answer["phase"], "journaled", "{answer}");
    }
    let journal = driver.journal(&key(A)).unwrap();
    assert_eq!(journal.len(), 2, "{journal:?}");
    for item in &journal {
        assert_eq!(
            (item.entry, item.kind),
            (EntryPoint::Web, IngressKind::Control)
        );
        assert_eq!(item.payload["op"], "stop", "{:?}", item.payload);
        assert!(item.payload["text"].is_null(), "no text for a turn");
    }
    // A selecting reply: resolved by this Gateway, never the entry's turn.
    let selection = json!({"source": format!("delivery:{}", "a".repeat(32)), "revision": "r1"});
    let _ = conversation_inputs::command_input(&app, 100, &submit("ese", selection)).await;
    assert_eq!(driver.journal(&key(A)).unwrap().len(), 2);
    // An ordinary message is the human's original, as before.
    let answer = conversation_inputs::command_input(&app, 100, &submit("hola", Value::Null))
        .await
        .unwrap();
    assert_eq!(answer["phase"], "journaled");
    let journal = driver.journal(&key(A)).unwrap();
    assert_eq!(
        (journal[2].kind, journal[2].payload["text"].as_str()),
        (IngressKind::Human, Some("hola"))
    );
}

/// An app whose general A is the new core's, with B enrolled as `Bee`.
fn general_with_bee(b: Engine) -> (App, NamedTempFile, TempDir, FlagStore) {
    let (mut app, db, dir, mut driver) = general_on(Engine::New);
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(
            json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id,
            "targets": [{"name": "Bee", "topic_id": B.thread_id}]}),
        )
        .unwrap(),
    );
    let store = &app.shared.store;
    store
        .ensure_session(B, 100, &app.shared.session_defaults)
        .unwrap();
    store.set_session_codex_thread(B, "native-bee").unwrap();
    if b == Engine::New {
        driver.assign(&key(B), Engine::New, now()).unwrap();
    }
    (app, db, dir, driver)
}

/// A general of the new core, the first of these, with the others beside it.
fn with_conversations(all: &[(i64, &str)]) -> (App, NamedTempFile, TempDir, FlagStore) {
    let (mut app, db, dir, mut driver) = general_on(Engine::New);
    let of = |id: i64| SessionKey::new(100, Some(id));
    let others = || all.iter().filter(|(id, _)| of(*id) != A);
    let targets: Vec<_> = others()
        .map(|(id, name)| json!({"name": name, "topic_id": id}))
        .collect();
    let profile =
        json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id, "targets": targets});
    Arc::get_mut(&mut app.shared).unwrap().config.interaction =
        Some(serde_json::from_value(profile).unwrap());
    let store = &app.shared.store;
    for (id, _) in others() {
        store
            .ensure_session(of(*id), 100, &app.shared.session_defaults)
            .unwrap();
        store
            .set_session_codex_thread(of(*id), &format!("native-{id}"))
            .unwrap();
        driver.assign(&key(of(*id)), Engine::New, now()).unwrap();
    }
    (app, db, dir, driver)
}

fn page_binding(app: &App) -> Value {
    app.shared
        .store
        .conversation_request_binding(100, A)
        .unwrap()["binding"]
        .clone()
}

fn web_submit(app: &App, text: &str, reply: Value) -> String {
    let id = uuid::Uuid::now_v7().to_string();
    let mut request = json!({"binding": page_binding(app), "id": id, "text": text});
    if !reply.is_null() {
        request["reply"] = reply;
    }
    format!("submit {request}")
}

/// SabioAstra r4 #1797-1: with session B selected and owned by the new core,
/// a typed stop is B's Stop, journaled for B, never this engine's
/// `no_active_turn`; nothing lands in the general's journal.
#[tokio::test]
async fn a_web_stop_with_a_new_core_session_selected_is_that_sessions_stop() {
    let (app, _db, _dir, driver) = general_with_bee(Engine::New);
    let destinations = app
        .shared
        .store
        .conversation_workspace_destinations(100, A)
        .unwrap();
    let selected = destinations["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["audio_key"] == "100:8")
        .unwrap_or_else(|| panic!("{destinations}"))["destination"]
        .clone();
    let answer =
        conversation_inputs::command_input(&app, 100, &web_submit(&app, "/interrupt", selected))
            .await
            .unwrap();
    assert_eq!(answer["phase"], "journaled", "{answer}");
    // An explicit selector is a selection too.
    let answer =
        conversation_inputs::command_input(&app, 100, &web_submit(&app, "#Bee /Stop", Value::Null))
            .await
            .unwrap();
    assert_eq!(answer["phase"], "journaled", "{answer}");
    let journal = driver.journal(&key(B)).unwrap();
    assert_eq!(journal.len(), 2, "{journal:?}");
    for item in &journal {
        assert_eq!(
            (item.entry, item.kind),
            (EntryPoint::Web, IngressKind::Control)
        );
        assert_eq!(item.payload["op"], "stop");
    }
    assert!(
        driver.journal(&key(A)).unwrap().is_empty(),
        "the general was stopped"
    );
}

/// SabioAstra r4 #1797-1: the app can resume on its own: `/stop`, `/resume`
/// and a message to a new-core general are its Stop, its Resume and an
/// original, in that order, so the message is not held behind the pause.
#[tokio::test]
async fn the_app_resumes_a_new_core_general_it_stopped() {
    let (app, _db, _dir, driver) = general_with_bee(Engine::Old);
    for text in ["/stop", "/resume", "siguiente"] {
        let answer =
            conversation_inputs::command_input(&app, 100, &web_submit(&app, text, Value::Null))
                .await
                .unwrap();
        assert_eq!(answer["phase"], "journaled", "{text}: {answer}");
    }
    let journal = driver.journal(&key(A)).unwrap();
    let got: Vec<_> = journal
        .iter()
        .map(|i| {
            (
                i.kind,
                i.payload["op"]
                    .as_str()
                    .or(i.payload["text"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (IngressKind::Control, "stop".to_owned()),
            (IngressKind::Control, "resume".to_owned()),
            (IngressKind::Human, "siguiente".to_owned()),
        ]
    );
}

/// Review of 0f794d9b, 1: a control is the same control in any spelling, for
/// the general and for the Topic it selects, and never another command.
#[tokio::test]
async fn a_control_is_a_control_in_any_spelling() {
    let (app, _db, _dir, mut driver) = general_with_bee(Engine::New);
    entry_starts(&mut driver, A);
    entry_starts(&mut driver, B);
    let spellings = [
        ("/RESUME", "resume"),
        (" /Resume@some_bot ", "resume"),
        ("/STOP", "stop"),
        ("/Interrupt", "stop"),
    ];
    for (text, _) in spellings {
        for text in [text.to_owned(), format!("#Bee {text}")] {
            let answer = conversation_inputs::command_input(
                &app,
                100,
                &web_submit(&app, &text, Value::Null),
            )
            .await
            .unwrap();
            assert_eq!(answer["phase"], "journaled", "{text}: {answer}");
        }
    }
    for k in [A, B] {
        assert!(driver.commands(&key(k)).unwrap().is_empty());
        let journal = driver.journal(&key(k)).unwrap();
        let ops: Vec<_> = journal.iter().map(|i| i.payload["op"].as_str()).collect();
        assert_eq!(ops, spellings.map(|(_, op)| Some(op)));
    }
}

/// SabioAstra r4 #1797-6: a fresh topic the new core owns from creation never
/// had a native thread here; its heartbeat still runs and journals its batch.
#[tokio::test]
async fn a_fresh_new_core_general_without_a_native_thread_gets_its_heartbeat() {
    let (mut app, _db, _dir, mut driver) = flagged_app();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id}))
            .unwrap(),
    );
    let store = &app.shared.store;
    store
        .ensure_session(A, 100, &app.shared.session_defaults)
        .unwrap();
    driver.assign(&key(A), Engine::New, now()).unwrap();
    let report = NamedTempFile::new().unwrap();
    std::fs::write(
        report.path(),
        br#"{"offers":[{"incident_id":"i-1","severity":"high","producer_id":"Eko"}]}"#,
    )
    .unwrap();
    store.configure_test_report_heartbeat(100, A, report.path());
    store.heartbeat_test_due(100, A).unwrap();
    super::heartbeat::tick(&app).await.unwrap();
    let journal = driver.journal(&key(A)).unwrap();
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0].entry, EntryPoint::Heartbeat);
    assert!(journal[0].payload["text"].as_str().unwrap().contains("Eko"));
}

/// An uncertain delivery that this engine left in a conversation it handed over
/// says nothing about the native session it has in the new core: its Heartbeat
/// batch is journaled. It fences again once this engine has it back.
#[tokio::test]
async fn an_uncertain_delivery_of_the_old_engine_fences_only_what_this_engine_owns() {
    let (app, db, _dir, mut driver) = general_on(Engine::Old);
    let store = &app.shared.store;
    let report = NamedTempFile::new().unwrap();
    let incident = |id: &str| {
        let offers = json!({"offers":[{"incident_id":id,"severity":"high","producer_id":"Eko"}]});
        std::fs::write(report.path(), offers.to_string()).unwrap();
        store.heartbeat_test_due(100, A).unwrap();
    };
    store.configure_test_report_heartbeat(100, A, report.path());
    let session = store.get_session(A).unwrap().unwrap().id;
    rusqlite::Connection::open(db.path())
        .unwrap()
        .execute(
            "INSERT INTO general_deliveries(id,input_id,human_id,session_id,generation,kind,source,
               attempt,harness,body,phase,instance_id,created_at,updated_at)
             VALUES('d-1','i-1',100,?1,'g','notice','n-1',1,'claude','','uncertain','old',?2,?2)",
            rusqlite::params![session, "2026-12-20T10:00:00+00:00"],
        )
        .unwrap();
    let health = || {
        let status = store.heartbeat_control(100, A, crate::store::HeartbeatCommand::Status);
        status.unwrap()["producer"]["lane_health"]["reports"].clone()
    };
    incident("i-1");
    assert!(store.heartbeat_produce(100, A).unwrap().is_none(), "fenced");
    assert_eq!(health()["reason"], "general_delivery_uncertain");

    handed(&mut driver, A, Engine::New);
    assert_eq!(health()["reason"], Value::Null);
    assert_eq!(health()["unsettled_delivery"], Value::Null);
    store.heartbeat_test_due(100, A).unwrap();
    super::heartbeat::tick(&app).await.unwrap();
    let journal = driver.journal(&key(A)).unwrap();
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0].entry, EntryPoint::Heartbeat);
    let taken = driver
        .claim_conversation(Engine::New, &key(A), now(), 10)
        .unwrap();
    driver.ack(Engine::New, taken[0].seq).unwrap();
    let reviewed = daimon_engine_flag::JournalOutcome::Reviewed;
    driver
        .record_outcome(&key(A), &taken[0].dedup, reviewed, now())
        .unwrap();
    new_core::settle_heartbeat(&app, 100, A).unwrap();

    handed(&mut driver, A, Engine::Old);
    incident("i-2");
    assert!(store.heartbeat_produce(100, A).unwrap().is_none(), "fenced");
    assert_eq!(health()["reason"], "general_delivery_uncertain");
    assert_eq!(health()["unsettled_delivery"], "d-1");
}

/// SabioAstra r4 #1797-3: an app original's file reaches a new-core general
/// as the file itself, staged beside the flag store, with or without text.
#[tokio::test]
async fn an_app_file_reaches_a_new_core_general_as_its_bytes() {
    let (app, _db, dir, driver) = general_on(Engine::New);
    let download = dir.path().join("informe.pdf");
    std::fs::write(&download, b"%PDF-1.4\nfixture\n%%EOF").unwrap();
    let file = crate::files::retain_downloads(
        &app.shared.config.db_path,
        &[crate::models::LocalAttachment {
            path: download,
            file_name: "informe.pdf".into(),
            mime_type: Some("application/pdf".into()),
            kind: crate::models::AttachmentKind::Document,
            transcript: None,
        }],
    )
    .unwrap()
    .remove(0);
    for text in ["Leé esto", ""] {
        let id = uuid::Uuid::now_v7().to_string();
        let request = json!({"binding": page_binding(&app), "id": id, "text": text, "files": [file],
                   "client": {"surface": "holodeck", "device": "tablet"}});
        let answer = conversation_inputs::command_input(&app, 100, &format!("submit {request}"))
            .await
            .unwrap();
        assert_eq!(answer["phase"], "journaled", "{answer}");
    }
    let journal = driver.journal(&key(A)).unwrap();
    assert_eq!(journal.len(), 2, "{journal:?}");
    for item in &journal {
        let files = item.payload["files"].as_array().unwrap();
        // Where the person wrote and on what goes with it, as the client said.
        assert_eq!(
            item.payload["client"],
            json!({"surface": "holodeck", "device": "tablet"})
        );
        assert_eq!(files.len(), 1, "{:?}", item.payload);
        assert_eq!(files[0]["name"], "informe.pdf");
        assert_eq!(files[0]["media_type"], "application/pdf");
        let staged = daimon_engine_flag::read_gateway_file(
            &dir.path().join("flag.sqlite"),
            files[0]["sha256"].as_str().unwrap(),
            1024,
        )
        .unwrap();
        assert_eq!(staged, b"%PDF-1.4\nfixture\n%%EOF");
    }
}

/// A message for a topic of the new core, from the app's general: what the
/// client said of itself goes with it.
#[tokio::test]
async fn a_message_routed_to_a_new_core_topic_says_what_it_was_written_with() {
    let (app, _db, _dir, driver) = general_with_bee(Engine::New);
    let said = json!({"surface": "daimonapp-web", "device": "phone"});
    let destinations = app
        .shared
        .store
        .conversation_workspace_destinations(100, A)
        .unwrap();
    let mut bee = destinations["items"].as_array().unwrap().iter();
    let bee = bee.find(|v| v["audio_key"] == "100:8").unwrap()["destination"].clone();
    let request = json!({"binding": page_binding(&app), "id": uuid::Uuid::now_v7().to_string(),
        "text": "para vos", "client": said, "reply": bee});
    let sent = conversation_inputs::command_input(&app, 100, &format!("submit {request}"))
        .await
        .unwrap();
    for _ in 0..100 {
        if !given(&driver, B).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let [item] = &given(&driver, B)[..] else {
        panic!("not journaled once: {sent}")
    };
    assert_eq!(item.entry, EntryPoint::SessionRequest);
    assert_eq!(item.payload["client"], said, "{:?}", item.payload);
}

/// #1788: what waited never acts as an order. It is refused before anything is
/// read in it, and nothing is kept; what was taken in time is answered as ever
/// when it comes again, however late.
#[tokio::test]
async fn what_waited_too_long_to_be_an_order_is_refused_and_nothing_is_kept() {
    let (app, _db, _dir, driver) = general_on(Engine::New);
    let give = |id: &str, text: &str, ago: Value| {
        let mut request = json!({"binding": page_binding(&app), "id": id, "text": text});
        if !ago.is_null() {
            request["given_ago_ms"] = ago;
        }
        format!("submit {request}")
    };
    let new = || uuid::Uuid::now_v7().to_string();
    // An order, a command, a word that is one in its place, and any other.
    for text in [
        "para ya",
        "/stop",
        "/resume",
        "/goal pause",
        "/status",
        "dale",
    ] {
        let error =
            conversation_inputs::command_input(&app, 100, &give(&new(), text, json!(30_001)))
                .await
                .unwrap_err()
                .to_string();
        assert!(error.contains("waited too long"), "{text}: {error}");
    }
    assert!(driver.journal(&key(A)).unwrap().is_empty());
    // Not a number of milliseconds: refused, and not taken as just given.
    for wrong in [json!(-1), json!("1"), json!(1.5)] {
        let sent = give(&new(), "dale", wrong);
        assert!(
            conversation_inputs::command_input(&app, 100, &sent)
                .await
                .is_err()
        );
    }
    // In time, or by a client that does not say it: as ever, and once.
    for (text, ago) in [
        ("para ya", json!(30_000)),
        ("dale", json!(0)),
        ("/stop", Value::Null),
    ] {
        let id = new();
        let before = driver.journal(&key(A)).unwrap().len();
        for ago in [ago, json!(600_000)] {
            let answer = conversation_inputs::command_input(&app, 100, &give(&id, text, ago)).await;
            assert_eq!(answer.unwrap()["phase"], "journaled", "{text}");
        }
        assert_eq!(driver.journal(&key(A)).unwrap().len(), before + 1, "{text}");
    }
}

/// #1788: the moment is looked at when it comes in, once. What was accepted and
/// is applied later, as when the general is on its way from one engine to the
/// other, enters.
#[tokio::test]
async fn what_was_accepted_in_time_enters_whenever_it_is_applied() {
    let (app, _db, _dir, _driver) = general_on(Engine::Old);
    let id = uuid::Uuid::now_v7().to_string();
    let request = json!({"binding": page_binding(&app), "id": id, "text": "dale",
        "given_ago_ms": 3_600_000});
    let command = format!("submit {request}");
    let submit = || conversation_inputs::command_input(&app, 100, &command);
    assert!(submit().await.is_err());
    let read = || app.shared.store.conversation_input_read(100, A, &id);
    assert!(read().is_err());
    crate::engine_flag::applying(A, submit()).await.unwrap();
    assert_eq!(read().unwrap().text, "dale");
    // This engine has it now: sent again, it is answered from there.
    submit().await.unwrap();
}

/// A voice capture's transcript: voice, with the device its client said.
#[tokio::test]
async fn a_voice_capture_for_the_new_core_says_what_it_was_spoken_into() {
    let (app, _db, _dir, driver) = general_on(Engine::New);
    let store = &app.shared.store;
    let spoken = |client: Option<Value>| {
        let id = uuid::Uuid::now_v7().to_string();
        let binding = page_binding(&app).as_str().unwrap().to_owned();
        let mut input = store
            .conversation_input_capture(100, A, &binding, &id, "dicho")
            .unwrap()
            .0;
        store
            .conversation_input_record_client(
                &mut input,
                client.map(|c| serde_json::from_value(c).unwrap()),
            )
            .unwrap();
        input.voice = Some(crate::store::ConversationVoice {
            transcription_profile: None,
            avatar_interrupt: None,
            late: None,
            preserve_original: None,
            audio_sha256: "b".repeat(64),
            mime: "audio/webm".into(),
            capture_stop: None,
            transcription: None,
        });
        new_core::journal_input(&app, &input).unwrap();
        driver.journal(&key(A)).unwrap().pop().unwrap().payload
    };
    let phone = spoken(Some(json!({"surface": "daimonapp-web", "device": "phone"})));
    assert_eq!(phone["voice"], true);
    assert_eq!(
        phone["client"],
        json!({"surface": "voice", "device": "phone"})
    );
    assert_eq!(spoken(None)["client"], json!({"surface": "voice"}));
}

/// What selects the topic in the app, as its page names it.
fn selected(app: &App, k: SessionKey) -> Value {
    let store = &app.shared.store;
    let all = store.conversation_workspace_destinations(100, A).unwrap();
    let key = key(k);
    let items = all["items"].as_array().unwrap();
    let one = items.iter().find(|v| v["audio_key"] == key.as_str());
    one.unwrap_or_else(|| panic!("{all}"))["destination"].clone()
}

/// A message for the conversation that they chose in the app, given to it and not
/// handed over yet.
fn given_to(app: &App, k: SessionKey, text: &str) -> String {
    let store = &app.shared.store;
    let profile = routing::profile(&app.shared).unwrap();
    let to = serde_json::from_value(selected(app, k)).unwrap();
    let id = uuid::Uuid::now_v7().to_string();
    let binding = page_binding(app).as_str().unwrap().to_owned();
    store
        .conversation_input_capture_reply(100, A, &binding, &id, text, Some(to))
        .unwrap();
    match store.conversation_route(100, &id, &profile, None).unwrap() {
        Some(crate::store::ConversationRouteAction::Worker(i, _)) => i.id,
        _ => panic!("{text} was not given to it"),
    }
}

/// What of topic B a clip selects.
enum Selects {
    Topic,
    Work,
    Question,
    /// Heard, and not answered: it is for the conversation they wrote in.
    QuestionAsContext,
}

/// A general of this engine whose transcriber works only when the person asked
/// for a new attempt, and one clip of it that failed (#2045).
#[cfg(unix)]
struct FailedClip {
    app: App,
    _db: NamedTempFile,
    dir: TempDir,
    driver: FlagStore,
    clip: std::path::PathBuf,
    /// What the client sends for it, but `asked`.
    request: Value,
}

#[cfg(unix)]
impl FailedClip {
    async fn new(profile: Option<&str>) -> Self {
        Self::with(profile, &["openai", "openai-live"]).await
    }

    async fn with(profile: Option<&str>, configured: &[&str]) -> Self {
        use sha2::Digest;
        use std::os::unix::fs::PermissionsExt;
        let (mut app, db, dir, driver) = general_on(Engine::Old);
        let at = |name: &str| dir.path().join(name).display().to_string();
        let words = r#"echo '{"text":"lo que dije","final":true}'"#;
        let file = format!(
            r#"echo call >> '{}'
[ "$DAIMON_VOICE_NEW_ATTEMPT" = 1 ] || {{ echo '{{"cause":"network"}}'; exit 1; }}
[ -e '{}' ] && {{ echo '{{"cause":"quota"}}'; exit 1; }}
{words}"#,
            at("calls"),
            at("fails")
        );
        // The reader of a live session's receipt: none, or one that is wrong.
        let live = format!(
            r#"[ -e '{}' ] && {{ {words}; exit; }}
[ -e '{}' ] && {{ echo '{{"cause":"other"}}'; exit 1; }}
echo '{{"cause":"no_receipt"}}'; exit 1"#,
            at("receipt"),
            at("wrong")
        );
        let shell = |script: &str| json!(["/bin/sh", "-c", script, "voice"]);
        Arc::get_mut(&mut app.shared).unwrap().config.voice = Some(
            serde_json::from_value(json!({"transcription_command": shell(&file),
            "transcriber_label": "fixture", "transcription_profiles": {
                "openai": {"transcription_command": shell(&file), "transcriber_label": "file"},
                "openai-live": {"transcription_command": shell(&live),
                    "transcriber_label": "live"}}}))
            .unwrap(),
        );
        let voice = Arc::get_mut(&mut app.shared).unwrap().config.voice.as_mut();
        (voice.unwrap().transcription_profiles)
            .retain(|name, _| configured.contains(&name.as_str()));
        let id = uuid::Uuid::now_v7().to_string();
        let kept = std::path::PathBuf::from(format!("{}.voice", db.path().display()));
        std::fs::create_dir(&kept).unwrap();
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o700)).unwrap();
        let clip = kept.join(&id);
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=0.2"])
            .args(["-f", "wav"])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::set_permissions(&clip, std::fs::Permissions::from_mode(0o600)).unwrap();
        let digest = format!("{:x}", sha2::Sha256::digest(std::fs::read(&clip).unwrap()));
        let binding = page_binding(&app);
        let mut submit =
            json!({"binding": binding, "id": id, "audio_sha256": digest, "mime": "audio/wav"});
        if let Some(profile) = profile {
            submit["transcription_profile"] = json!(profile);
        }
        let request = json!({"binding": binding, "id": id, "again": true, "audio_sha256": digest});
        let failed = Self {
            app,
            _db: db,
            dir,
            driver,
            clip,
            request,
        };
        failed
            .command(format!("voice submit {submit}"))
            .await
            .unwrap();
        assert_eq!(failed.settled().await["phase"], "preparation_unconfirmed");
        failed
    }

    async fn command(&self, text: String) -> Result<Value> {
        conversation_inputs::command_input(&self.app, 100, &text).await
    }

    async fn again(&self, asked: u32) -> Result<Value> {
        let mut request = self.request.clone();
        request["asked"] = json!(asked);
        self.command(format!("voice recover {request}")).await
    }

    async fn settled(&self) -> Value {
        let id = self.request["id"].as_str().unwrap();
        for _ in 0..200 {
            let status = self.command(format!("status {id}")).await.unwrap();
            if status["phase"] != "preparing" {
                return status;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the preparation did not end");
    }

    /// The notices the conversation has after a pass of the alert loop.
    fn told(&self) -> Vec<Value> {
        voice_told::run(&self.app, 100, &mut Default::default()).unwrap();
        self.notices(A)
    }

    fn notices(&self, at: SessionKey) -> Vec<Value> {
        let journal = self.driver.journal(&key(at)).unwrap();
        (journal.into_iter().filter(|e| e.entry == EntryPoint::Alert))
            .map(|e| e.payload)
            .collect()
    }

    /// A clip that failed, captured with a selection of topic B, where the new
    /// core has both since then.
    async fn selecting(what: Selects) -> Self {
        let mut f = Self::new(None).await;
        let config = &mut Arc::get_mut(&mut f.app.shared).unwrap().config;
        config.telegram.enabled = false;
        config.interaction.as_mut().unwrap().targets =
            serde_json::from_value(json!([{"name": "Bee", "topic_id": B.thread_id}])).unwrap();
        let store = &f.app.shared.store;
        let defaults = &f.app.shared.session_defaults;
        store.ensure_session(B, 100, defaults).unwrap();
        store.set_session_codex_thread(B, "native-bee").unwrap();
        let reply = match what {
            Selects::Topic => selected(&f.app, B),
            Selects::Work => f.work_of_bee().1,
            Selects::Question | Selects::QuestionAsContext => {
                let mut asked = f.question_of_bee().await;
                asked["context_only"] = json!(matches!(what, Selects::QuestionAsContext));
                asked
            }
        };
        let sent = f.send(reply).await;
        assert!(sent["phase"] == "preparing", "{sent}");
        assert_eq!(f.settled().await["phase"], "preparation_unconfirmed");
        let id = f.request["id"].as_str().unwrap().to_owned();
        let store = &f.app.shared.store;
        let kept = store.conversation_input_read(100, A, &id).unwrap();
        assert_eq!(kept.focus.unwrap().target, B, "what it was for is kept");
        // The question closes, and with it what waits for its answer.
        f.app.shared.pending_questions.lock().await.clear();
        for _ in 0..100 {
            if Arc::strong_count(&f.app.shared) == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        f.move_to_new_core(Arc::new(StdMutex::new(Some(true))));
        f.driver.assign(&key(B), Engine::New, now()).unwrap();
        f
    }

    /// A message from the app that topic B has, and what selects it.
    fn work_of_bee(&self) -> (String, Value) {
        let store = &self.app.shared.store;
        let given = given_to(&self.app, B, "go on with it");
        let given = store.interaction_source(&given, 100).unwrap().event_id;
        let reply = store.conversation_continuation(100, A, &given).unwrap();
        (given, json!(reply.unwrap()))
    }

    /// The turn of topic B for a message from the app asks the person something:
    /// what selects that question.
    async fn question_of_bee(&self) -> Value {
        let store = &self.app.shared.store;
        let (given, _) = self.work_of_bee();
        let request = super::tests::sample_turn_request(B);
        let session = store.get_session(B).unwrap().unwrap().id;
        let turn = store.record_turn_started(session, &request).unwrap();
        store.record_turn_native_thread(turn, "native-bee").unwrap();
        self.change(&format!(
            "INSERT OR REPLACE INTO conversation_returns(human_id,native_thread,source_input,selected_at)
             VALUES(100,'native-bee','{given}','2027-01-01T00:00:00Z')"
        ));
        let asks = serde_json::from_value(json!({"threadId": "native-bee", "turnId": "t",
            "itemId": "i", "isBlocking": true,
            "questions": [{"id": "q", "header": "Bed", "question": "Which bed?"}]}))
        .unwrap();
        let (app, id) = (
            self.app.clone(),
            crate::user_input::NativeRequestId::Number(1),
        );
        let (closed, route) = (self.app.shared.shutdown.clone(), None);
        // Its turn is not there to take an answer: it only has to be open.
        let answer = questions::begin_dialogue(app, B, turn, 100, id, asks, closed, route);
        std::mem::forget(answer.await.unwrap());
        for _ in 0..100 {
            let open = conversation_requests::command(&self.app, 100, "list 0").await;
            let open = open.unwrap()["items"].as_array_mut().unwrap().pop();
            let open = open.unwrap_or_default();
            if open["actionable"] == true {
                let id = open["id"].as_str().unwrap();
                return json!({"source": format!("request:{id}"), "revision": open["revision"]});
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the question is not open");
    }

    /// Another clip, sent now. It is the only one left.
    async fn send(&mut self, reply: Value) -> Value {
        let id = uuid::Uuid::now_v7().to_string();
        let clip = self.clip.with_file_name(&id);
        std::fs::copy(&self.clip, &clip).unwrap();
        self.clip = clip;
        let mut sent = json!({"binding": self.request["binding"], "id": id, "mime": "audio/wav",
            "audio_sha256": self.request["audio_sha256"]});
        if !reply.is_null() {
            sent["reply"] = reply;
        }
        self.request["id"] = json!(id);
        let shown = self.command(format!("voice submit {sent}")).await.unwrap();
        self.change(&format!("DELETE FROM conversation_inputs WHERE id!='{id}'"));
        shown
    }

    /// How many notices A and B have after a pass.
    fn told_each(&self) -> (usize, usize) {
        (self.told().len(), self.notices(B).len())
    }

    fn change(&self, sql: &str) {
        let db = rusqlite::Connection::open(self._db.path()).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        db.execute_batch(sql).unwrap();
    }

    /// How often a file transcriber ran.
    fn calls(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("calls"))
            .map_or(0, |calls| calls.lines().count())
    }

    /// The new core has the conversation, behind a door that says whether it
    /// takes work, or that it does not know the question.
    fn move_to_new_core(&mut self, takes: Arc<StdMutex<Option<bool>>>) {
        use std::io::{BufRead as _, Write as _};
        use std::os::unix::fs::PermissionsExt;
        let door = self.dir.path().join("door.sock");
        let listener = std::os::unix::net::UnixListener::bind(&door).unwrap();
        std::fs::set_permissions(&door, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut line = String::new();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let _ = reader.read_line(&mut line);
                let answer = match *takes.lock().unwrap() {
                    Some(takes) if line.trim() == r#"{"takes_work":"100:7"}"# => {
                        json!({"takes_work": takes})
                    }
                    _ => json!({"refused": "a request has instruction, text"}),
                };
                let _ = writeln!(stream, "{answer}");
            }
        });
        self.driver.assign(&key(A), Engine::New, now()).unwrap();
        self.doors([(key(A).as_str().to_owned(), door)].into());
    }

    fn doors(&mut self, doors: std::collections::BTreeMap<String, std::path::PathBuf>) {
        let shared = Arc::get_mut(&mut self.app.shared).unwrap();
        shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
            store: self.dir.path().join("flag.sqlite"),
            topics: vec!["*".into()],
            cross_engine: false,
            doors,
            old_engine_off: false,
            new_topic_door: None,
            global_stop: None,
            goes_on: Default::default(),
        }))
        .unwrap()
        .into();
    }
}

/// #2187: the new core's conversation is told once that a clip for it has no
/// words, as the system, also when it was not told at the failure or when the
/// person's new attempt fails too.
#[cfg(unix)]
#[tokio::test]
async fn the_daimon_is_told_once_of_a_clip_that_could_not_be_written_down() {
    let mut f = FailedClip::new(None).await;
    f.change(
        r#"UPDATE conversation_inputs SET created_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-2 hours'),
           doc=json_set(doc,'$.client',json('{"surface":"daimonapp-web","device":"phone"}'))"#,
    );
    let woken = f.app.shared.alerts_wakeup.notified();
    let woken = tokio::time::timeout(std::time::Duration::from_secs(1), woken).await;
    assert!(woken.is_ok(), "the failure wakes the alert loop");
    assert!(f.told().is_empty(), "the old engine is left as it was");
    f.move_to_new_core(Arc::new(StdMutex::new(Some(true))));
    let told = f.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["module"], "alerts");
    assert!(told[0].get("author").is_none());
    let text = told[0]["text"].as_str().unwrap();
    for said in [
        "your human sent you at 20",
        " UTC from DaimonApp web (phone) could not be written down and did not reach you",
        "Its sound is kept.",
        "Transcribe again",
        "not something your human said",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    let id = f.request["id"].as_str().unwrap();
    for private in [id, "network", f.dir.path().to_str().unwrap()] {
        assert!(!text.contains(private), "{private}: {text}");
    }
    std::fs::write(f.dir.path().join("fails"), "").unwrap();
    f.again(0).await.unwrap();
    f.settled().await;
    assert_eq!(f.told(), told, "another failure is not another notice");
    std::fs::remove_file(f.dir.path().join("fails")).unwrap();
    f.again(1).await.unwrap();
    assert_eq!(f.settled().await["phase"], "journaled");
    assert_eq!(f.told(), told);
}

/// What the command under test does of each clip: the real adapter under an
/// interpreter without the modules, until `repaired` is there, or for so many
/// tries.
#[cfg(unix)]
impl FailedClip {
    fn cannot_begin(&mut self, tries: usize) {
        use std::os::unix::fs::PermissionsExt;
        let at = |name: &str| self.dir.path().join(name).display().to_string();
        let binding = json!({"schema": "telecodex.interaction-asr/v1", "provider": "openai",
            "model": "gpt-transcribe", "key_file": at("key"), "cache_root": at("cache"),
            "languages": ["es"]});
        std::fs::write(at("binding"), binding.to_string()).unwrap();
        let private = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(at("binding"), private).unwrap();
        std::fs::remove_file(at("calls")).unwrap();
        let script = format!(
            r#"echo call >> '{calls}'
[ -e '{repaired}' ] || [ "$(wc -l < '{calls}')" -gt {tries} ] && {{ echo '{{"text":"lo que dije"}}'; exit; }}
exec python3 -B -S '{root}/scripts/interaction_asr.py' --binding '{binding}' "$1""#,
            calls = at("calls"),
            repaired = at("repaired"),
            root = env!("CARGO_MANIFEST_DIR"),
            binding = at("binding"),
        );
        let config = &mut Arc::get_mut(&mut self.app.shared).unwrap().config;
        config.voice = Some(
            serde_json::from_value(json!({"transcriber_label": "file",
                "transcription_command": ["/bin/sh", "-c", script, "voice"]}))
            .unwrap(),
        );
        // The service of the alerts keeps what it takes.
        let takes = r#"import json, sys
p = json.load(sys.stdin)
open(sys.argv[1], "a").write(json.dumps(p) + "\n")
print(json.dumps({k: p[k] for k in ("schema", "producer_id", "incident_id", "revision")}))"#;
        config.alerts = serde_json::from_value(json!({"interval_seconds": 5, "service": {
            "command": ["python3", "-c", takes, at("alerts")], "human_id": 100, "producer_id": "gateway",
            "receiving_scope": "scope", "resource_ref": "gateway"}}))
        .unwrap();
    }

    /// The alerts the service took, when there are so many.
    async fn alerts(&self, many: usize) -> Vec<Value> {
        for _ in 0..200 {
            let took = std::fs::read_to_string(self.dir.path().join("alerts")).unwrap_or_default();
            let took: Vec<Value> = took
                .lines()
                .map_while(|line| serde_json::from_str(line).ok())
                .collect();
            if took.len() >= many {
                return took;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("not {many} alerts");
    }
}

/// #2199: the real command under an interpreter without the modules. The log,
/// the stored cause and the daimon are told that it could not begin; it is tried
/// four times in all, and then stays; two clips are one alert, which ends when
/// one is written down.
#[cfg(unix)]
#[tokio::test]
async fn a_clip_whose_command_cannot_begin_says_so_everywhere_and_is_one_alert() {
    let mut f = FailedClip::new(None).await;
    f.move_to_new_core(Arc::new(StdMutex::new(Some(true))));
    f.cannot_begin(usize::MAX >> 1);
    let log = f.dir.path().join("log");
    let file = Arc::new(std::fs::File::create(&log).unwrap());
    let writes = tracing_subscriber::fmt().with_writer(file).with_ansi(false);
    // With one alone, a test beside this one could turn these lines off for all.
    let _second = tracing::Dispatch::new(tracing_subscriber::registry());
    let _logged = tracing::subscriber::set_default(writes.finish());
    let calls = |f: &FailedClip| {
        std::fs::read_to_string(f.dir.path().join("calls"))
            .unwrap()
            .lines()
            .count()
    };

    let sent = f.send(Value::Null).await;
    assert_eq!(sent["phase"], "preparing", "{sent}");
    let failed = f.settled().await;
    assert_eq!(
        failed["voice_again"],
        json!({"offered": true, "why_not": null, "asked": 0, "failure": {"class": "not_started",
            "exit_status": 1, "provider_called": false, "tries": 4}})
    );
    assert_eq!(calls(&f), 4, "the last one is told, and it stops");
    let told = f.told();
    let text = told[0]["text"].as_str().unwrap();
    for said in [
        "could not begin on this host",
        "No provider was called; it was tried 4 times.",
        "Its sound is kept.",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    let logged = std::fs::read_to_string(&log).unwrap();
    let tried = logged.matches("it is tried again").count();
    assert_eq!(tried, 3, "{logged}");
    let waits = [1, 2, 3].map(|n| {
        let line = logged
            .lines()
            .find(|line| line.contains(&format!("tries={n} wait_seconds=")));
        let wait = line.unwrap().split("wait_seconds=").nth(1).unwrap();
        wait.split_whitespace()
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
    });
    assert!(waits.is_sorted_by(|a, b| a < b), "{waits:?}");
    let last = logged.lines().find(|line| line.contains("stage="));
    let last = last.unwrap_or_else(|| panic!("{logged}"));
    for said in [
        "class=Some(NotStarted)",
        "exit_status=Some(1)",
        "provider_called=Some(false)",
        "tries=Some(4)",
    ] {
        assert!(last.contains(said), "{said}: {last}");
    }
    for kept in [&logged, text, &failed.to_string()] {
        assert!(
            !kept.contains("interaction_asr") && !kept.contains("httpx"),
            "{kept}"
        );
    }

    let second = f.send(Value::Null).await;
    assert_eq!(second["phase"], "preparing");
    assert_eq!(
        f.settled().await["voice_again"]["failure"]["class"],
        "not_started"
    );
    let running = tokio::spawn(alert_loop::run(f.app.clone()));
    let open = f.alerts(1).await;
    assert_eq!(open[0]["phase"], "voice_transcription");
    assert_eq!(open[0]["processing_state"], "open");
    std::fs::write(f.dir.path().join("repaired"), "").unwrap();
    f.again(0).await.unwrap();
    assert_eq!(f.settled().await["text"], "lo que dije");
    f.app.shared.alerts_wakeup.notify_one();
    let all = f.alerts(2).await;
    assert_eq!(all.len(), 2, "one for the host, and its end: {all:?}");
    assert_eq!(all[1]["processing_state"], "resolved");
    assert_eq!(all[1]["incident_id"], all[0]["incident_id"]);
    f.app.shared.shutdown.cancel();
    running.await.unwrap();
}

/// #2199: what could not begin is written down by itself once it can. A failure
/// that may have reached a provider waits for the person, as before.
#[cfg(unix)]
#[tokio::test]
async fn only_a_clip_that_reached_no_provider_is_tried_again_by_itself() {
    let mut f = FailedClip::new(None).await;
    f.move_to_new_core(Arc::new(StdMutex::new(Some(true))));
    f.cannot_begin(2);
    f.send(Value::Null).await;
    assert_eq!(f.settled().await["text"], "lo que dije");
    let calls = || {
        std::fs::read_to_string(f.dir.path().join("calls"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(calls(), 3);
    assert!(
        f.notices(A).is_empty(),
        "the daimon has the words, and no notice"
    );

    for (answer, class) in [
        // It ended without a word: nobody knows how far it came.
        ("", "not_started"),
        (r#"{"cause":"network","provider_called":true}"#, "network"),
        (r#"{"cause":"other","provider_called":false}"#, "other"),
    ] {
        let mut f = FailedClip::new(None).await;
        f.move_to_new_core(Arc::new(StdMutex::new(Some(true))));
        f.cannot_begin(0);
        let calls = f.dir.path().join("calls").display().to_string();
        let script = format!("echo call >> '{calls}'; printf '%s' '{answer}'; exit 1");
        let config = &mut Arc::get_mut(&mut f.app.shared).unwrap().config;
        config.voice.as_mut().unwrap().transcription_command =
            ["/bin/sh", "-c", &script, "voice"].map(String::from).into();
        f.send(Value::Null).await;
        let failed = f.settled().await;
        assert_eq!(failed["voice_again"]["failure"]["class"], class, "{failed}");
        assert!(failed["voice_again"]["failure"].get("tries").is_none());
        assert_eq!(
            std::fs::read_to_string(&calls).unwrap().lines().count(),
            1,
            "{class}"
        );
    }
}

/// #2187: with no selection, or one that is only context, it is for the
/// conversation the person wrote in.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_clip_that_selects_nothing_is_told_where_it_was_said() {
    let f = FailedClip::selecting(Selects::QuestionAsContext).await;
    assert_eq!(f.told_each(), (1, 0), "only context");
    f.change("DELETE FROM sessions WHERE thread_id=8");
    assert_eq!(f.told_each(), (1, 0));
}

/// SabioAstra on #2192, 1: the answer to another Topic's question is told there,
/// also once the question is no longer open.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_answer_is_told_to_the_topic_that_asked() {
    let f = FailedClip::selecting(Selects::Question).await;
    assert_eq!(f.told_each(), (0, 1));
    assert_eq!(f.told_each(), (0, 1));
}

/// SabioAstra on #2192, 1: and one on another Topic's work, to that Topic.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_clip_on_the_work_of_a_topic_is_told_to_that_topic() {
    let f = FailedClip::selecting(Selects::Work).await;
    assert_eq!(f.told_each(), (0, 1));
}

/// SabioAstra on #2192, 1: a selection that is gone is never another place's:
/// not after its notice, nor before it, which the log says once.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_clip_for_a_topic_that_is_gone_is_told_nowhere_else() {
    let f = FailedClip::selecting(Selects::Topic).await;
    assert_eq!(f.told_each(), (0, 1));
    f.change("DELETE FROM sessions WHERE thread_id=8");
    assert_eq!(f.told_each(), (0, 1), "one clip, one notice");

    for gone in [
        "DELETE FROM sessions WHERE thread_id=8",
        "UPDATE sessions SET creator_user_id=101 WHERE thread_id=8",
        "UPDATE sessions SET force_fresh_thread=1 WHERE thread_id=8",
    ] {
        for phase in ["preparation_unconfirmed", "retained_unsent"] {
            let f = FailedClip::selecting(Selects::Topic).await;
            f.change(&format!("UPDATE conversation_inputs SET phase='{phase}'"));
            f.change(gone);
            let mut said = Default::default();
            for _ in 0..2 {
                voice_told::run(&f.app, 100, &mut said).unwrap();
                assert_eq!(said.len(), 1, "{phase}: {gone}");
            }
            assert_eq!(f.told_each(), (0, 0), "{phase}: {gone}");
            f.change(
                r#"UPDATE conversation_inputs SET created_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-25 hours')"#,
            );
            voice_told::run(&f.app, 100, &mut said).unwrap();
            assert!(said.is_empty(), "only those of the last pass are kept");
        }
    }
}

/// #2193: a clip that found every place taken, or its conversation held, is
/// told once as what it is, and nothing transcribes it.
#[cfg(unix)]
#[tokio::test]
async fn the_daimon_is_told_once_of_a_clip_whose_transcription_never_began() {
    for held in [false, true] {
        let mut f = FailedClip::new(None).await;
        f.move_to_new_core(Arc::new(StdMutex::new(Some(true))));
        // The wake of the clip that failed.
        f.app.shared.alerts_wakeup.notified().await;
        let calls = f.calls();
        if held {
            let store = &f.app.shared.store;
            store
                .save_bot_state("native_writer_hold:100:7", "{}")
                .unwrap();
            let sent = f.send(Value::Null).await;
            assert_eq!(sent["phase"], "retained_unsent", "{sent}");
        } else {
            let places = f.app.shared.voice_preparations.clone();
            let _taken = places.acquire_many_owned(2).await.unwrap();
            let sent = f.send(Value::Null).await;
            assert_eq!(sent["phase"], "retained_unsent", "{sent}");
        }
        let woken = f.app.shared.alerts_wakeup.notified();
        let woken = tokio::time::timeout(std::time::Duration::from_secs(1), woken).await;
        assert!(woken.is_ok(), "it wakes the alert loop");

        f.change("CREATE TABLE kept AS SELECT doc,created_at FROM conversation_inputs");
        for other in [
            r#"doc=json_set(doc,'$.voice.avatar_interrupt',json('true'))"#,
            r#"doc=json_set(doc,'$.voice.transcription',json('{"audio_sha256":"a",
                "configured_transcriber":"c","committed_at":"2027-01-01T00:00:00Z","audio_millis":1,
                "preparation_millis":1,"transcription_millis":1,"interpretation":"i"}'))"#,
            r#"doc=json_remove(doc,'$.voice')"#,
            r#"doc=json_set(doc,'$.client',json('{"surface":"deploy-canary"}'))"#,
            r#"created_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-25 hours')"#,
        ] {
            f.change(&format!("UPDATE conversation_inputs SET {other}"));
            assert!(f.told().is_empty(), "{other}");
            f.change(
                "UPDATE conversation_inputs SET (doc,created_at)=(SELECT doc,created_at FROM kept)",
            );
        }

        let told = f.told();
        assert_eq!(told.len(), 1, "{told:?}");
        let text = told[0]["text"].as_str().unwrap();
        for said in [
            "was not written down: its transcription never began, and it did not reach you",
            "What it says is not known. Its sound is kept.",
            "can record it again or write it",
        ] {
            assert!(text.contains(said), "{said}: {text}");
        }
        assert!(!text.contains("could not") && !text.contains("Transcribe again"));
        assert_eq!(f.told(), told, "one clip, one notice");
        assert_eq!(f.calls(), calls, "nothing transcribes it");
        assert_eq!(f.settled().await["phase"], "retained_unsent");
    }
}

/// #2187: a clip with no sound, one of the Avatar, a canary's and one that
/// failed long ago give no notice; one whose sound is gone does not offer it.
#[cfg(unix)]
#[tokio::test]
async fn only_a_recent_clip_of_the_person_with_sound_is_told() {
    let mut f = FailedClip::new(None).await;
    f.move_to_new_core(Arc::new(StdMutex::new(Some(true))));
    f.change("CREATE TABLE kept AS SELECT doc,created_at FROM conversation_inputs");
    for other in [
        r#"doc=json_set(doc,'$.voice_failure_cause.class','silence')"#,
        r#"doc=json_set(doc,'$.foreground_dialogue','d')"#,
        r#"doc=json_set(doc,'$.voice.avatar_interrupt',json('true'))"#,
        r#"doc=json_set(doc,'$.client',json('{"surface":"deploy-canary"}'))"#,
        r#"created_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-25 hours')"#,
    ] {
        f.change(&format!("UPDATE conversation_inputs SET {other}"));
        assert!(f.told().is_empty(), "{other}");
        f.change(
            "UPDATE conversation_inputs SET (doc,created_at)=(SELECT doc,created_at FROM kept)",
        );
    }
    std::fs::remove_file(&f.clip).unwrap();
    let told = f.told();
    assert_eq!(told.len(), 1);
    let text = told[0]["text"].as_str().unwrap();
    assert!(text.contains("record it again or write it"), "{text}");
    assert!(!text.contains("sound is kept") && !text.contains("Transcribe again"));
}

/// #2045: a clip that failed while this engine had the conversation, and that
/// the person asks to transcribe again once the new core has it: one call, one
/// message there, whatever they press.
#[cfg(unix)]
#[tokio::test]
async fn a_clip_transcribed_again_reaches_the_engine_that_has_the_conversation_once() {
    let mut f = FailedClip::new(None).await;
    assert_eq!(
        f.settled().await["voice_again"],
        json!({"offered": true, "why_not": null, "asked": 0,
            "failure": {"class": "network", "exit_status": 1}})
    );
    f.move_to_new_core(Arc::new(StdMutex::new(Some(true))));
    let digest = f.request["audio_sha256"].take();
    f.request["audio_sha256"] = json!("0".repeat(64));
    assert!(f.again(0).await.is_err());
    f.request["audio_sha256"] = digest;
    let (one, two) = tokio::join!(f.again(0), f.again(0));
    for answer in [one, two].into_iter().flatten() {
        assert_eq!(answer["id"], f.request["id"]);
    }
    let done = f.settled().await;
    assert_eq!(done["phase"], "journaled", "{done}");
    assert_eq!(done["text"], "lo que dije");
    assert!(done.get("voice_again").is_none() && !f.clip.exists());
    f.again(0).await.unwrap();
    f.again(1).await.unwrap();
    let journal = f.driver.journal(&key(A)).unwrap();
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0].payload["text"], "lo que dije");
    assert_eq!(f.calls(), 2);
}

/// SabioAstra on #2045, 1: the request names the failure the person saw. Sent
/// again after that attempt failed too, it starts nothing.
#[cfg(unix)]
#[tokio::test]
async fn one_press_is_one_call_also_when_its_request_comes_again_after_a_failure() {
    let f = FailedClip::new(None).await;
    let fails = f.dir.path().join("fails");
    std::fs::write(&fails, "").unwrap();
    f.again(0).await.unwrap();
    let expected = json!({"offered": true, "why_not": null, "asked": 1,
        "failure": {"class": "quota", "exit_status": 1}});
    assert_eq!(f.settled().await["voice_again"], expected);
    for _ in 0..2 {
        let repeated = f.again(0).await.unwrap();
        assert_eq!(repeated["phase"], "preparation_unconfirmed");
        assert_eq!(repeated["voice_again"], expected);
    }
    assert_eq!(f.calls(), 2);
    std::fs::remove_file(&fails).unwrap();
    f.again(1).await.unwrap();
    assert_eq!(f.settled().await["text"], "lo que dije");
    assert_eq!(f.calls(), 3);
    let unnamed = f.command(format!("voice recover {}", f.request)).await;
    assert!(unnamed.is_err(), "it names no failure");
}

/// #2187: a live session that left no transcript is not the end of the clip: its
/// kept sound goes once to the file transcriber beside it, which the proof
/// names. If that fails too, the person can ask again, and only they.
#[cfg(unix)]
#[tokio::test]
async fn a_live_clip_with_no_receipt_is_transcribed_from_its_sound() {
    let f = FailedClip::new(Some("openai-live")).await;
    assert_eq!(f.calls(), 1, "one call of the file transcriber");
    let failed = json!({"offered": true, "why_not": null, "asked": 0,
        "failure": {"class": "network", "exit_status": 1}});
    assert_eq!(f.settled().await["voice_again"], failed);
    // The same upload again, as after a restart, and the reader of completed
    // transcripts call nobody.
    let mut request = f.request.clone();
    request.as_object_mut().unwrap().remove("again");
    let _ = f.command(format!("voice recover {request}")).await;
    request["mime"] = json!("audio/wav");
    request["transcription_profile"] = json!("openai-live");
    f.command(format!("voice submit {request}")).await.unwrap();
    assert_eq!(f.settled().await["voice_again"], failed);
    assert_eq!(f.calls(), 1);
    f.again(0).await.unwrap();
    let done = f.settled().await;
    assert_eq!(done["text"], "lo que dije", "{done}");
    assert_eq!(done["voice"]["transcription_profile"], "openai-live");
    let by = &done["voice"]["transcription"]["configured_transcriber"];
    assert_eq!(by, "file");
    assert_eq!(f.calls(), 2);
}

/// #2187: a receipt that came late is read first, and one that is wrong stays a
/// failure, also when the person asks again.
#[cfg(unix)]
#[tokio::test]
async fn a_live_receipt_is_read_before_any_call_and_a_wrong_one_is_a_failure() {
    let f = FailedClip::new(Some("openai-live")).await;
    std::fs::write(f.dir.path().join("wrong"), "").unwrap();
    f.again(0).await.unwrap();
    let state = &f.settled().await["voice_again"];
    assert_eq!(state["failure"]["class"], "other", "{state}");
    std::fs::write(f.dir.path().join("receipt"), "").unwrap();
    f.again(1).await.unwrap();
    let done = f.settled().await;
    let by = &done["voice"]["transcription"]["configured_transcriber"];
    assert_eq!(by, "live", "{done}");
    assert_eq!(f.calls(), 1, "only that of the first failure");
}

/// #2187: with no file transcriber beside it, nothing is offered.
#[cfg(unix)]
#[tokio::test]
async fn a_live_clip_with_no_file_transcriber_beside_it_only_fails() {
    let f = FailedClip::with(Some("openai-live"), &["openai-live"]).await;
    let state = &f.settled().await["voice_again"];
    assert_eq!(state["offered"], false);
    assert_eq!(state["why_not"], "not_configured");
    assert_eq!(state["failure"]["class"], "no_receipt");
    assert_eq!(f.calls(), 0);
}

/// SabioAstra on #2045, 5: the engine that has the conversation says first
/// whether it takes work: stopped there with no fence here, moving, or not
/// readable, nothing is called and the press is not used up.
#[cfg(unix)]
#[tokio::test]
async fn nothing_is_transcribed_while_the_owner_takes_no_work_or_cannot_be_read() {
    let mut f = FailedClip::new(None).await;
    let refused = async |f: &FailedClip, why: &str| {
        let answer = f.again(0).await.unwrap();
        assert_eq!(answer["phase"], "preparation_unconfirmed", "{why}");
        let state = &answer["voice_again"];
        assert_eq!(state["offered"], false, "{why}");
        assert_eq!(state["why_not"], why);
        assert_eq!(state["asked"], 0, "{why}");
        assert_eq!(f.calls(), 1, "{why}");
    };
    let lease = now() + 60_000;
    let moving = f.driver.begin(&key(A), Engine::New, now(), lease).unwrap();
    refused(&f, "moving").await;
    f.driver.abort(&moving.id, "test", now()).unwrap();
    let takes = Arc::new(StdMutex::new(Some(false)));
    f.move_to_new_core(takes.clone());
    refused(&f, "held").await;
    // An entry of an earlier release does not know the question.
    *takes.lock().unwrap() = None;
    refused(&f, "owner_unreadable").await;
    f.doors(Default::default());
    refused(&f, "owner_unreadable").await;
    let door = f.dir.path().join("door.sock");
    f.doors([(key(A).as_str().to_owned(), door)].into());
    *takes.lock().unwrap() = Some(true);
    f.again(0).await.unwrap();
    assert_eq!(f.settled().await["phase"], "journaled");
    assert_eq!(f.calls(), 2);
}

/// SabioAstra r6 #1797-1: a control whose selection names no conversation
/// (a typo) changes none: the general stays stopped, nothing is journaled,
/// and the person is told.
#[tokio::test]
async fn a_control_with_a_selection_that_names_nothing_changes_nothing() {
    let (app, _db, _dir, driver) = general_with_bee(Engine::New);
    let answer =
        conversation_inputs::command_input(&app, 100, &web_submit(&app, "/stop", Value::Null))
            .await
            .unwrap();
    assert_eq!(answer["phase"], "journaled");
    for text in ["#BeeTypo /resume", "#BeeTypo /stop"] {
        let refused =
            conversation_inputs::command_input(&app, 100, &web_submit(&app, text, Value::Null))
                .await
                .unwrap_err()
                .to_string();
        assert!(
            refused.contains("#BeeTypo") && refused.contains("nothing was stopped or resumed"),
            "{refused}"
        );
    }
    let journal = driver.journal(&key(A)).unwrap();
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0].payload["op"], "stop");
    assert!(driver.journal(&key(B)).unwrap().is_empty());
}

/// SabioAstra r7 #1797-1: with Bee selected in the app, `#Bee /stop` stops
/// Bee; then, the selection kept, `#BeeTypo /resume` is refused: a typed
/// selection that names nothing is never replaced by the kept one, and Bee
/// stays stopped.
#[tokio::test]
async fn a_typo_selector_with_a_kept_selection_changes_nothing() {
    let (app, _db, _dir, driver) = general_with_bee(Engine::New);
    let destinations = app
        .shared
        .store
        .conversation_workspace_destinations(100, A)
        .unwrap();
    let bee = destinations["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["audio_key"] == "100:8")
        .unwrap_or_else(|| panic!("{destinations}"))["destination"]
        .clone();
    let answer =
        conversation_inputs::command_input(&app, 100, &web_submit(&app, "#Bee /stop", bee.clone()))
            .await
            .unwrap();
    assert_eq!(answer["phase"], "journaled", "{answer}");
    let refused =
        conversation_inputs::command_input(&app, 100, &web_submit(&app, "#BeeTypo /resume", bee))
            .await
            .unwrap_err()
            .to_string();
    assert!(
        refused.contains("#BeeTypo") && refused.contains("nothing was stopped or resumed"),
        "{refused}"
    );
    let journal = driver.journal(&key(B)).unwrap();
    let ops: Vec<_> = journal.iter().map(|i| i.payload["op"].clone()).collect();
    assert_eq!(ops, vec![json!("stop")], "{journal:?}");
    assert!(driver.journal(&key(A)).unwrap().is_empty());
}

/// SabioAstra r8 #1797-1: every target indication of a typed control that is
/// present must be valid, and they must agree; otherwise nothing changes.
/// The matrix of a typed name and a kept selection: valid, invalid, absent
/// and disagreeing. Bee (100:8) and Cee (100:9) are the new core's.
#[tokio::test]
async fn every_target_indication_of_a_control_is_valid_and_agrees() {
    const C: SessionKey = SessionKey {
        chat_id: 100,
        thread_id: 9,
    };
    // (typed, kept: "bee" | "cee" | "missing" | "", expected journal owner)
    let cases: &[(&str, &str, Option<SessionKey>)] = &[
        ("", "", Some(A)),
        ("#Bee ", "", Some(B)),
        ("", "bee", Some(B)),
        ("#Bee ", "bee", Some(B)),
        ("#BeeTypo ", "", None),
        ("#BeeTypo ", "bee", None),
        ("#BeeTypo ", "missing", None),
        ("", "missing", None),
        // The repro: a valid typed name never masks a kept selection that
        // names nothing.
        ("#Bee ", "missing", None),
        // Disagreeing, both ways.
        ("#Cee ", "bee", None),
        ("#Bee ", "cee", None),
    ];
    for &(typed, kept, expected) in cases {
        for op in ["/resume", "/stop"] {
            let (mut app, _db, _dir, mut driver) = general_with_bee(Engine::New);
            Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
                serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id,
                    "targets": [{"name": "Bee", "topic_id": B.thread_id}, {"name": "Cee", "topic_id": C.thread_id}]}))
                .unwrap(),
            );
            let store = &app.shared.store;
            store
                .ensure_session(C, 100, &app.shared.session_defaults)
                .unwrap();
            store.set_session_codex_thread(C, "native-cee").unwrap();
            driver.assign(&key(C), Engine::New, now()).unwrap();
            let destinations = store.conversation_workspace_destinations(100, A).unwrap();
            let destination = |audio: &str| {
                destinations["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|v| v["audio_key"] == audio)
                    .unwrap_or_else(|| panic!("{destinations}"))["destination"]
                    .clone()
            };
            let reply = match kept {
                "bee" => destination("100:8"),
                "cee" => destination("100:9"),
                "missing" => json!({"source": format!("delivery:{}", "a".repeat(32)),
                                    "revision": "b".repeat(64)}),
                _ => Value::Null,
            };
            let text = format!("{typed}{op}");
            let answer =
                conversation_inputs::command_input(&app, 100, &web_submit(&app, &text, reply))
                    .await;
            let journals: Vec<_> = [A, B, C]
                .iter()
                .map(|k| (*k, driver.journal(&key(*k)).unwrap().len()))
                .collect();
            match expected {
                Some(owner) => {
                    let answer = answer.unwrap_or_else(|e| panic!("{text} / {kept}: {e}"));
                    assert_eq!(answer["phase"], "journaled", "{text} / {kept}: {answer}");
                    for (k, n) in &journals {
                        assert_eq!(
                            *n,
                            usize::from(*k == owner),
                            "{text} / {kept}: {journals:?}"
                        );
                    }
                }
                None => {
                    let refused = answer.expect_err(&format!("{text} / {kept} was accepted"));
                    assert!(
                        refused
                            .to_string()
                            .contains("nothing was stopped or resumed"),
                        "{text} / {kept}: {refused}"
                    );
                    assert!(
                        journals.iter().all(|(_, n)| *n == 0),
                        "{text} / {kept} changed a conversation: {journals:?}"
                    );
                }
            }
        }
    }
}

/// SabioAstra r2 #1842-1: a queued heartbeat return is checked against its
/// pass before any inventory read or write (supersession included): a stale
/// pass is refused by the fence, never by the return's own row.
#[tokio::test]
async fn a_queued_heartbeat_return_is_fenced_before_its_supersession_check() {
    let (app, _db, _dir, mut driver) = flagged_app();
    let pass = heartbeat::fence::begin(&app.shared.engine_flag, &app.shared.store, 100, A).unwrap();
    // Old -> new -> old while the return waits in the channel.
    for to in [Engine::New, Engine::Old] {
        let t = now();
        let h = driver.begin(&key(A), to, t, 60_000).unwrap();
        for step in 1..=6 {
            advance(&mut driver, &h.id, step);
        }
        driver.flip(&h.id, || t).unwrap();
        driver.release(&h.id, t).unwrap();
    }
    let turn = QueuedTurn {
        flag_return: None,
        heartbeat_fence: Some(pass),
        request: super::tests::sample_turn_request(A),
        chat_kind: "supergroup".into(),
        update_id: None,
        conversation_input: None,
        // No such row: reading it first would fail with another error.
        workflow_return: Some("heartbeat-return-not-in-this-store".into()),
        tribu_admission: None,
        general_tribu: None,
        general_quota: None,
        general_goal: None,
        goal: None,
        stop_resume: None,
        interaction: None,
        admission_epoch: app.shared.store.stop_admission_epoch(A).unwrap(),
    };
    let cancel = Arc::new(StdMutex::new(None));
    let steer = Arc::new(StdMutex::new(None));
    let result = turns::process_turn(app.clone(), cancel, steer, turn, None, None).await;
    let error = result.unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<heartbeat::fence::Fenced>(),
            Some(heartbeat::fence::Fenced::EpochChanged { .. })
        ),
        "{error:#}"
    );
}

/// SabioAstra r3 #1842, bridge probe 1: a reverse handover that begins
/// inside a bridge write (after its check) cannot reach rest until the
/// write's reservation is released.
#[tokio::test]
async fn a_bridge_write_holds_rest_until_it_is_done() {
    let (app, _db, _dir, mut driver) = flagged_app();
    let (_report, _selected) = heartbeat_batch(&app, A);
    driver.assign(&key(A), Engine::New, now()).unwrap();
    let flag = &app.shared.engine_flag;
    let store = &app.shared.store;
    let pass = heartbeat::fence::begin(flag, store, 100, A).unwrap();
    assert!(pass.bridge());
    let mut handover = None;
    heartbeat::fence::commit(flag, store, pass, || {
        let h = driver.begin(&key(A), Engine::Old, now(), 60_000).unwrap();
        assert!(
            driver.at_rest(&h.id, now()).is_err(),
            "rest overtook a bridge write"
        );
        handover = Some(h.id);
        Ok(())
    })
    .unwrap();
    // Released: rest is reached, and a bridge write is now refused.
    let id = handover.unwrap();
    driver.at_rest(&id, now()).unwrap();
    assert!(
        heartbeat::fence::commit(flag, store, pass, || Ok(()))
            .is_err_and(|e| heartbeat::fence::is_fenced(&e))
    );
}

/// SabioAstra r3 #1842, bridge probe 2: a batch admitted before the
/// migration hold may still be journaled, and the hold reports stopped only
/// once that work drained; after it, nothing more is journaled.
#[tokio::test]
async fn the_hold_reports_stopped_only_once_bridge_work_drained() {
    let (app, _db, dir, mut driver) = flagged_app();
    let (_report, selected) = heartbeat_batch(&app, A);
    driver.assign(&key(A), Engine::New, now()).unwrap();
    let flag = &app.shared.engine_flag;
    let store = &app.shared.store;
    let pass = heartbeat::fence::begin(flag, store, 100, A).unwrap();
    let admitted = heartbeat::fence::admit(flag, store, pass).unwrap();
    heartbeat::fence::set_hold(store, 100, A, Some("cutover"), 1).unwrap();
    let held = heartbeat::fence::status(flag, store, 100, A).unwrap();
    assert_eq!(held["fence"]["producing"], false, "{held}");
    assert_eq!(held["fence"]["stopped"], false, "draining: {held}");
    assert_eq!(held["fence"]["in_flight"], 1, "{held}");
    // The work admitted before the hold drains with its actual outcome.
    new_core::journal_heartbeat(&app, selected.clone())
        .await
        .unwrap();
    drop(admitted);
    let stopped = heartbeat::fence::status(flag, store, 100, A).unwrap();
    assert_eq!(stopped["fence"]["stopped"], true, "{stopped}");
    assert_eq!(stopped["fence"]["in_flight"], 0, "{stopped}");
    let journaled = || {
        flag_db(&dir)
            .query_row("SELECT COUNT(*) FROM journal", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(journaled(), 1);
    // Stopped: a bridge pass neither begins nor writes, and a delivery is
    // refused before the journal.
    assert!(heartbeat::fence::begin(flag, store, 100, A).is_err());
    assert!(heartbeat::fence::admit(flag, store, pass).is_err());
    assert!(workflows::deliver(&app, selected).await.is_err());
    assert_eq!(journaled(), 1);
}

/// #1917: a topic the new engine owns and this engine never served.
const C: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 9,
};

/// Everything of the app that waits, or waited, for the conversation's entry.
fn given(driver: &FlagStore, k: SessionKey) -> Vec<daimon_engine_flag::JournalEntry> {
    let mut given = driver.journal(&key(k)).unwrap();
    given.extend(driver.commands(&key(k)).unwrap());
    given
}

/// The conversation moved to `to`: a whole handover, released.
fn handed(driver: &mut FlagStore, k: SessionKey, to: Engine) {
    let h = driver.begin(&key(k), to, now(), 60_000).unwrap();
    for step in 1..=6 {
        advance(driver, &h.id, step);
    }
    driver.flip(&h.id, now).unwrap();
    driver.release(&h.id, now()).unwrap();
}

/// An entry of this release starts serving the conversation.
fn entry_starts(driver: &mut FlagStore, k: SessionKey) {
    driver.register_entry(&key(k), "Bee", now()).unwrap();
}

async fn submitted(app: &App, id: &str, binding: &Value, text: &str) -> Result<Value> {
    let request = json!({"binding": binding, "id": id, "text": text});
    conversation_inputs::command_input(app, 100, &format!("submit {request}")).await
}

/// What the app's general conversation shows, newest last.
fn shown(app: &App) -> Vec<String> {
    app.shared
        .store
        .interaction_presentation_page_publications(100, A, 0, 0, None, None, None, None, false)
        .unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "integrator_answer")
        .map(|i| i["preview"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// #1922 review, 1: a renamed topic is selected by its name of now. Its
/// former name, a name nobody has and one two topics have select nothing: the
/// person is told, no conversation changes and no model reads the command.
#[tokio::test]
async fn a_command_goes_to_the_name_the_topic_has_now_or_nowhere() {
    let (mut app, _db, _dir, mut driver) = general_with_bee(Engine::New);
    entry_starts(&mut driver, A);
    entry_starts(&mut driver, B);
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id,
            "targets": [{"name": "Bee", "topic_id": B.thread_id}, {"name": "Cee", "topic_id": C.thread_id}]}))
        .unwrap(),
    );
    let store = &app.shared.store;
    store
        .ensure_session(C, 100, &app.shared.session_defaults)
        .unwrap();
    store.set_explicit_session_title(B, "Refactor").unwrap();
    let ask = |text: &'static str| {
        let app = &app;
        async move {
            let id = uuid::Uuid::now_v7().to_string();
            submitted(app, &id, &page_binding(app), text).await
        }
    };
    let status = ask("#Refactor /status").await.unwrap();
    assert_eq!(status["phase"], "journaled", "{status}");
    let of_bee = given(&driver, B);
    assert_eq!(of_bee.len(), 1, "{of_bee:?}");
    assert_eq!(of_bee[0].payload["command"], "/status");
    assert!(given(&driver, A).is_empty(), "the general's model reads it");
    for text in [
        "#Bee /goal clear",
        "#Bee /status",
        "#Bee /stop",
        "#Bee /resume",
        "#Nobody /status",
        "#Nobody /goal clear",
    ] {
        let name = text.split(' ').next().unwrap();
        let refused = ask(text).await.expect_err(text).to_string();
        assert!(
            refused.contains(name) && refused.contains("nothing was"),
            "{text}: {refused}"
        );
    }
    // Two topics with the same name of now.
    store.set_explicit_session_title(C, "Refactor").unwrap();
    for text in ["#Refactor /goal clear", "#Refactor /stop"] {
        let refused = ask(text).await.expect_err(text).to_string();
        assert!(refused.contains("nothing was"), "{text}: {refused}");
    }
    assert_eq!(given(&driver, B).len(), 1);
    assert!(given(&driver, A).is_empty() && given(&driver, C).is_empty());
}

/// #1922 review, 1: a topic that belongs to someone else is not selected.
#[tokio::test]
async fn a_command_never_reaches_another_persons_topic() {
    let (app, db, _dir, mut driver) = general_with_bee(Engine::New);
    entry_starts(&mut driver, B);
    let other = rusqlite::Connection::open(db.path()).unwrap();
    other
        .execute_batch(
            "INSERT INTO users(tg_user_id, role, allowed, created_at, updated_at) VALUES(101, 'user', 1, '', '');
             UPDATE sessions SET creator_user_id = 101 WHERE chat_id = 100 AND thread_id = 8;",
        )
        .unwrap();
    for text in ["#Bee /goal clear", "#Bee /stop"] {
        let id = uuid::Uuid::now_v7().to_string();
        let refused = submitted(&app, &id, &page_binding(&app), text).await;
        assert!(refused.is_err(), "{text}: {refused:?}");
    }
    assert!(given(&driver, B).is_empty() && given(&driver, A).is_empty());
}

/// #1922 review, 2: nothing the app sends from a page that shows another
/// entry generation is journaled, so nothing takes effect before the page
/// refuses its receipt.
#[tokio::test]
async fn a_page_of_another_generation_changes_nothing() {
    let (app, _db, _dir, mut driver) = general_with_bee(Engine::New);
    entry_starts(&mut driver, A);
    entry_starts(&mut driver, B);
    let stale = page_binding(&app);
    app.shared
        .store
        .set_session_codex_thread(A, "native-entry-2")
        .unwrap();
    assert_ne!(stale, page_binding(&app));
    for text in [
        "#Bee /goal clear",
        "#Bee /status",
        "#Bee /stop",
        "#Bee /resume",
        "/stop",
        "/resume",
        "/status",
        "/goal clear",
        "hello",
    ] {
        let id = uuid::Uuid::now_v7().to_string();
        let refused = submitted(&app, &id, &stale, text).await;
        let refused = refused.expect_err(text).to_string();
        assert!(refused.contains("nothing was changed"), "{text}: {refused}");
    }
    assert!(given(&driver, A).is_empty(), "{:?}", given(&driver, A));
    assert!(given(&driver, B).is_empty(), "{:?}", given(&driver, B));
}

/// #1922 review, 2: a submission sent again under its id stays where it went
/// first, once, whatever its name selects by then and whatever the page's
/// generation is; its receipt is the page's that sent it. The same id with
/// another text is refused.
#[tokio::test]
async fn a_submission_sent_again_keeps_its_first_conversation() {
    for text in ["#Bee /goal clear", "#Bee /stop", "#Bee /resume"] {
        let (mut app, _db, dir, mut driver) = general_with_bee(Engine::New);
        entry_starts(&mut driver, B);
        driver.assign(&key(C), Engine::New, now()).unwrap();
        entry_starts(&mut driver, C);
        Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
            serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": A.thread_id,
                "targets": [{"name": "Bee", "topic_id": B.thread_id}, {"name": "Cee", "topic_id": C.thread_id}]}))
            .unwrap(),
        );
        let store = &app.shared.store;
        store
            .ensure_session(C, 100, &app.shared.session_defaults)
            .unwrap();
        let (id, page) = (uuid::Uuid::now_v7().to_string(), page_binding(&app));
        let first = submitted(&app, &id, &page, text).await.unwrap();
        assert_eq!(first["phase"], "journaled", "{text}: {first}");
        // The topics swap names, the page's generation passes and the
        // Gateway starts again.
        store.set_explicit_session_title(B, "Old").unwrap();
        store.set_explicit_session_title(C, "Bee").unwrap();
        store.set_session_codex_thread(A, "native-entry-2").unwrap();
        Arc::get_mut(&mut app.shared).unwrap().engine_flag = Arc::new(
            EngineFlag::open(Some(&EngineFlagConfig {
                store: dir.path().join("flag.sqlite"),
                topics: vec!["*".into()],
                cross_engine: false,
                doors: Default::default(),
                old_engine_off: false,
                global_stop: None,
                goes_on: Default::default(),
                new_topic_door: None,
            }))
            .unwrap(),
        );
        let again = submitted(&app, &id, &page, text).await.unwrap();
        assert_eq!(again["phase"], "journaled", "{text}: {again}");
        assert_eq!(again["binding"], page, "{text}: {again}");
        assert_eq!(given(&driver, B).len(), 1, "{text}");
        assert!(given(&driver, C).is_empty(), "{text} went elsewhere");
        let other = submitted(&app, &id, &page, "#Bee /goal pause").await;
        assert!(other.is_err(), "{text}: {other:?}");
        assert_eq!(given(&driver, B).len(), 1, "{text}");
        assert!(given(&driver, C).is_empty(), "{text}");
    }
}

/// #1922 review, 3: a command for an entry that did not say it takes them is
/// answered in the app, and nothing waits for that entry.
#[tokio::test]
async fn a_command_never_waits_for_an_entry_that_does_not_take_it() {
    let (app, _db, _dir, mut driver) = general_with_bee(Engine::New);
    for k in [A, B] {
        driver.register_conversation(&key(k), "Bee", now()).unwrap();
    }
    for text in ["#Bee /status", "#Bee /goal clear", "/status"] {
        let id = uuid::Uuid::now_v7().to_string();
        let refused = submitted(&app, &id, &page_binding(&app), text).await;
        let refused = refused.expect_err(text).to_string();
        assert!(refused.contains("not available"), "{text}: {refused}");
    }
    assert!(given(&driver, A).is_empty() && given(&driver, B).is_empty());
    // The general's /goal goes on as its text, which every entry reads.
    let id = uuid::Uuid::now_v7().to_string();
    let goal = submitted(&app, &id, &page_binding(&app), "/goal clear").await;
    assert_eq!(goal.unwrap()["phase"], "journaled");
    assert_eq!(driver.journal(&key(A)).unwrap().len(), 1);
}

/// #1922 review, 3: a command already waiting when an earlier entry takes the
/// conversation over, or when it goes back to the old engine, is answered in
/// the app, once; no engine applies it, then or later.
#[tokio::test]
async fn a_waiting_command_nobody_takes_is_answered_in_the_app() {
    // "returned": the Gateway looks only after the conversation went to the
    // old engine and came back.
    for back in ["entry", "engine", "returned"] {
        let (app, _db, _dir, mut driver) = general_with_bee(Engine::New);
        entry_starts(&mut driver, B);
        let id = uuid::Uuid::now_v7().to_string();
        let page = page_binding(&app);
        let sent = submitted(&app, &id, &page, "#Bee /goal clear").await;
        assert_eq!(sent.unwrap()["phase"], "journaled");
        // Its entry is only slow: it still waits for it.
        Box::pin(super::telegram_ingress::engine_flag_pass(&app)).await;
        assert!(shown(&app).is_empty(), "{back}: {:?}", shown(&app));
        if back == "entry" {
            let at = now() + 1;
            driver.register_conversation(&key(B), "Bee", at).unwrap();
            // The earlier entry reads its journal: nothing of it is there.
            assert!(driver.journal(&key(B)).unwrap().is_empty());
        } else {
            handed(&mut driver, B, Engine::Old);
        }
        if back == "returned" {
            handed(&mut driver, B, Engine::New);
            entry_starts(&mut driver, B);
        }
        for _ in 0..2 {
            Box::pin(super::telegram_ingress::engine_flag_pass(&app)).await;
        }
        let told = shown(&app);
        assert_eq!(told.len(), 1, "{back}: {told:?}");
        assert!(
            told[0].contains("/goal was not applied") && told[0].contains("Nothing was changed"),
            "{back}: {told:?}"
        );
        // This release's entry comes back: it does not find it.
        if back == "engine" {
            handed(&mut driver, B, Engine::New);
        }
        entry_starts(&mut driver, B);
        let late = driver
            .claim_conversation(Engine::New, &key(B), now(), 50)
            .unwrap();
        assert!(late.is_empty(), "{back}: {late:?}");
        // Compacted, and the same id sent again from the page of now: it is
        // that command, already answered, and never clears a later goal
        // (review of 3c7895f4, 2).
        assert_eq!(driver.compact(now() + 10_000, 1).unwrap(), 1, "{back}");
        let again = submitted(&app, &id, &page_binding(&app), "#Bee /goal clear").await;
        assert_eq!(again.unwrap()["phase"], "journaled", "{back}");
        Box::pin(super::telegram_ingress::engine_flag_pass(&app)).await;
        let late = driver
            .claim_conversation(Engine::New, &key(B), now(), 50)
            .unwrap();
        assert!(late.is_empty(), "{back}: {late:?}");
        assert_eq!(given(&driver, B).len(), 1, "{back}");
        assert_eq!(shown(&app).len(), 1, "{back}");
    }
}

/// #1922 review, 3, the same cause in the controls that travel in the
/// journal: a Resume of the app the old engine takes back is not confirmed in
/// silence.
#[tokio::test]
async fn an_app_resume_the_old_engine_takes_back_is_answered() {
    let (app, _db, _dir, mut driver) = general_with_bee(Engine::New);
    let id = uuid::Uuid::now_v7().to_string();
    let sent = submitted(&app, &id, &page_binding(&app), "#Bee /resume").await;
    assert_eq!(sent.unwrap()["phase"], "journaled");
    handed(&mut driver, B, Engine::Old);
    Box::pin(super::telegram_ingress::engine_flag_pass(&app)).await;
    let told = shown(&app);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("resume was not applied"), "{told:?}");
}

fn from_sender(k: SessionKey, update: i64, sender: i64, bot: bool) -> crate::telegram::Update {
    let mut value = tg_update(k, update, "hello");
    value["message"]["from"]["id"] = json!(sender);
    value["message"]["from"]["is_bot"] = json!(bot);
    serde_json::from_value(value).unwrap()
}

/// Sessions of `k`, as (creator, native thread, fresh start forced).
fn sessions_of(db: &NamedTempFile, k: SessionKey) -> Vec<(i64, Option<String>, bool)> {
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    let mut q = conn
        .prepare(
            "SELECT creator_user_id,codex_thread_id,force_fresh_thread FROM sessions
             WHERE chat_id=?1 AND thread_id=?2",
        )
        .unwrap();
    q.query_map([k.chat_id, k.thread_id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

#[tokio::test]
async fn a_handed_over_message_creates_its_topics_session_once_bound_to_its_sender() {
    let (mut app, db, dir, mut driver) = flagged_app();
    let (api, calls) = telegram_stub().await;
    Arc::get_mut(&mut app.shared).unwrap().telegram = TelegramClient::new("test-token".into(), api);
    app.shared
        .store
        .upsert_user(101, UserRole::User, true)
        .unwrap();
    driver.assign(&key(C), Engine::New, now()).unwrap();
    assert!(sessions_of(&db, C).is_empty());
    // The first allowed sender is bound; a later one changes nothing.
    for (update, sender) in [(1, 101), (2, 101), (3, 100)] {
        let update = from_sender(C, update, sender, false);
        Box::pin(telegram_ingress::run_journaled_update(&app, update)).await;
        assert_eq!(sessions_of(&db, C), [(101, None, true)]);
    }
    // The new engine alone serves it: every message waits in its journal, and
    // here there is no worker, no turn and no Telegram call.
    let journaled: Vec<String> = flag_db(&dir)
        .prepare("SELECT dedup FROM journal WHERE taken_by IS NULL ORDER BY seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(journaled, ["tg:1", "tg:2", "tg:3"]);
    assert!(app.shared.engine_flag.foreign(C).unwrap());
    assert!(app.workers.lock().await.is_empty());
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_handed_over_message_of_someone_not_allowed_creates_no_session() {
    let (app, db, _dir, mut driver) = flagged_app();
    app.shared
        .store
        .upsert_user(102, UserRole::User, false)
        .unwrap();
    driver.assign(&key(C), Engine::New, now()).unwrap();
    // Unknown, known but not allowed, and a bot with an allowed id.
    for (update, sender, bot) in [(1, 999, false), (2, 102, false), (3, 100, true)] {
        let update = from_sender(C, update, sender, bot);
        Box::pin(telegram_ingress::run_journaled_update(&app, update)).await;
        assert!(sessions_of(&db, C).is_empty());
    }
}

/// What Telegram gave of a person's `/stop` or typed Stop, written by them or
/// only forwarded, as the poller reads it.
fn polled(update: i64, text: &str, forwarded: bool) -> crate::telegram::Update {
    let mut raw = tg_update(A, update, text);
    if forwarded {
        raw["message"]["forward_origin"] =
            json!({"type": "hidden_user", "date": 1, "sender_user_name": "Somebody"});
    }
    crate::telegram::Update::from_poll(raw).unwrap()
}

/// A forwarded "/stop" is quoted text: it neither aborts a move that began
/// nor goes ahead of what waits, as the person's own does.
#[tokio::test]
async fn a_forwarded_stop_never_aborts_a_move_nor_passes_what_waits() {
    for text in ["/stop", "/interrupt", "Detente"] {
        assert!(text.starts_with('/') || daimon_engine_flag::is_stop_order(text));
        let (app, _db, _dir, mut driver) = flagged_app();
        let h = driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
        for update in [
            polled(1, "earlier", false),
            polled(2, text, true),
            polled(3, "/goal clear", true),
        ] {
            assert!(!telegram_ingress::stops(&app, &update));
            Box::pin(telegram_ingress::run_journaled_update(&app, update)).await;
        }
        let begun = driver.handover(&key(A)).unwrap().map(|h| h.id);
        assert_eq!(begun, Some(h.id), "{text} forwarded keeps the move");
        let taken = given(&driver, A);
        let shape: Vec<_> = taken
            .iter()
            .map(|e| (e.dedup.as_str(), e.kind, e.payload.get("x_control")))
            .collect();
        let human = IngressKind::Human;
        assert_eq!(
            shape,
            [
                ("tg:1", human, None),
                ("tg:2", human, None),
                ("tg:3", human, None)
            ]
        );
        assert!(taken[1].payload["forwarded_origin"].is_object());

        // The same text written by the person is their Stop.
        let (app, _db, _dir, mut driver) = flagged_app();
        driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
        let own = polled(4, text, false);
        assert_eq!(telegram_ingress::stops(&app, &own), text.starts_with('/'));
        Box::pin(telegram_ingress::run_journaled_update(&app, own)).await;
        assert!(driver.handover(&key(A)).unwrap().is_none(), "{text}");
    }
}

/// #1778: with the switch on, a topic the paired human opens belongs to the
/// new engine before they write in it, and what they write waits in the
/// journal. With it off, or for a topic this configuration names, nothing
/// changes.
#[tokio::test]
async fn a_topic_the_human_opens_is_born_on_the_new_engine_only_with_the_switch() {
    let update = |id: i64, topic: i64, more: Value| -> crate::telegram::Update {
        let mut message = json!({"message_id":id,"message_thread_id":topic,
            "chat":{"id":100,"type":"private"},"from":{"id":100,"is_bot":false,"first_name":"Human"}});
        message
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        serde_json::from_value(json!({"update_id":id,"message":message})).unwrap()
    };
    let created = json!({"forum_topic_created":{"name":"Garden","icon_color":123}});
    // On with nobody to open it (no timer), it stays here too: it is served.
    // And with no valid report of its class, or one of another release than the
    // opener's, it would be born with less.
    let here = daimon_engine_flag::acceptance::commit();
    for (on, opener, class, entry, born) in [
        (true, true, Some(here), false, true),
        (true, true, Some("another"), false, false),
        (true, true, Some(here), true, false),
        (true, true, None, false, false),
        (true, false, Some(here), false, false),
        (false, true, Some(here), false, false),
        (false, false, None, false, false),
    ] {
        let (mut app, _db, dir, mut driver) = flagged_app();
        if opener {
            driver.opener_worked(now()).unwrap();
        }
        let until = if class.is_some() {
            now() + 60_000
        } else {
            now() - 1
        };
        let accepted = json!({"commit": class.unwrap_or(here), "report_sha256": "r", "words": {},
            "until": until, "class": "class:goal"});
        rusqlite::Connection::open(dir.path().join("flag.sqlite"))
            .unwrap()
            .execute(
                "INSERT INTO meta VALUES('common_topic', '{\"class\":\"class:goal\"}'), ('class:goal', ?1)",
                [accepted.to_string()],
            )
            .unwrap();
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        let entry_topic = if entry { 88 } else { 7 };
        shared.config.interaction = super::tests::cold_interaction_config(
            dir.path().join("unused.sqlite"),
            dir.path().into(),
            100,
        )
        .interaction;
        shared.config.interaction.as_mut().unwrap().topic_id = entry_topic;
        shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
            store: dir.path().join("flag.sqlite"),
            topics: vec!["*".into()],
            cross_engine: false,
            doors: Default::default(),
            new_topic_door: on.then(|| "/run/t{thread}/door.sock".into()),
            old_engine_off: false,
            global_stop: None,
            goes_on: Default::default(),
        }))
        .unwrap()
        .into();
        app.process_update(update(2000, 88, created.clone()))
            .await
            .unwrap();
        let k = SessionKey::new(100, Some(88));
        let owner = driver.owner(&key(k)).unwrap();
        assert_eq!(
            owner.engine == Some(Engine::New),
            born,
            "{on} {opener} {class:?} {entry}"
        );
        assert!(app.shared.store.get_session(k).unwrap().is_some());
        let named = driver.conversation_named("garden").unwrap();
        assert_eq!(named.is_some(), born);
        if born {
            let route = app
                .shared
                .engine_flag
                .admit(
                    k,
                    EntryPoint::Telegram,
                    IngressKind::Human,
                    "tg:2001",
                    || json!({}),
                )
                .unwrap();
            assert_eq!(route, crate::engine_flag::Route::Journaled);
            assert_eq!(driver.waiting().unwrap().len(), 1);
        }
    }
}

/// With this engine switched off, a topic the paired human opens while the new
/// one takes none is held with what they write, told once, and goes to it whole
/// once it takes new ones, also after a restart here. One with a Stop, and any
/// while this engine serves, stay.
#[tokio::test]
async fn a_topic_the_new_engine_does_not_take_waits_for_it_with_this_one_off() {
    let update = |id: i64, more: Value| -> crate::telegram::Update {
        let mut message = json!({"message_id":id,"message_thread_id":88,
            "chat":{"id":100,"type":"private"},"from":{"id":100,"is_bot":false,"first_name":"Human"}});
        message
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        serde_json::from_value(json!({"update_id":id,"message":message})).unwrap()
    };
    let here = daimon_engine_flag::acceptance::commit();
    let k = SessionKey::new(100, Some(88));
    for (off, stop, born) in [
        (true, false, true),
        (true, true, false),
        (false, false, false),
    ] {
        let (mut app, db, dir, mut driver) = flagged_app();
        driver.opener_worked(now()).unwrap();
        let open = || {
            let flag = EngineFlag::open(Some(&EngineFlagConfig {
                store: dir.path().join("flag.sqlite"),
                topics: vec![],
                cross_engine: false,
                doors: Default::default(),
                new_topic_door: Some("/run/t{thread}/door.sock".into()),
                old_engine_off: off,
                global_stop: None,
                goes_on: Default::default(),
            }))
            .unwrap();
            flag.name_store(db.path()).unwrap();
            flag
        };
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        shared.config.interaction = super::tests::cold_interaction_config(
            dir.path().join("unused.sqlite"),
            dir.path().into(),
            100,
        )
        .interaction;
        shared.engine_flag = open().into();
        app.process_update(update(
            2000,
            json!({"forum_topic_created":{"name":"Garden","icon_color":123}}),
        ))
        .await
        .unwrap();
        let unrecorded = (!off).then_some(Engine::Old);
        assert_eq!(driver.owner(&key(k)).unwrap().engine, unrecorded);
        let says = |id: i64, text: &str| {
            let stop = matches!(text, "/stop");
            let payload = || {
                let mut v = serde_json::to_value(update(id, json!({"text": text}))).unwrap();
                if stop {
                    v["x_control"] = json!({"command": "/stop", "args": ""});
                }
                v
            };
            let kind = if stop {
                IngressKind::Control
            } else {
                IngressKind::Human
            };
            let flag = &app.shared.engine_flag;
            flag.admit(k, EntryPoint::Telegram, kind, &format!("tg:{id}"), payload)
                .unwrap()
        };
        let route = says(2001, "Hello");
        if !off {
            assert!(matches!(route, crate::engine_flag::Route::Here(_)));
        } else {
            assert_eq!(route, crate::engine_flag::Route::Journaled);
            let told = || new_core::asleep_text(&app, k, 100, false);
            assert!(told().unwrap().contains("could not open this new Topic"));
            says(2002, "And this?");
            assert_eq!(told(), None);
        }
        if stop {
            says(2003, "/stop");
        }
        let look = |app: App| async move {
            unopened::run(&app, 100, None, &mut None).await.unwrap();
        };
        look(app.clone()).await;
        assert_eq!(driver.owner(&key(k)).unwrap().engine, unrecorded);

        // This Gateway starts again, and the report of the class is valid.
        let accepted = json!({"commit": here, "report_sha256": "r", "words": {},
            "until": now() + 60_000, "class": "class:goal"});
        rusqlite::Connection::open(dir.path().join("flag.sqlite"))
            .unwrap()
            .execute(
                "INSERT INTO meta VALUES('common_topic', '{\"class\":\"class:goal\"}'), ('class:goal', ?1)",
                [accepted.to_string()],
            )
            .unwrap();
        Arc::get_mut(&mut app.shared).unwrap().engine_flag = open().into();
        look(app.clone()).await;
        assert_eq!(
            driver.owner(&key(k)).unwrap().engine,
            if born { Some(Engine::New) } else { unrecorded },
            "{off} {stop}"
        );
        assert_eq!(driver.conversation_named("garden").unwrap().is_some(), born);
        let waiting = driver.waiting().unwrap();
        assert_eq!(waiting.first().map(|w| w.items), born.then_some(2));
        if born {
            assert_eq!(driver.old_history(&key(k)), Ok(0));
        }
    }
}

/// #1778: a topic a conversation of the new engine created is found here by
/// its name before anyone writes in it.
#[tokio::test]
async fn a_topic_the_new_engine_created_is_known_by_its_name() {
    let (mut app, db, dir, mut driver) = flagged_app();
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.config.interaction = super::tests::cold_interaction_config(
        dir.path().join("unused.sqlite"),
        dir.path().into(),
        100,
    )
    .interaction;
    let k = SessionKey::new(100, Some(88));
    driver.assign(&key(k), Engine::New, now()).unwrap();
    driver
        .register_conversation(&key(k), "Garden", now())
        .unwrap();
    for door in [None, Some("/run/t{thread}/door.sock".to_string())] {
        let on = door.is_some();
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
            store: dir.path().join("flag.sqlite"),
            topics: vec!["*".into()],
            cross_engine: false,
            doors: Default::default(),
            new_topic_door: door,
            old_engine_off: false,
            global_stop: None,
            goes_on: Default::default(),
        }))
        .unwrap()
        .into();
        telegram_ingress::know_born_topics(&app).unwrap();
        let flag = &app.shared.engine_flag;
        // With the switch off nothing here changes: it is not known.
        assert_eq!(flag.refuses_cross_engine(k).unwrap(), !on);
        assert_eq!(flag.door(k).unwrap().is_some(), on);
        // As it starts, this Gateway says for the gate what it runs with.
        flag.name_store(db.path()).unwrap();
        assert_eq!(driver.new_topics(now()).unwrap()["gateway"], json!(on));
        let session = app.shared.store.get_session(k).unwrap();
        assert_eq!(session.is_some(), on);
        let Some(session) = session else { continue };
        assert_eq!(session.session_title.as_deref(), Some("Garden"));
        let profile = routing::profile(&app.shared).unwrap();
        assert_eq!(
            app.shared
                .store
                .interaction_select(&profile, "Garden")
                .unwrap(),
            [k]
        );
    }
}

/// #1778: the gate of a birth reads here what this engine served of a topic:
/// its messages as this engine keeps them, with every key of a topic's life
/// null in an ordinary one. Its opening, and a message handed to its owner, are
/// none.
#[test]
fn what_this_engine_served_of_a_topic_is_its_history() {
    let (app, db, _dir, driver) = flagged_app();
    driver.name_old_store(db.path()).unwrap();
    let k = SessionKey::new(100, Some(88));
    let keep = |id: i64, more: Value| {
        let mut message = json!({"message_id":id,"message_thread_id":88,
            "chat":{"id":100,"type":"private"},"from":{"id":100,"is_bot":false,"first_name":"Human"}});
        message
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let update = serde_json::from_value(json!({"update_id":id,"message":message})).unwrap();
        assert!(app.shared.store.admit_update(&update).unwrap());
    };
    let history = || driver.old_history(&key(k)).unwrap();
    keep(
        1,
        json!({"forum_topic_created":{"name":"Garden","icon_color":1}}),
    );
    app.shared.store.begin_update(1).unwrap();
    keep(2, json!({"text":"for its owner"}));
    app.shared.store.mark_update_journaled(2).unwrap();
    assert_eq!(history(), 0);
    keep(3, json!({"text":"served here"}));
    app.shared.store.begin_update(3).unwrap();
    let kept: String = rusqlite::Connection::open(db.path())
        .unwrap()
        .query_row(
            "SELECT payload_json FROM incoming_updates WHERE update_id = 3",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(kept.contains("\"forum_topic_edited\":null"), "{kept}");
    assert_eq!(history(), 1);
}

#[path = "app_only_tests.rs"]
mod app_only;
#[path = "typed_in_app_tests.rs"]
mod typed_in_app;
