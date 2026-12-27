//! #2052 comments:
//! - A: local fences (uncertain general delivery, unresolved execution) do not
//!   spend a heartbeat batch's attempts; a proven-unsent batch is re-admitted
//!   by itself with a bounded back-off once the fence clears, and a batch that
//!   may have reached the model is never sent again.
//! - B: owner retry (`heartbeat renew-window`) works in continuous mode and
//!   `general_delivery_capture` accepts attempt >= 4 for a Claude-served general.
//! - D: `heartbeat_reported` closes an `attention_failed` or
//!   `attention_interrupted` batch that reached the model at its exact revision,
//!   and a late one never moves the source cursors back.
use super::inbox_tests::{exhausted_messaging_batch, item, page, selection, setup};
use super::*;
use crate::store::HeartbeatCommand as H;

fn insert_failed_general_turn(conn: &Connection, session: i64, native: Option<&str>) -> i64 {
    conn.query_row(
        "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at,completed_at,
            native_thread_id,execution_harness)
         VALUES (?1,100,'delivery','failed','2026-12-27T00:00:00Z','2026-12-27T00:00:01Z',?2,'claude')
         RETURNING id",
        params![session, native],
        |r| r.get(0),
    )
    .unwrap()
}

fn insert_uncertain_delivery(conn: &Connection, session: i64, id: &str, local: i64, native: &str) {
    let generation: String = conn
        .query_row(
            "SELECT generation FROM conversation_entry_generations WHERE session_id=?1",
            [session],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute(
        "INSERT INTO general_deliveries(id,input_id,human_id,session_id,generation,kind,source,
           attempt,harness,body,phase,local_turn,native_session,instance_id,created_at,updated_at)
         VALUES (?1,?2,100,?3,?4,'heartbeat_attention','prior-batch',1,'claude','packet',
           'uncertain',?5,?6,'previous-instance','2026-12-27T00:00:00Z','2026-12-27T00:00:01Z')",
        params![
            id,
            Uuid::new_v4().to_string(),
            session,
            generation,
            local,
            native
        ],
    )
    .unwrap();
}

#[test]
fn local_fence_does_not_spend_heartbeat_attempt_and_readmits_when_cleared() {
    // 1) Uncertain general delivery fence.
    let (_f, s, e, source) = setup();
    let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
    let selected = selection(&s, e, &source);
    let original = s
        .heartbeat_finish_check(
            &check,
            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
        )
        .unwrap()
        .unwrap();
    let session = s.get_session(e).unwrap().unwrap().id;
    let prior_native = Uuid::new_v4().to_string();
    let uncertain_id = "heartbeat_attention:prior-batch@1";
    {
        let conn = s.conn.lock().unwrap();
        let prior_turn = insert_failed_general_turn(&conn, session, Some(&prior_native));
        insert_uncertain_delivery(&conn, session, uncertain_id, prior_turn, &prior_native);
    }

    // Refused against the uncertain-delivery fence: attempt is not spent.
    s.workflow_native_outcome_attempt(&original.id, 1, "retained_unsent", None)
        .unwrap();
    {
        let conn = s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        assert_eq!(p.native_returns[0].phase, "retained_unsent");
        assert_eq!(
            p.native_returns[0].attempts, 0,
            "local fence refusal must not spend attempt 1"
        );
        p.native_returns[0].retry_after = Some(0);
        save(&conn, &p).unwrap();
    }
    // Repeated recovery ticks while the fence holds spend nothing.
    for _ in 0..3 {
        assert!(
            s.heartbeat_returns_recover_unsent(100, e)
                .unwrap()
                .is_empty()
        );
    }
    {
        let conn = s.conn.lock().unwrap();
        let p = load(&conn, 100, session).unwrap().unwrap();
        assert_eq!(p.native_returns[0].attempts, 0);
    }
    // Once the uncertain delivery is settled, the proven-unsent batch is admitted by itself.
    s.general_delivery_settle(100, e, uncertain_id, "Observed finished in console")
        .unwrap();
    let admitted = s.heartbeat_returns_recover_unsent(100, e).unwrap();
    assert_eq!(admitted.len(), 1);
    assert_eq!(admitted[0].id, original.id);
    assert_eq!(admitted[0].attempts, 1);

    // 2) Unresolved heartbeat execution fence.
    let (_f, s, e, source) = setup();
    let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
    let selected = selection(&s, e, &source);
    let original = s
        .heartbeat_finish_check(
            &check,
            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
        )
        .unwrap()
        .unwrap();
    let session = s.get_session(e).unwrap().unwrap().id;
    let blocker_turn = {
        let conn = s.conn.lock().unwrap();
        let turn = insert_failed_general_turn(&conn, session, None);
        super::super::executions::save(
            &conn,
            turn,
            &json!({"local":turn,"generation":1,"activation":{"lane":"messaging","generation":1},
                "source":"other-batch","native":"entry-native","physical":"p1",
                "phase":"owned","terminal_status":null}),
        )
        .unwrap();
        turn
    };
    s.workflow_native_outcome_attempt(&original.id, 1, "retained_unsent", None)
        .unwrap();
    {
        let conn = s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        assert_eq!(
            p.native_returns[0].attempts, 0,
            "unresolved execution fence must not spend an attempt"
        );
        p.native_returns[0].retry_after = Some(0);
        save(&conn, &p).unwrap();
    }
    assert!(
        s.heartbeat_returns_recover_unsent(100, e)
            .unwrap()
            .is_empty()
    );
    // Clear the execution fence: batch is admitted by itself.
    {
        let conn = s.conn.lock().unwrap();
        super::super::executions::save(
            &conn,
            blocker_turn,
            &json!({"local":blocker_turn,"generation":1,"activation":{"lane":"messaging","generation":1},
                "source":"other-batch","native":"entry-native","physical":"p1",
                "phase":"terminal","terminal_status":"completed"}),
        )
        .unwrap();
    }
    let admitted = s.heartbeat_returns_recover_unsent(100, e).unwrap();
    assert_eq!(admitted.len(), 1);
    assert_eq!(admitted[0].id, original.id);
    assert_eq!(admitted[0].attempts, 1);
}

