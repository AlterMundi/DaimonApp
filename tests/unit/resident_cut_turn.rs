//! #2052: a resident turn whose worker no longer exists (a host reboot took
//! its unit and broker, the journal has no terminal row) is settled at start:
//! the turn fails, the original stays uncertain and is never sent again, the
//! writer boundary is recorded, the session is free and the person is told
//! once. A live worker, or a probe that errors, settles nothing. What the dead
//! broker's journal holds comes first: a complete answer is delivered, the
//! receipts of the corrections are kept, contradictions stay retained.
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
    journal: std::path::PathBuf,
    attempt: uuid::Uuid,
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
        let shared = Arc::get_mut(&mut app.shared).context("shared")?;
        shared.config.interaction = Some(cfg);
        // The tests drive the Telegram journal themselves.
        shared.config.telegram.enabled = false;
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
            journal: Default::default(),
            attempt: uuid::Uuid::new_v4(),
            _listener: None,
        };
        let first = fixture.admit(41)?;
        let store = &fixture.app.shared.store;
        let (local, _) = store
            .begin_routed_portable(&first, &fixture.request(&first))?
            .context("begin")?;
        let attempt = fixture.attempt;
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
        fixture.journal = directory.join("journal.sqlite");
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

    /// Append one retained frame to the dead broker's journal.
    fn retain(&self, table: &str, event: Value) -> Result<()> {
        let mut frame = json!({"schema":"daimon-gateway.claude-turn/v2",
            "inputId":self.root_id()?,"sessionId":self.attempt});
        frame
            .as_object_mut()
            .context("frame")?
            .extend(event.as_object().context("event")?.clone());
        let status = if table == "input" { ",'written'" } else { "" };
        rusqlite::Connection::open(&self.journal)?.execute(
            &format!("INSERT INTO {table} SELECT coalesce(max(seq),0)+1,?1{status} FROM {table}"),
            [frame.to_string()],
        )?;
        Ok(())
    }

    fn terminal(&self, status: &str, code: i64) -> Result<()> {
        rusqlite::Connection::open(&self.journal)?
            .execute("INSERT INTO terminal VALUES(?1,?2)", params![status, code])?;
        Ok(())
    }

    /// The turn accepted corrections: the release says so.
    fn steerable(&self) -> Result<()> {
        rusqlite::Connection::open(&self.journal)?.execute(
            "UPDATE input SET frame=json_set(frame,'$.steering',json('true')) WHERE seq=2",
            [],
        )?;
        self.retain("output", json!({"type":"steer_ready"}))
    }

    /// A correction handed to the turn, as Gateway had it when it went down.
    fn correction(&self, update: i64) -> Result<String> {
        let steer = self.admit(update)?;
        self.app.shared.store.interaction_transport(
            &steer.id,
            100,
            self.local,
            TransportPhase::Steering,
            None,
        )?;
        Ok(steer.id)
    }

    fn phase(&self, id: &str) -> Result<TransportPhase> {
        Ok(self
            .app
            .shared
            .store
            .interaction_instruction(id, 100)?
            .context("instruction")?
            .phase)
    }

    fn turn(&self) -> Result<String> {
        self.app
            .shared
            .store
            .turn_status(self.local)?
            .context("turn")
    }

    /// The notices retained for the person, each shown once in DaimonApp.
    fn notices(&self) -> Result<Vec<String>> {
        let told = notices(&self.sql)?;
        assert_eq!(shown(&self.sql)?, told);
        Ok(told)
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

/// The durable notices of originals left uncertain.
pub(super) fn notices(sql: &rusqlite::Connection) -> Result<Vec<String>> {
    let mut rows = sql.prepare(
        "SELECT body FROM topic_publications WHERE kind='uncertain_original_notice' ORDER BY id",
    )?;
    Ok(rows
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// What DaimonApp's conversation shows of them.
fn shown(sql: &rusqlite::Connection) -> Result<Vec<String>> {
    let mut rows = sql.prepare(
        "SELECT text FROM integrator_stream
         WHERE json_extract(doc,'$.kind')='uncertain_original_notice' ORDER BY seq",
    )?;
    Ok(rows
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Gateway dies at each point after the settlement and starts again: the one
/// retained notice is still sent when it is known not sent, never repeated
/// when its send is unknown or done, and the app shows it once throughout.
pub(super) fn survives_every_crash_point(
    sql: &rusqlite::Connection,
    key: SessionKey,
) -> Result<()> {
    let told = notices(sql)?;
    assert_eq!(told.len(), 1, "{told:?}");
    for (point, sent_later) in [
        ("settled", true),
        ("claimed", true),
        ("sending", false),
        ("sent", false),
    ] {
        let directory = tempfile::tempdir()?;
        let copy = directory.path().join("store.sqlite");
        sql.execute("VACUUM INTO ?1", [copy.to_str()])?;
        let open = || -> Result<crate::store::Store> {
            // The Gateway that held the store is gone.
            rusqlite::Connection::open(&copy)?.execute("DELETE FROM app_instance_lock", [])?;
            crate::store::Store::open(&copy, &[100], &super::super::tests::sample_defaults())
        };
        let before = open()?;
        assert!(before.topic_publication_targets()?.contains(&key));
        if point != "settled" {
            let row = before.topic_publication_claim(key, 100)?.context("claim")?;
            assert_eq!((&row.body, row.direct), (&told[0], true));
            before.topic_publication_parts(row.id, std::slice::from_ref(&row.body))?;
            if point != "claimed" {
                assert!(before.topic_publication_reserve(row.id, 0)?);
            }
            if point == "sent" {
                before.topic_publication_receipt(row.id, 0, Some(900), false)?;
            }
        }
        drop(before);
        // What the new start would send: the parts still without a send.
        let after = open()?;
        let mut sends = Vec::new();
        while let Some(row) = after.topic_publication_claim(key, 100)? {
            for (part, body) in after.topic_publication_parts(row.id, &[row.body])? {
                assert!(after.topic_publication_reserve(row.id, part)?);
                after.topic_publication_receipt(row.id, part, Some(901), false)?;
                sends.push(body);
            }
            after.topic_publication_finish(row.id)?;
        }
        let expected = if sent_later { told.clone() } else { vec![] };
        assert_eq!(sends, expected, "{point}");
        assert!(after.topic_publication_targets()?.is_empty(), "{point}");
        let copy = rusqlite::Connection::open(&copy)?;
        assert_eq!(shown(&copy)?, told, "{point}");
    }
    Ok(())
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

fn answer(text: &str) -> Value {
    json!({"type":"outcome","outcome":{"phase":"completed","sessionId":NATIVE,"text":text}})
}

#[tokio::test]
async fn an_answer_the_dead_worker_completed_is_delivered_not_cut() -> Result<()> {
    // The reboot came after the worker's exit was written, or just before.
    for terminal in [true, false] {
        let fixture = Fixture::new(Unit::Gone, false)?;
        fixture.retain(
            "output",
            json!({"type":"native_progress","progress":{"text":"Working"}}),
        )?;
        fixture.retain("output", answer("The complete answer"))?;
        if terminal {
            fixture.terminal("exited", 0)?;
        }
        fixture.recover().await?;
        assert_eq!(fixture.turn()?, "completed");
        assert_eq!(
            fixture.phase(&fixture.root_id()?)?,
            TransportPhase::Accepted
        );
        assert!(!fixture.busy()?);
        let delivered: i64 = fixture.sql.query_row(
            "SELECT count(*) FROM interaction_results WHERE local_turn=?1
               AND body='The complete answer'",
            [fixture.local],
            |row| row.get(0),
        )?;
        assert_eq!(delivered, 1);
        assert!(fixture.notices()?.is_empty());
        assert!(fixture.app.shared.store.resident_recoveries()?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn contradictory_or_missing_evidence_stays_retained() -> Result<()> {
    for case in [
        "failed exit",
        "output after the answer",
        "unanswered call",
        "another attempt",
        "no journal",
    ] {
        let fixture = Fixture::new(Unit::Gone, false)?;
        match case {
            "failed exit" => {
                fixture.retain("output", answer("An answer"))?;
                fixture.terminal("unconfirmed_output", -9)?;
            }
            "output after the answer" => {
                fixture.retain("output", answer("An answer"))?;
                fixture.retain("output", answer("Another answer"))?;
            }
            "unanswered call" => {
                rusqlite::Connection::open(&fixture.journal)?.execute(
                    "UPDATE input SET frame=json_set(frame,'$.controller',json('true')) WHERE seq=1",
                    [],
                )?;
                fixture.retain(
                    "output",
                    json!({"type":"controller_call","callId":1,"nativeSessionId":NATIVE,
                        "operation":"inspect","arguments":{}}),
                )?;
                fixture.retain("output", answer("An answer"))?;
            }
            "another attempt" => {
                rusqlite::Connection::open(&fixture.journal)?.execute(
                    "UPDATE output SET frame=json_set(frame,'$.inputId','other') WHERE seq=2",
                    [],
                )?;
            }
            _ => std::fs::remove_file(&fixture.journal)?,
        }
        assert!(fixture.recover().await.is_err(), "{case}");
        assert_eq!(fixture.turn()?, "running", "{case}");
        assert_eq!(
            fixture.phase(&fixture.root_id()?)?,
            TransportPhase::Submitting,
            "{case}"
        );
        assert!(fixture.notices()?.is_empty(), "{case}");
        assert_eq!(fixture.app.shared.store.resident_recoveries()?.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_commit_the_reboot_cut_in_half_is_rolled_back_and_the_rest_is_read() -> Result<()> {
    let fixture = Fixture::new(Unit::Gone, false)?;
    fixture.retain("output", answer("The complete answer"))?;
    // A transaction whose pages reached the disk before its commit did: the
    // files as the power cut leaves them, with a hot rollback journal.
    let writer = rusqlite::Connection::open(&fixture.journal)?;
    writer.execute_batch(
        "PRAGMA cache_size=1; BEGIN;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<400)
         INSERT INTO output SELECT 100+i,hex(zeroblob(2000)) FROM n;",
    )?;
    let hot = |path: &std::path::Path| path.with_extension("sqlite-journal");
    let cut = fixture.journal.with_file_name("cut.sqlite");
    std::fs::copy(&fixture.journal, &cut)?;
    std::fs::copy(hot(&fixture.journal), hot(&cut))?;
    drop(writer);
    std::fs::rename(&cut, &fixture.journal)?;
    std::fs::rename(hot(&cut), hot(&fixture.journal))?;
    fixture.recover().await?;
    assert_eq!(fixture.turn()?, "completed");
    Ok(())
}

#[tokio::test]
async fn the_corrections_of_a_cut_turn_settle_with_it() -> Result<()> {
    for completed in [false, true] {
        let fixture = Fixture::new(Unit::Gone, false)?;
        fixture.steerable()?;
        // Taken by the session; written without a receipt; never written.
        let taken = fixture.correction(42)?;
        let written = fixture.correction(43)?;
        let unsent = fixture.correction(44)?;
        // Taken too, but the stopping Gateway had already given it up.
        let given_up = fixture.correction(45)?;
        fixture.app.shared.store.interaction_transport(
            &given_up,
            100,
            fixture.local,
            TransportPhase::Uncertain,
            None,
        )?;
        for id in [&taken, &written, &given_up] {
            fixture.retain("input", json!({"type":"steer","id":id,"text":"x"}))?;
        }
        fixture.retain(
            "output",
            json!({"type":"steer_accepted","ids":[taken,given_up]}),
        )?;
        if completed {
            let mut outcome = answer("The complete answer");
            outcome["outcome"]["steerSubmitted"] = json!([taken, given_up]);
            fixture.retain("output", outcome)?;
        }
        fixture.recover().await?;
        for (id, phase) in [
            (&taken, TransportPhase::Accepted),
            (&given_up, TransportPhase::Accepted),
            (&written, TransportPhase::Uncertain),
            (&unsent, TransportPhase::Uncertain),
        ] {
            assert_eq!(fixture.phase(id)?, phase, "completed={completed}");
        }
        assert_eq!(
            fixture.turn()?,
            if completed { "completed" } else { "failed" }
        );
        // One notice for each original nobody can answer for, each by name.
        let told = fixture.notices()?;
        let mut named = vec!["Source 43", "Source 44"];
        if !completed {
            named.insert(0, "Source 41");
            assert!(told[0].contains("What you added"), "{}", told[0]);
        }
        assert_eq!(told.len(), named.len(), "{told:?}");
        for (text, name) in told.iter().zip(named) {
            assert!(text.ends_with(name), "{text}");
        }
        assert!(fixture.app.shared.store.resident_recoveries()?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn the_cut_notice_is_settled_with_the_turn_and_survives_every_crash() -> Result<()> {
    let fixture = Fixture::new(Unit::Gone, false)?;
    fixture.steerable()?;
    let steer = fixture.correction(42)?;
    // Written in Telegram: the notice goes there too.
    fixture.sql.execute(
        "UPDATE interaction_instructions SET doc=json_set(doc,'$.origin.message_id',41) WHERE id=?1",
        [fixture.root_id()?],
    )?;
    // Gateway dies while it settles: nothing of the settlement stays.
    fixture.sql.execute_batch(
        "CREATE TRIGGER crash BEFORE INSERT ON integrator_stream
         WHEN json_extract(NEW.doc,'$.kind')='uncertain_original_notice'
         BEGIN SELECT RAISE(ABORT,'crash'); END;",
    )?;
    assert!(fixture.recover().await.is_err());
    assert_eq!(fixture.turn()?, "running");
    assert_eq!(
        fixture.phase(&fixture.root_id()?)?,
        TransportPhase::Submitting
    );
    assert_eq!(fixture.phase(&steer)?, TransportPhase::Steering);
    assert!(fixture.notices()?.is_empty());
    fixture.sql.execute_batch("DROP TRIGGER crash;")?;

    fixture.recover().await?;
    assert_eq!(fixture.notices()?.len(), 2);
    // The correction has its own notice; the crash points are the root's.
    fixture.sql.execute_batch(&format!(
        "DELETE FROM integrator_stream WHERE json_extract(doc,'$.source')='{steer}';
         DELETE FROM topic_publications WHERE source='{steer}';"
    ))?;
    survives_every_crash_point(&fixture.sql, fixture.key)
}

/// The owner proves that a cut message never reached its session and it is
/// queued again before its notice went out: the notice waits, because that can
/// still end in another cut, and then it is the one that is sent.
#[tokio::test]
async fn a_cut_notice_waits_while_its_message_goes_again() -> Result<()> {
    // The sender that found it gone finishes before or after the next cut.
    for late in [false, true] {
        a_cut_notice_waits(late).await?;
    }
    Ok(())
}

async fn a_cut_notice_waits(late: bool) -> Result<()> {
    let fixture = Fixture::new(Unit::Gone, false)?;
    let id = fixture.root_id()?;
    fixture.sql.execute(
        "UPDATE interaction_instructions SET doc=json_set(doc,'$.origin.message_id',41) WHERE id=?1",
        [&id],
    )?;
    fixture.recover().await?;
    let told = fixture.notices()?;
    assert_eq!(told.len(), 1);
    let store = &fixture.app.shared.store;
    let row = || -> Result<String> {
        Ok(fixture.sql.query_row(
            "SELECT phase FROM topic_publications WHERE kind='uncertain_original_notice'",
            [],
            |row| row.get(0),
        )?)
    };
    let goes = |phase: &str| {
        fixture.sql.execute(
            "UPDATE interaction_instructions SET phase=?2,
               doc=json_set(doc,'$.phase',?2,'$.local_turn',NULL,'$.native_thread',NULL,
                 '$.native_input_accepted',json('false')) WHERE id=?1",
            params![id, phase],
        )
    };
    // It goes between the claim and the send.
    let claimed = store
        .topic_publication_claim(fixture.key, 100)?
        .context("claim")?;
    store.topic_publication_parts(claimed.id, std::slice::from_ref(&claimed.body))?;
    goes("retained_unsent")?;
    assert!(!store.topic_publication_reserve(claimed.id, 0)?);
    if late {
        goes("queued")?;
    } else {
        store.topic_publication_finish(claimed.id)?;
        assert_eq!(row()?, "ready");
        for phase in ["retained_unsent", "submitting", "steering", "queued"] {
            goes(phase)?;
            assert!(store.topic_publication_claim(fixture.key, 100)?.is_none());
            assert_eq!(row()?, "ready", "{phase}");
        }
    }

    // Its next turn is cut too.
    let input = store.interaction_instruction(&id, 100)?.context("input")?;
    let (local, _) = store
        .begin_routed_portable(&input, &fixture.request(&input))?
        .context("begin")?;
    fixture.sql.execute(
        "UPDATE turns SET native_thread_id=?2,execution_native_scope='scope' WHERE id=?1",
        params![local, NATIVE],
    )?;
    fixture.sql.execute(
        "UPDATE interaction_instructions SET phase='submitting',doc=json_set(doc,
           '$.phase','submitting','$.native_thread',?2) WHERE id=?1",
        params![id, NATIVE],
    )?;
    let input = store.interaction_instruction(&id, 100)?.context("input")?;
    store.settle_routed_portable(
        &input,
        local,
        &json!({"phase":"uncertain","sessionId":NATIVE,"reason":"console_api_error",
            "apiError":"overloaded","steerSubmitted":[]}),
        None,
        None,
        &Default::default(),
    )?;
    assert_eq!(fixture.phase(&id)?, TransportPhase::Uncertain);
    assert_eq!(fixture.notices()?, told);
    if late {
        store.topic_publication_finish(claimed.id)?;
        assert_eq!(row()?, "ready");
    }
    survives_every_crash_point(&fixture.sql, fixture.key)?;

    // Taken by a turn, it needs none.
    fixture.sql.execute(
        "UPDATE interaction_instructions SET phase='accepted',
           doc=json_set(doc,'$.phase','accepted') WHERE id=?1",
        [&id],
    )?;
    assert!(store.topic_publication_claim(fixture.key, 100)?.is_none());
    assert_eq!(row()?, "retired");
    Ok(())
}

/// What happens to a topic's message whose notice is being sent.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Turn {
    /// Its owner proves it unsent and it is on its way again.
    Again,
    /// The turn that had it is cut.
    Cut,
    /// A turn answers it.
    Taken,
}

/// What a sender does with the notice, one store call each.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sender {
    Claim,
    Reserve,
    /// Telegram's answer arrives, if anything was reserved.
    Answered,
    Finish,
    Release,
}

/// How Telegram answers a send that was reserved.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Sent,
    Unknown,
    /// It proves that nothing was sent.
    CoolingDown,
}

#[derive(Clone, Copy, Debug)]
enum Event {
    Message(Turn),
    Sender(Sender),
}

/// Every order of both, each keeping its own.
fn interleaved(message: &[Turn], sender: &[Sender]) -> Vec<Vec<Event>> {
    let with = |first: Event, rest: Vec<Vec<Event>>| {
        rest.into_iter()
            .map(move |rest| [vec![first], rest].concat())
            .collect::<Vec<_>>()
    };
    match (message, sender) {
        ([], []) => vec![vec![]],
        ([], [next, rest @ ..]) => with(Event::Sender(*next), interleaved(&[], rest)),
        ([next, rest @ ..], []) => with(Event::Message(*next), interleaved(rest, &[])),
        ([turn, turns @ ..], [step, steps @ ..]) => [
            with(Event::Message(*turn), interleaved(turns, sender)),
            with(Event::Sender(*step), interleaved(message, steps)),
        ]
        .concat(),
    }
}

/// A notice that was never sent is not retired while its original is uncertain
/// or on its way again, and one that was sent, or may have been, is not sent
/// again: in every order of the message with the steps of a sender.
#[tokio::test]
async fn every_order_of_a_topics_message_and_its_sender_tells_it_once() -> Result<()> {
    use Sender::*;
    use Turn::*;
    let fixture = Fixture::new(Unit::Gone, false)?;
    let id = fixture.root_id()?;
    fixture.sql.execute(
        "UPDATE interaction_instructions SET doc=json_set(doc,'$.origin.message_id',41) WHERE id=?1",
        [&id],
    )?;
    fixture.recover().await?;
    let store = &fixture.app.shared.store;
    let sql = &fixture.sql;
    sql.pragma_update(None, "synchronous", "OFF")?;
    let is = |phase: &str| {
        sql.execute(
            "UPDATE interaction_instructions SET phase=?2,
               doc=json_set(doc,'$.phase',?2,'$.local_turn',?3) WHERE id=?1",
            params![id, phase, fixture.local],
        )
    };
    let cut = || -> Result<()> {
        is("uncertain")?;
        store.test_cut_notice(&id, 100, fixture.local)
    };
    // The phase of the notice, and whether a part of it was reserved.
    let row = || -> Result<(String, bool)> {
        Ok(sql.query_row(
            "SELECT p.phase,EXISTS(SELECT 1 FROM topic_publication_parts x
               WHERE x.publication=p.id AND x.phase<>'ready')
             FROM topic_publications p WHERE p.kind='uncertain_original_notice'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    };
    let mut failed = Vec::new();
    let mut orders = 0;
    for message in [
        &[Again, Cut][..],
        &[Again, Taken],
        &[Again, Cut, Again, Cut],
        &[Again, Cut, Again, Taken],
    ] {
        // The second is a sender that stops before it has an answer.
        for sender in [
            &[Claim, Reserve, Answered, Finish, Release][..],
            &[Claim, Reserve, Release],
        ] {
            for order in interleaved(message, sender) {
                for answer in [Answer::Sent, Answer::Unknown, Answer::CoolingDown] {
                    orders += 1;
                    sql.execute_batch(
                        "DELETE FROM topic_publication_parts;
                         DELETE FROM topic_publications WHERE kind='uncertain_original_notice';
                         DELETE FROM integrator_stream
                          WHERE json_extract(doc,'$.kind')='uncertain_original_notice';",
                    )?;
                    cut()?;
                    let mut told = 0_usize;
                    let mut held = None;
                    let (mut sending, mut cooling) = (false, false);
                    let mut wrong = None;
                    // The oldest text is the only one, so a claim says nothing new.
                    let claim = || -> Result<Option<i64>> {
                        let Some(claimed) = store.topic_publication_claim(fixture.key, 100)? else {
                            return Ok(None);
                        };
                        store.topic_publication_parts(claimed.id, &[claimed.body])?;
                        Ok(Some(claimed.id))
                    };
                    let mut now = Cut;
                    for event in &order {
                        match event {
                            Event::Message(turn) => {
                                now = *turn;
                                match turn {
                                    Again => drop(is("retained_unsent")?),
                                    Cut => cut()?,
                                    Taken => drop(is("accepted")?),
                                }
                            }
                            Event::Sender(Claim) => held = claim()?,
                            Event::Sender(step) => {
                                let Some(id) = held else { continue };
                                match step {
                                    Reserve => {
                                        sending = store.topic_publication_reserve(id, 0)?;
                                        told += usize::from(sending);
                                    }
                                    Answered if !sending => {}
                                    Answered => match answer {
                                        Answer::CoolingDown => {
                                            store.topic_publication_retry(id, 0)?;
                                            cooling = true;
                                            told -= 1;
                                        }
                                        _ => store.topic_publication_receipt(
                                            id,
                                            0,
                                            (answer == Answer::Sent).then_some(900),
                                            false,
                                        )?,
                                    },
                                    // After a cooldown the drain only releases.
                                    Finish if cooling => {}
                                    Finish => store.topic_publication_finish(id)?,
                                    _ => store.topic_publication_release(id)?,
                                }
                            }
                        }
                        let (phase, reserved) = row()?;
                        if now != Taken && !reserved && phase == "retired" {
                            wrong.get_or_insert(format!("retired unsent at {event:?}"));
                        }
                    }
                    // The next wakes.
                    for _ in 0..2 {
                        if let Some(id) = claim()? {
                            if store.topic_publication_reserve(id, 0)? {
                                told += 1;
                                store.topic_publication_receipt(id, 0, Some(901), false)?;
                            }
                            store.topic_publication_finish(id)?;
                        }
                    }
                    if told > 1 || (now == Cut && told == 0) {
                        wrong.get_or_insert(format!("told {told} times"));
                    }
                    let (phase, _) = row()?;
                    if matches!(phase.as_str(), "ready" | "publishing") {
                        wrong.get_or_insert(format!("left {phase}"));
                    }
                    if shown(sql)?.len() != 1 {
                        wrong.get_or_insert("not shown once in the app".into());
                    }
                    if let Some(wrong) = wrong {
                        failed.push(format!("{wrong}: {answer:?} {order:?}"));
                    }
                }
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {orders}:\n{}",
        failed.len(),
        failed.join("\n")
    );
    Ok(())
}

#[tokio::test]
async fn a_worker_that_ended_without_an_answer_is_cut_however_it_exited() -> Result<()> {
    let fixture = Fixture::new(Unit::Gone, false)?;
    fixture.retain(
        "output",
        json!({"type":"outcome","outcome":{"phase":"uncertain","sessionId":NATIVE,
            "reason":"console_exited"}}),
    )?;
    fixture.terminal("exited", 1)?;
    fixture.recover().await?;
    assert_eq!(fixture.turn()?, "failed");
    assert_eq!(
        fixture.phase(&fixture.root_id()?)?,
        TransportPhase::Uncertain
    );
    assert_eq!(fixture.notices()?.len(), 1);
    Ok(())
}
