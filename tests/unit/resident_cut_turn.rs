//! #2052: a resident turn whose worker no longer exists (a host reboot took
//! its unit and broker, the journal has no terminal row) is settled at start:
//! the turn fails, the original stays uncertain and is never sent again, the
//! writer boundary is recorded, the session is free and the person is told
//! once. A live worker, or a probe that errors, settles nothing.
use super::*;
use crate::interaction::{InteractionConfig, ReturnRoute, SourceInput, TransportPhase};
use crate::models::{SessionKey, TurnRequest};
use rusqlite::params;
use std::os::unix::fs::PermissionsExt;

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    /// systemd reports the attempt's unit inactive (a reboot removed it).
    Gone,
    Running,
    /// systemctl itself fails: nothing is known.
    Unreadable,
}

struct Fixture {
    app: super::super::App,
    _db: tempfile::NamedTempFile,
    _root: tempfile::TempDir,
    sql: rusqlite::Connection,
    key: SessionKey,
    session: i64,
    local: i64,
    native: String,
    owner: Value,
    first: Option<crate::interaction::Instruction>,
    _listener: Option<std::os::unix::net::UnixListener>,
}

const NATIVE: &str = "2490f942-7224-4221-8985-1219a0ae42f8";

impl Fixture {
    fn admit(&self, update: i64) -> Result<crate::interaction::Instruction> {
        let store = &self.app.shared.store;
        let instance: String = self.sql.query_row(
            "SELECT instance_id FROM app_instance_lock WHERE key='main'",
            [],
            |row| row.get(0),
        )?;
        let source = SourceInput {
            channel: "telegram:123".into(),
            event_id: update.to_string(),
            update_id: Some(update),
            human_id: 100,
            target_sessions: vec![self.session],
            origin: ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(update),
            },
            text: format!("Source {update}"),
            telegram_files: vec![],
            telegram_album_members: vec![],
            tribu_source: None,
            transcription: None,
        };
        let raw = json!({"update_id":update,"direct_human_text":true,"message":{
            "date":0,"message_id":update,"message_thread_id":7,
            "from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":source.text}});
        self.sql.execute(
            "INSERT INTO bot_state(key,value) VALUES(?1,'initial')",
            [format!("stop_input_epoch:{update}")],
        )?;
        self.sql.execute(
            "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at)
             VALUES(?1,?2,'processing',?3,'2026-12-27T07:00:00Z')",
            params![update, raw.to_string(), instance],
        )?;
        let cfg = self
            .app
            .shared
            .config
            .interaction
            .clone()
            .context("config")?;
        let (_, worker) = cfg.portable_route(self.key).context("route")?;
        Ok(store
            .interaction_admit_portable_topic(
                &source,
                self.key,
                (ForegroundEngine::Claude, &worker.transport.source, false),
                None,
            )?
            .0)
    }

    fn request(&self, input: &crate::interaction::Instruction) -> TurnRequest {
        TurnRequest {
            session_key: self.key,
            from_user_id: 100,
            prompt: input.text.clone(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        }
    }

    /// A Claude turn of a resident worker, running when the host went down.
    fn new(unit: Unit, live_broker: bool) -> Result<Self> {
        let (mut app, db) = super::super::tests::sample_app();
        let root = tempfile::tempdir()?;
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin)?;
        let systemctl = bin.join("systemctl");
        let reply = match unit {
            Unit::Gone => "echo inactive",
            Unit::Running => "echo active",
            Unit::Unreadable => "exit 1",
        };
        std::fs::write(&systemctl, format!("#!/bin/sh\n{reply}\n"))?;
        std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755))?;
        let state = root.path().join("state");
        std::fs::create_dir(&state)?;
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700))?;
        let being = format!("dm:being:v1:{}", "A".repeat(43));
        let cfg: InteractionConfig = serde_json::from_value(json!({
            "human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"topic_id":7,"name":"Design","harness":"claude"}],
            "claude_foreground":{"interaction_direct":true,"worker_command":["/fixture/claude"],
                "transport":{"command":["/fixture/matrix"],"timeout_seconds":5,
                    "source":{"kind":"body","being_ref":being,"embodiment_id":"embodiment:fixture"}},
                "resident_worker":{"systemd_run":bin.join("systemd-run"),
                    "broker_command":["/fixture/broker"],"state_root":state}}
        }))?;
        Arc::get_mut(&mut app.shared)
            .context("shared")?
            .config
            .interaction = Some(cfg);
        let store = &app.shared.store;
        let defaults = &app.shared.session_defaults;
        store.ensure_session(SessionKey::new(100, Some(1)), 100, defaults)?;
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, defaults)?.id;
        let sql = rusqlite::Connection::open(db.path())?;
        sql.busy_timeout(std::time::Duration::from_secs(5))?;
        sql.execute(
            "INSERT OR REPLACE INTO bot_state(key,value) VALUES('telegram_identity',?1)",
            [json!({"id":123}).to_string()],
        )?;
        let owner =
            json!({"beingRef":being,"embodimentId":"embodiment:fixture","incarnationId":"current"});
        let mut fixture = Self {
            app,
            _db: db,
            _root: root,
            sql,
            key,
            session,
            local: 0,
            native: NATIVE.into(),
            owner,
            first: None,
            _listener: None,
        };
        let first = fixture.admit(41)?;
        let store = &fixture.app.shared.store;
        let (local, _) = store
            .begin_routed_portable(&first, &fixture.request(&first))?
            .context("begin")?;
        let attempt = uuid::Uuid::new_v4();
        let scope = "a".repeat(64);
        anyhow::ensure!(store.expose_routed_portable(
            &first,
            local,
            &fixture.owner,
            &json!({"native_session_id":NATIVE,"native_session_scope":scope,
                "residentAttempt":attempt,"residentOutputCursor":1}),
            false,
            Default::default()
        )?);
        // Claude took the original before the host went down. The original
        // was written in DaimonApp: no Telegram message to answer.
        fixture.sql.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,
                '$.native_input_accepted',json('true'),'$.origin.message_id',NULL) WHERE id=?1",
            [&first.id],
        )?;
        fixture.sql.execute(
            "INSERT OR REPLACE INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
            params![format!("execution_root:{local}"), first.id],
        )?;
        // The broker's journal survives the reboot without a terminal row.
        let directory = state.join(attempt.simple().to_string());
        std::fs::create_dir(&directory)?;
        let journal = rusqlite::Connection::open(directory.join("journal.sqlite"))?;
        journal.execute_batch(
            "CREATE TABLE input(seq INTEGER,frame BLOB,status TEXT);
             CREATE TABLE output(seq INTEGER,frame BLOB);
             CREATE TABLE terminal(status TEXT,code INTEGER);",
        )?;
        let frame = |event: Value| -> Result<String> {
            let mut frame = json!({"schema":"daimon-gateway.claude-turn/v2",
                "inputId":first.id,"sessionId":attempt});
            frame
                .as_object_mut()
                .context("frame")?
                .extend(event.as_object().context("event")?.clone());
            Ok(frame.to_string())
        };
        journal.execute(
            "INSERT INTO input VALUES(1,?1,'written'),(2,?2,'written')",
            [
                frame(json!({"type":"start","resume":{"sessionId":NATIVE,"scope":scope}}))?,
                frame(json!({"type":"submission_decision","committed":true}))?,
            ],
        )?;
        journal.execute(
            "INSERT INTO output VALUES(1,?1),(2,?2)",
            [
                frame(json!({"type":"prepare_submission","nativeSessionId":NATIVE,
                    "sessionScope":scope}))?,
                frame(json!({"type":"input_accepted","nativeSessionId":NATIVE}))?,
            ],
        )?;
        if live_broker {
            fixture._listener = Some(std::os::unix::net::UnixListener::bind(
                directory.join("worker.sock"),
            )?);
        }
        fixture.local = local;
        fixture.first = Some(first);
        Ok(fixture)
    }

    async fn recover(&self) -> Result<()> {
        let recovery = self
            .app
            .shared
            .store
            .resident_recoveries()?
            .pop()
            .context("No resident turn to recover")?;
        let slot: super::super::stop_orders::CancelSlot = Default::default();
        recover_resident_turn(&self.app, recovery, &slot).await
    }

    fn notices(&self) -> Result<Vec<String>> {
        let mut rows = self.sql.prepare(
            "SELECT json_extract(details_json,'$.text') FROM audit_log
             WHERE action='canonical_routing_notice' AND json_extract(details_json,'$.visible')=1",
        )?;
        Ok(rows
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn root_id(&self) -> Result<String> {
        Ok(self.first.as_ref().context("No original")?.id.clone())
    }

    fn busy(&self) -> Result<bool> {
        Ok(self.sql.query_row(
            "SELECT busy FROM sessions WHERE id=?1",
            [self.session],
            |row| row.get(0),
        )?)
    }
}

#[tokio::test]
async fn a_turn_whose_worker_is_gone_is_settled_once_and_the_session_resumes() -> Result<()> {
    let fixture = Fixture::new(Unit::Gone, false)?;
    let store = &fixture.app.shared.store;
    fixture.recover().await?;

    assert_eq!(store.turn_status(fixture.local)?.as_deref(), Some("failed"));
    let first = store
        .interaction_instruction(&fixture.root_id()?, 100)?
        .context("first")?;
    // Uncertain, never sent again: no queued or retained copy of the original.
    assert_eq!(first.phase, TransportPhase::Uncertain);
    assert!(first.native_input_accepted);
    assert!(!fixture.busy()?);
    let boundary: Option<i64> = fixture.sql.query_row(
        "SELECT json_extract(doc,'$.native_claude_sdk_abort_observed.turn')
         FROM interaction_instructions WHERE id=?1",
        [&first.id],
        |row| row.get(0),
    )?;
    assert_eq!(boundary, Some(fixture.local));
    assert!(
        store
            .pending_claude_resume_boundary(fixture.session, 100)?
            .is_none()
    );
    // The person is told once, in plain words, to send it again.
    let told = fixture.notices()?;
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("send it again"), "{}", told[0]);
    // A later start finds nothing to recover and says nothing more.
    assert!(store.resident_recoveries()?.is_empty());
    assert_eq!(fixture.notices()?.len(), 1);

    // The next distinct message resumes the same native session.
    let next = fixture.admit(42)?;
    let (turn, _) = store
        .begin_routed_portable(&next, &fixture.request(&next))?
        .context("The next message could not begin")?;
    let continuations = store.routed_claude_continuations(turn, &fixture.owner, false)?;
    assert_eq!(
        continuations.first().map(|c| c.session_id.as_str()),
        Some(fixture.native.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn a_live_or_unprobed_worker_is_never_settled() -> Result<()> {
    for (unit, live_broker) in [
        // The unit still runs: the existing reattachment owns the turn.
        (Unit::Running, false),
        // systemd says inactive but the broker still answers its socket.
        (Unit::Gone, true),
        // The probe itself errors.
        (Unit::Unreadable, false),
    ] {
        let fixture = Fixture::new(unit, live_broker)?;
        let store = &fixture.app.shared.store;
        // The fixture has no Matrix body or broker to attach: recovery fails
        // and the turn is retained, as before.
        assert!(fixture.recover().await.is_err());
        assert_eq!(
            store.turn_status(fixture.local)?.as_deref(),
            Some("running")
        );
        let first = store
            .interaction_instruction(&fixture.root_id()?, 100)?
            .context("first")?;
        assert_eq!(first.phase, TransportPhase::Submitting);
        assert!(fixture.busy()?);
        assert!(fixture.notices()?.is_empty());
        assert_eq!(store.resident_recoveries()?.len(), 1);
    }
    Ok(())
}