#[test]
fn proven_unsent_batch_readmits_with_bounded_backoff_and_never_sends_uncertain() {
    let (_f, s, e, source) = setup();
    let original = exhausted_messaging_batch(&s, e, &source);
    let session = s.get_session(e).unwrap().unwrap().id;

    // A legacy batch stuck at attempts=3, retry_after=None (proven not_submitted)
    // gets a bounded back-off instead of silences the Messaging lane forever.
    let now = Utc::now().timestamp();
    assert!(
        s.heartbeat_returns_recover_unsent(100, e)
            .unwrap()
            .is_empty()
    );
    {
        let conn = s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        let retry_after = p.native_returns[0]
            .retry_after
            .expect("proven-unsent batch must be armed with bounded backoff");
        assert!(
            retry_after >= now + 55 && retry_after <= now + 65,
            "expected ~60s backoff, got {}",
            retry_after - now
        );
        p.native_returns[0].retry_after = Some(0);
        save(&conn, &p).unwrap();
    }
    let admitted = s.heartbeat_returns_recover_unsent(100, e).unwrap();
    assert_eq!(admitted.len(), 1);
    assert_eq!(admitted[0].id, original.id);
    assert_eq!(admitted[0].attempts, 4);

    // If attempt 4 also fails before submission, back-off grows and stays bounded (<= 3600s).
    let now = Utc::now().timestamp();
    s.workflow_native_outcome_attempt(&original.id, 4, "retained_unsent", None)
        .unwrap();
    assert!(
        s.heartbeat_returns_recover_unsent(100, e)
            .unwrap()
            .is_empty(),
        "must respect back-off before retry_after elapses"
    );
    {
        let conn = s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        let retry_after = p.native_returns[0]
            .retry_after
            .expect("backoff after attempt 4");
        assert!(
            retry_after >= now + 115 && retry_after <= now + 125,
            "expected ~120s backoff after attempt 4, got {}",
            retry_after - now
        );
        // Check ceiling at high attempt count.
        p.native_returns[0].attempts = 20;
        p.native_returns[0].phase = "reserved".into();
        save(&conn, &p).unwrap();
    }
    let now = Utc::now().timestamp();
    s.workflow_native_outcome_attempt(&original.id, 20, "retained_unsent", None)
        .unwrap();
    {
        let conn = s.conn.lock().unwrap();
        let p = load(&conn, 100, session).unwrap().unwrap();
        let retry_after = p.native_returns[0].retry_after.expect("bounded ceiling");
        assert!(
            retry_after >= now + 3595 && retry_after <= now + 3605,
            "expected 3600s cap, got {}",
            retry_after - now
        );
    }

    // A batch that MAY have reached the model is NEVER re-admitted.
    for case in ["uncertain_phase", "unknown_execution", "exposed_turn"] {
        let (_f, s, e, source) = setup();
        let original = exhausted_messaging_batch(&s, e, &source);
        let session = s.get_session(e).unwrap().unwrap().id;
        {
            let conn = s.conn.lock().unwrap();
            let mut p = load(&conn, 100, session).unwrap().unwrap();
            match case {
                "uncertain_phase" => {
                    p.native_returns[0].phase = "uncertain".into();
                    p.native_returns[0].retry_after = Some(0);
                }
                "unknown_execution" => {
                    p.native_returns[0].retry_after = Some(0);
                    super::super::executions::save(
                        &conn,
                        700,
                        &json!({"phase":"terminal","physical":null,"source":original.id,
                            "native":p.native,"terminal_status":"unknown"}),
                    )
                    .unwrap();
                }
                "exposed_turn" => {
                    let local = insert_failed_general_turn(&conn, session, Some("native-exposed"));
                    p.native_returns[0].local = Some(local);
                    p.native_returns[0].retry_after = Some(0);
                    super::super::executions::save(
                        &conn,
                        local,
                        &json!({"phase":"terminal","physical":null,"source":original.id,
                            "native":p.native,"terminal_status":"not_submitted"}),
                    )
                    .unwrap();
                }
                _ => unreachable!(),
            }
            save(&conn, &p).unwrap();
        }
        assert!(
            s.heartbeat_returns_recover_unsent(100, e)
                .unwrap()
                .is_empty(),
            "{case}: a batch that may have reached the model must never be re-admitted"
        );
    }
}

