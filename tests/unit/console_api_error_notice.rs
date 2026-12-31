//! #2052 comments:
//! - E: a `console_api_error` outcome tells the person once, in plain words in
//!   their language, through a notice that is part of the settlement (works in
//!   DaimonApp with Telegram disabled) and survives a crash.
//! - B (logging): a failed `deliver` logs its reason.
use super::*;
use crate::config::HumanRequestLanguage;
use crate::interaction::{InteractionConfig, ReturnRoute, SourceInput};
use crate::models::{SessionKey, TurnRequest};
use rusqlite::params;
use std::sync::{Arc, Mutex};

struct BufferWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for BufferWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufferWriter {
    type Writer = BufferWriter;
    fn make_writer(&'a self) -> Self::Writer {
        BufferWriter(self.0.clone())
    }
}

fn setup_routed_app(
    language: HumanRequestLanguage,
) -> Result<(
    super::super::App,
    tempfile::NamedTempFile,
    rusqlite::Connection,
    SessionKey,
    i64,
)> {
    let (mut app, db) = super::super::tests::sample_app();
    let being = format!("dm:being:v1:{}", "A".repeat(43));
    let cfg: InteractionConfig = serde_json::from_value(json!({
        "human_id": 100, "chat_id": 100, "topic_id": 1,
        "targets": [{"topic_id": 7, "name": "Design", "harness": "claude"}],
        "claude_foreground": {
            "interaction_direct": true,
            "worker_command": ["/fixture/claude"],
            "transport": {
                "command": ["/fixture/matrix"],
                "timeout_seconds": 5,
                "source": {"kind": "body", "being_ref": being, "embodiment_id": "embodiment:fixture"}
            }
        }
    }))?;
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.config.telegram.enabled = false;
    shared.config.telegram.human_request_language = language;
    shared.config.interaction = Some(cfg);
    let store = &app.shared.store;
    let defaults = &app.shared.session_defaults;
    store.ensure_session(SessionKey::new(100, Some(1)), 100, defaults)?;
    let key = SessionKey::new(100, Some(7));
    let session = store.ensure_session(key, 100, defaults)?.id;
    let sql = rusqlite::Connection::open(db.path())?;
    sql.busy_timeout(std::time::Duration::from_secs(5))?;
    sql.execute(
        "INSERT OR REPLACE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
        [json!({"id": 123}).to_string()],
    )?;
    Ok((app, db, sql, key, session))
}

#[tokio::test]
async fn console_api_error_tells_the_person_once_in_their_language() -> Result<()> {
    for (language, api_error, expected_words) in [
        (
            HumanRequestLanguage::En,
            "authentication_failed",
            vec!["sign-in", "send it again"],
        ),
        (
            HumanRequestLanguage::Es,
            "authentication_failed",
            vec!["acceso", "Mandalo de nuevo"],
        ),
        (
            HumanRequestLanguage::En,
            "overloaded",
            vec!["API error", "send it again"],
        ),
        (
            HumanRequestLanguage::Es,
            "overloaded",
            vec!["error de API", "Mandalo de nuevo"],
        ),
    ] {
        let (app, _db, sql, key, session) = setup_routed_app(language)?;
        let cfg = app.shared.config.interaction.clone().unwrap();
        let (_, worker) = cfg.portable_route(key).unwrap();
        let instance: String = sql.query_row(
            "SELECT instance_id FROM app_instance_lock WHERE key='main'",
            [],
            |row| row.get(0),
        )?;
        let raw = json!({"update_id": 1, "direct_human_text": true, "message": {
            "date": 0, "message_id": 1, "message_thread_id": 7,
            "from": {"id": 100, "is_bot": false, "first_name": "Human"},
            "chat": {"id": 100, "type": "supergroup"}, "text": "Hola"}});
        sql.execute(
            "INSERT INTO bot_state(key,value) VALUES('stop_input_epoch:1','initial')",
            [],
        )?;
        sql.execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
             VALUES(1,?1,'processing',?2,'2026-12-27T07:00:00Z')",
            params![raw.to_string(), instance],
        )?;
        let source = SourceInput {
            channel: "telegram:123".into(),
            event_id: "1".into(),
            update_id: Some(1),
            human_id: 100,
            target_sessions: vec![session],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(1),
            },
            text: "Hola".into(),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let (input, _) = app.shared.store.interaction_admit_portable_topic(
            &source,
            key,
            (ForegroundEngine::Claude, &worker.transport.source, false),
            None,
        )?;
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: input.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        let (local, _) = app
            .shared
            .store
            .begin_routed_portable(&input, &request)?
            .unwrap();
        let native = "2490f942-7224-4221-8985-1219a0ae42f8";
        sql.execute(
            "UPDATE turns SET native_thread_id=?2,execution_native_scope='scope' WHERE id=?1",
            params![local, native],
        )?;
        sql.execute(
            "UPDATE interaction_instructions SET phase='submitting',
               doc=json_set(doc,'$.phase','submitting','$.native_thread',?2,
                 '$.native_input_accepted',json('true')) WHERE id=?1",
            params![&input.id, native],
        )?;
        let input = app
            .shared
            .store
            .interaction_instruction(&input.id, 100)?
            .unwrap();
        let outcome = json!({
            "phase": "uncertain",
            "sessionId": native,
            "reason": "console_api_error",
            "apiError": api_error,
            "steerSubmitted": []
        });
        app.shared.store.settle_routed_portable(
            &input,
            local,
            &outcome,
            None,
            None,
            &crate::store::RoutedSettlement {
                spanish: matches!(language, HumanRequestLanguage::Es),
                ..Default::default()
            },
        )?;

        notice_routed_outcome(&app, &input, local, true, true)?;
        // A second call must not send a second notice.
        notice_routed_outcome(&app, &input, local, true, true)?;

        let told = resident_cut_turn_tests::notices(&sql)?;
        assert_eq!(told.len(), 1, "{language:?}/{api_error}: {told:?}");
        for word in expected_words {
            assert!(
                told[0].contains(word),
                "{language:?}/{api_error}: expected {word:?} in {:?}",
                told[0]
            );
        }
        assert!(!told[0].contains("console_api_error"), "{}", told[0]);
        assert!(!told[0].contains("authentication_failed"), "{}", told[0]);
        resident_cut_turn_tests::survives_every_crash_point(&sql, key)?;
    }

    assert!(crate::store::cause_words("console_api_error", true).is_some());
    assert!(crate::store::cause_words("console_api_error", false).is_some());
    Ok(())
}

