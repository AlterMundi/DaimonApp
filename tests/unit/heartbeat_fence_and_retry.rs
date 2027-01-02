//! #2052 comments:
//! - A: local fences (uncertain general delivery, unresolved execution) do not
//!   spend a heartbeat batch's attempts; a proven-unsent batch is re-admitted
//!   by itself once the fence clears, until it is out of attempts and its lane
//!   retires it, and a batch that may have reached the model is never sent again.
//! - B: owner retry (`heartbeat renew-window`) works in continuous mode and
//!   `general_delivery_capture` accepts attempt >= 4 for a Claude-served general.
//! - D: `heartbeat_reported` closes an `attention_failed` or
//!   `attention_interrupted` batch that reached the model at its exact revision,
//!   and a late one never moves the source cursors back.
use super::inbox_tests::{exhausted_messaging_batch, setup};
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

#[test]
fn proven_unsent_batch_readmits_by_itself_until_its_lane_retires_it() {
    let (_f, s, e, source) = setup();
    let original = exhausted_messaging_batch(&s, e, &source);
    let session = s.get_session(e).unwrap().unwrap().id;
    let set = |attempts, phase: &str, retry| {
        let conn = s.conn.lock().unwrap();
        let mut p = load(&conn, 100, session).unwrap().unwrap();
        let r = &mut p.native_returns[0];
        (r.attempts, r.retry_after) = (attempts, retry);
        r.phase = phase.into();
        save(&conn, &p).unwrap();
    };
    let retry_after = || {
        let conn = s.conn.lock().unwrap();
        load(&conn, 100, session).unwrap().unwrap().native_returns[0].retry_after
    };
    let recover = || s.heartbeat_returns_recover_unsent(100, e).unwrap();

    // Nobody armed its retry: it arms itself, and waits for it.
    for (attempts, seconds) in [(0, 2), (1, 2), (2, 5)] {
        set(attempts, "retained_unsent", None);
        let now = Utc::now().timestamp();
        assert!(recover().is_empty());
        let at = retry_after().expect("armed");
        assert!((now + seconds..=now + seconds + 2).contains(&at));
        assert!(recover().is_empty(), "not before its time");
        set(attempts, "retained_unsent", Some(0));
        let admitted = recover();
        assert_eq!(admitted.len(), 1);
        assert_eq!(admitted[0].id, original.id);
        assert_eq!(admitted[0].attempts, attempts + 1);
    }

    // Out of attempts it is not tried again, whatever its retry says. Its lane
    // retires it ten minutes after it was made, and that offers its sources.
    set(3, "retained_unsent", Some(0));
    assert!(recover().is_empty());
    let made = uuid_ms(&original.id).unwrap();
    s.heartbeat_lane_recover(100, e, Some(&source), made + 9 * 60_000)
        .unwrap();
    assert_eq!(
        s.heartbeat_control(100, e, H::Status).unwrap()["producer"]["pending"],
        true
    );
    s.heartbeat_lane_recover(100, e, Some(&source), made + 11 * 60_000)
        .unwrap();
    let status = s.heartbeat_control(100, e, H::Status).unwrap();
    assert_eq!(status["producer"]["pending"], false);
    assert_eq!(status["producer"]["unoffered_inbox"], true);
    assert!(recover().is_empty());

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