#[test]
fn owner_retry_works_for_claude_general_and_continuous_mode() {
    let (_f, s, e, source) = setup();
    let paused = s.heartbeat_control(100, e, H::Pause).unwrap();
    let generation = paused["generation"].as_u64().unwrap();
    s.heartbeat_enable_continuous(100, e, generation, 48)
        .unwrap();
    s.heartbeat_control(100, e, H::Resume { generation })
        .unwrap();

    let original = exhausted_messaging_batch(&s, e, &source);
    let paused = s.heartbeat_control(100, e, H::Pause).unwrap();
    let generation = paused["generation"].as_u64().unwrap();
    let expired = Utc::now().timestamp_millis() - 1000;
    let renewed = Utc::now().timestamp_millis() + 3_600_000;
    let session = s.get_session(e).unwrap().unwrap().id;
    let (checks_before, reserved_before) = {
        let conn = s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        // Both conditions are normal in continuous mode: checks past finite
        // max_checks, and finite pilot allocation fully spent.
        p.checks = p.contract.max_checks + 10;
        p.contract.expires_at_unix_ms = expired;
        save(&conn, &p).unwrap();
        conn.execute(
            "UPDATE bot_state SET value=json_set(value,
               '$.contract.expires_at_unix_ms',?2,
               '$.reserved_provider_attempts',json_extract(value,'$.contract.max_provider_attempts'))
             WHERE key=?1",
            params![format!("heartbeat_resources:100:{session}"), expired],
        )
        .unwrap();
        let reserved: u32 = conn
            .query_row(
                "SELECT json_extract(value,'$.reserved_provider_attempts') FROM bot_state WHERE key=?1",
                [format!("heartbeat_resources:100:{session}")],
                |r| r.get(0),
            )
            .unwrap();
        (p.checks, reserved)
    };

    s.heartbeat_renew_window(100, e, generation, expired, renewed)
        .expect("renew-window must succeed in continuous mode");
    let status = s.heartbeat_control(100, e, H::Status).unwrap();
    assert_eq!(status["producer"]["checks"], checks_before);
    assert_eq!(
        status["resources"]["reserved_provider_attempts"],
        reserved_before
    );

    s.heartbeat_control(100, e, H::Resume { generation })
        .unwrap();
    let retry = s.heartbeat_returns_recover_unsent(100, e).unwrap();
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].id, original.id);
    assert_eq!(retry[0].attempts, 4);

    // A Claude-served general must accept attempt 4 (not only 1..=3).
    let (captured, fresh) = s
        .general_delivery_capture(
            100,
            e,
            "heartbeat_attention",
            &original.id,
            4,
            crate::execution::Harness::Claude,
            "Attributed packet attempt 4",
        )
        .expect("Claude general_delivery_capture must accept attempt 4");
    assert!(fresh);
    assert_eq!(captured.attempt, 4);
}