/// The general conversation's own turn ends the same way.
#[test]
fn a_general_api_error_notice_is_settled_with_its_turn() -> Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    let defaults = super::super::tests::sample_defaults();
    let store = crate::store::Store::open(file.path(), &[100], &defaults)?;
    let sql = rusqlite::Connection::open(file.path())?;
    let key = SessionKey::new(100, Some(1));
    store.ensure_session(key, 100, &defaults)?;
    store.set_session_codex_thread(key, "entry-native")?;
    let binding = store.execution_binding(key, 100)?.unwrap().revision;
    let destination = crate::interaction::MatrixDestination::Body {
        being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
        embodiment_id: format!("embodiment:{}", uuid::Uuid::new_v4()),
    };
    let id = uuid::Uuid::new_v4().to_string();
    store.general_telegram_origin(&id, 700)?;
    let (input, _) = store.capture_portable_turn(
        100,
        key,
        &binding,
        &id,
        "Hola",
        &destination,
        None,
        Vec::new(),
        None,
        None,
    )?;
    assert!(store.queue_portable_turn(&input)?);
    assert!(store.conversation_input_claim_queue_start(100, &id)?);
    let request = TurnRequest {
        session_key: key,
        from_user_id: 100,
        prompt: "Hola".into(),
        runtime_instructions: None,
        attachments: vec![],
        review_mode: None,
        override_search_mode: None,
    };
    let local = store.begin_portable_turn(&input, &request)?;
    let native = uuid::Uuid::new_v4().to_string();
    let prepared = json!({"native_session_id":native,"native_session_scope":"a".repeat(64)});
    assert!(store.expose_portable_turn(&input, local, &json!({}), &prepared, None)?);
    let outcome = json!({"phase":"uncertain","sessionId":native,"reason":"console_api_error",
        "apiError":"authentication_failed"});
    sql.execute_batch(
        "CREATE TRIGGER crash BEFORE INSERT ON integrator_stream
         WHEN json_extract(NEW.doc,'$.kind')='uncertain_original_notice'
         BEGIN SELECT RAISE(ABORT,'crash'); END;",
    )?;
    assert!(
        store
            .finish_portable_turn(&input, local, &outcome, true)
            .is_err()
    );
    assert_eq!(store.turn_status(local)?.as_deref(), Some("running"));
    sql.execute_batch("DROP TRIGGER crash;")?;
    store.finish_portable_turn(&input, local, &outcome, true)?;
    assert_eq!(store.turn_status(local)?.as_deref(), Some("failed"));
    let told = resident_cut_turn_tests::notices(&sql)?;
    assert!(
        told[0].contains("Mandalo de nuevo") && told[0].ends_with("Hola"),
        "{told:?}"
    );
    resident_cut_turn_tests::survives_every_crash_point(&sql, key)
}

#[tokio::test]
async fn failed_deliver_logs_its_reason() -> Result<()> {
    let (mut app, _db) = super::super::tests::sample_app();
    let being = format!("dm:being:v1:{}", "A".repeat(43));
    let cfg: InteractionConfig = serde_json::from_value(json!({
        "human_id": 100, "chat_id": 100, "topic_id": 1,
        "general_harness": "claude",
        "claude_foreground": {
            "interaction_direct": true,
            "worker_command": ["/fixture/claude"],
            "transport": {
                "command": ["/fixture/matrix"],
                "timeout_seconds": 5,
                "source": {"kind": "body", "being_ref": being, "embodiment_id": "embodiment:fixture"}
            }
        }
    }))?;
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(cfg);
    // Deliberately omit creating the entry session so deliver_claude fails with
    // "General conversation session missing" (or invalid delivery).
    let selected = crate::store::ReturnDispatch {
        name: "heartbeat_attention",
        id: "heartbeat:100:1:logged-failure".into(),
        attempts: 4,
        human: 100,
        entry: SessionKey::new(100, Some(1)),
        native: "entry-native".into(),
        epoch: "epoch".into(),
        output: "{}".into(),
        attention_generation: None,
    };

    let logs = Arc::new(Mutex::new(Vec::<u8>::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(BufferWriter(logs.clone()))
        .finish();
    let dispatch = tracing::Dispatch::new(subscriber);
    use tracing::instrument::WithSubscriber;
    let err = super::super::workflows::deliver(&app, selected)
        .with_subscriber(dispatch)
        .await
        .expect_err("deliver must fail when the entry session is missing");
    let captured = String::from_utf8(logs.lock().unwrap().clone())?;
    assert!(
        captured.contains("heartbeat:100:1:logged-failure"),
        "expected return_id in log, got: {captured:?}"
    );
    assert!(
        captured.contains(&err.to_string()),
        "expected error reason {:?} in log, got: {captured:?}",
        err.to_string()
    );
    Ok(())
}
