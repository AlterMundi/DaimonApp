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
fn flagged_app() -> (App, NamedTempFile, TempDir, FlagStore) {
    let (mut app, db) = super::tests::sample_app();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flag.sqlite");
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
        store: path.clone(),
        topics: vec!["*".into()],
    }))
    .unwrap();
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