#[test]
fn failed_or_interrupted_batch_that_reached_model_can_be_acknowledged() {
    for terminal in ["failed", "interrupted"] {
        let (_f, s, e, source) = setup();
        let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let original = s
            .heartbeat_finish_check(
                &check,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
            )
            .unwrap()
            .unwrap();
        let session = s.get_session(e).unwrap().unwrap().id;
        let revision = {
            let conn = s.conn.lock().unwrap();
            let p = load(&conn, 100, session).unwrap().unwrap();
            p.native_returns[0].envelope["revision"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let local = {
            let conn = s.conn.lock().unwrap();
            conn.query_row(
                "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at)
                 VALUES (?1,100,'','running','2026-12-27T00:00:00Z') RETURNING id",
                [session],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        s.workflow_native_link_fresh(&original.id, local).unwrap();
        s.workflow_native_submitting(&original.id).unwrap();
        let physical = format!("claude-delivery:{local}");
        s.heartbeat_native_started(local, &physical).unwrap();
        s.heartbeat_native_terminal(local, &physical, terminal)
            .unwrap();

        let before = s.heartbeat_control(100, e, H::Status).unwrap();
        assert_eq!(
            before["producer"]["last_attention_failure"]["return_id"],
            original.id
        );

        // Wrong revision is still refused.
        assert!(
            s.heartbeat_reported(100, e, &original.native, &original.id, "wrong", None)
                .is_err()
        );
        // Exact revision closes the batch and clears last_attention_failure.
        s.heartbeat_reported(100, e, &original.native, &original.id, &revision, None)
            .expect("failed/interrupted batch that reached the model must be closable");
        // Idempotent on repeat.
        s.heartbeat_reported(100, e, &original.native, &original.id, &revision, None)
            .unwrap();
        let after = s.heartbeat_control(100, e, H::Status).unwrap();
        assert!(after["producer"]["last_attention_failure"].is_null());
    }

    // A batch that never reached a physical turn (native_turn is None) stays unclosable.
    let (_f, s, e, source) = setup();
    let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
    let selected = selection(&s, e, &source);
    let original = s
        .heartbeat_finish_check(
            &check,
            Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
        )
        .unwrap()
        .unwrap();
    let session = s.get_session(e).unwrap().unwrap().id;
    let revision = {
        let conn = s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        p.native_returns[0].phase = "attention_interrupted".into();
        p.native_returns[0].native_turn = None;
        save(&conn, &p).unwrap();
        p.native_returns[0].envelope["revision"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(
        s.heartbeat_reported(100, e, &original.native, &original.id, &revision, None)
            .is_err()
    );
}

/// The physical close of a batch records the source revisions it offered. When
/// a newer revision was attempted since then, the late acknowledgement of the
/// first batch marks only that batch: the newer revision is not offered again.
#[test]
fn a_late_acknowledgement_does_not_move_the_source_cursors_back() {
    for terminal in ["failed", "interrupted", "completed"] {
        let (_f, s, e, source) = setup();
        let check = s.heartbeat_begin_check(100, e).unwrap().unwrap();
        let selected = selection(&s, e, &source);
        let first = s
            .heartbeat_finish_check(
                &check,
                Some(Ok((selected.clone(), page(&selected, vec![item(1)])))),
            )
            .unwrap()
            .unwrap();
        let session = s.get_session(e).unwrap().unwrap().id;
        let local = s
            .conn
            .lock()
            .unwrap()
            .query_row(
                "INSERT INTO turns (session_id,from_user_id,prompt,status,started_at)
                 VALUES (?1,100,'','running','2026-12-27T00:00:00Z') RETURNING id",
                [session],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        s.workflow_native_link_fresh(&first.id, local).unwrap();
        s.workflow_native_submitting(&first.id).unwrap();
        let physical = format!("claude-delivery:{local}");
        s.heartbeat_native_started(local, &physical).unwrap();
        s.heartbeat_native_terminal(local, &physical, terminal)
            .unwrap();
        // The close is settled by the ordinary status read.
        s.heartbeat_control(100, e, H::Status).unwrap();

        // A later batch attempts the next revision of the same source.
        let (revision, newer) = {
            let conn = s.conn.lock().unwrap();
            let mut p = load(&conn, 100, session).unwrap().unwrap();
            let envelope = &p.native_returns[0].envelope;
            let revision = envelope["revision"].as_str().unwrap().to_owned();
            let offers: Vec<Offer> = serde_json::from_value(envelope["offers"].clone()).unwrap();
            assert!(!offers.is_empty());
            for offer in &offers {
                assert_eq!(p.seen.get(&offer.key), Some(&offer.revision), "{terminal}");
                p.seen.insert(offer.key.clone(), "a newer revision".into());
            }
            save(&conn, &p).unwrap();
            (revision, p.seen)
        };
        s.heartbeat_reported(100, e, &first.native, &first.id, &revision, None)
            .unwrap();
        let conn = s.conn.lock().unwrap();
        let p = load(&conn, 100, session).unwrap().unwrap();
        assert_eq!(
            p.native_returns[0].reported_revision.as_ref(),
            Some(&revision)
        );
        assert_eq!(p.seen, newer, "{terminal}");
    }
}
