//! A topic whose turns keep failing must not fail silently. Consecutive failed
//! turns open one durable Alerts incident per episode (through the existing
//! goal-recovery outbox and adapter) and one visible notice for the paired
//! human in that topic, the general conversation included. A later completed
//! turn resolves the incident, with one short all-clear in the topic when the
//! notice was sent. Each message of the person that no turn took is told by its
//! own notice besides (`unsent_messages`, and the silence supervisor for a
//! topic's originals): the episode's notice stands for none of them. The guard
//! only observes settled turns: it starts, retries or replays no work.
use super::*;
use crate::config::GoalRecoveryAlerts;
use serde_json::{Value, json};

/// Failed turns in a row (with no completed turn between them) that open an episode.
pub(crate) const FAILURE_STREAK: usize = 3;
/// The streak must fall within this window and be recent when first observed.
pub(crate) const FAILURE_WINDOW_SECONDS: i64 = 3600;
/// Only recent turns are scanned for new episodes; open episodes are always checked.
const RECENT_TURNS: i64 = 4000;

/// A bounded, path- and text-free class for a worker outcome: its reason code
/// when it is a plain identifier, else its phase, else `unclassified`.
pub(super) fn reason_class(outcome: &Value) -> String {
    let plain = |v: &Value| {
        v.as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
            .map(str::to_owned)
    };
    plain(&outcome["reason"])
        .or_else(|| plain(&outcome["phase"]))
        .unwrap_or_else(|| "unclassified".into())
}

/// Keep the failure reason of a settled turn so an incident can name it.
pub(super) fn retain_failure_reason_on(
    conn: &Connection,
    local: i64,
    outcome: &Value,
) -> Result<()> {
    let reason = reason_class(outcome);
    if reason == "unclassified" {
        retain_missing_failure_evidence_on(conn, local)?;
    } else {
        conn.execute(
            "INSERT OR REPLACE INTO turn_failure_reasons(turn_id,reason) VALUES(?1,?2)",
            params![local, reason],
        )?;
    }
    Ok(())
}

pub(super) fn retain_missing_failure_evidence_on(conn: &Connection, local: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO turn_failure_reasons(turn_id,reason)
         SELECT id, CASE
             WHEN resident_attempt IS NOT NULL THEN 'resident_outcome_missing'
             WHEN native_thread_id IS NOT NULL THEN 'native_failure_receipt_missing'
             ELSE 'preparation_failure_receipt_missing'
         END FROM turns WHERE id=?1
         ON CONFLICT(turn_id) DO NOTHING",
        [local],
    )?;
    Ok(())
}

fn problem_code(reason: &str) -> &'static str {
    if reason.contains("quota") || reason.contains("limited") || reason.contains("exhausted") {
        "quota_exhausted"
    } else {
        "dispatch_unresolved"
    }
}

/// How the paired human is addressed in these notices.
pub(crate) struct NoticeVoice {
    pub(crate) spanish: bool,
    /// The general conversation: its notice does not suggest a fresh session,
    /// which would drop the daimon's main thread of work.
    pub(crate) general: Option<SessionKey>,
    /// A message of the general that Claude refused for its usage limit goes on
    /// by itself once after the reset.
    pub(crate) general_quota_resumes: bool,
    /// The general conversation is shown in its Telegram topic, so a message
    /// written in the app may be quoted there.
    pub(crate) general_projected: bool,
}

/// The one notice of a failure episode: what happened and what the human can
/// do. The cause is named only when it is known, in plain words; the internal
/// reason code stays in the incident. It never says whether a message will be
/// delivered again: what it says of the messages is true in every case.
fn notice_text(reason: &str, spanish: bool, general: bool) -> String {
    let why = super::silence::cause_words(reason, spanish)
        .map(|why| format!(" ({why})"))
        .unwrap_or_default();
    let way_out = match (general, spanish) {
        (true, true) => "Mientras tanto podés seguir en otro topic.",
        (true, false) => "Meanwhile you can go on in another topic.",
        (false, true) => {
            "Si no querés esperar, /new abre una sesión nueva en este topic; empieza sin lo hablado hasta ahora."
        }
        (false, false) => {
            "If you would rather not wait, /new opens a fresh session in this topic; it starts without what was said so far."
        }
    };
    if spanish {
        format!(
            "Esta sesión falló varias veces seguidas{why}. Tus mensajes quedan guardados; si cuando vuelva no ves respuesta al último, mandalo de nuevo. {way_out}"
        )
    } else {
        format!(
            "This session failed several times in a row{why}. Your messages are kept; if you see no answer to the last one when it is back, send it again. {way_out}"
        )
    }
}

/// The all-clear of an episode whose notice was sent.
fn resolved_text(spanish: bool) -> &'static str {
    if spanish {
        "Esta sesión ya volvió a responder."
    } else {
        "This session is answering again."
    }
}

fn parse(at: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|t| t.timestamp())
}

impl Store {
    pub(super) fn init_turn_failure_guard(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS turn_failure_reasons(
                   turn_id INTEGER PRIMARY KEY,reason TEXT NOT NULL);
                 CREATE TABLE IF NOT EXISTS turn_failure_incidents(
                   incident TEXT PRIMARY KEY,session_id INTEGER NOT NULL,human_id INTEGER NOT NULL,
                   first_turn INTEGER NOT NULL,last_turn INTEGER NOT NULL,reason TEXT NOT NULL,
                   opened_at INTEGER NOT NULL,resolved_at INTEGER);
                 -- The finished turns that say how a session does: a turn that
                 -- a person stopped neither failed nor answered, whichever way
                 -- it ended.
                 DROP VIEW IF EXISTS guarded_turns;
                 CREATE VIEW guarded_turns AS
                   SELECT id,session_id,from_user_id,status,completed_at FROM turns t
                   WHERE status IN ('completed','failed') AND NOT EXISTS(
                     SELECT 1 FROM bot_state b
                     WHERE b.key IN ('person_stopped_turn:'||t.id,'stopped_turn:'||t.id));
                 CREATE INDEX IF NOT EXISTS turn_failure_incidents_open
                   ON turn_failure_incidents(session_id) WHERE resolved_at IS NULL;",
        )?;
        super::unsent_messages::cutoff_on(&conn)?;
        Ok(())
    }

    /// Open, refresh or resolve failure episodes for the human's topics.
    /// Returns the topics that received a new visible notice or all-clear.
    pub(crate) fn turn_failure_guard_prepare(
        &self,
        human: i64,
        alerts: Option<&GoalRecoveryAlerts>,
        now: i64,
        voice: &NoticeVoice,
    ) -> Result<Vec<SessionKey>> {
        let alerts = alerts.filter(|a| a.human_id == human);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let sessions: Vec<i64> = {
            let mut q = tx.prepare(
                "SELECT session_id FROM turn_failure_incidents WHERE human_id=?1 AND resolved_at IS NULL
                 UNION
                 SELECT DISTINCT t.session_id FROM guarded_turns t JOIN sessions s ON s.id=t.session_id
                 WHERE t.id>=(SELECT COALESCE(MAX(id),0)-?2 FROM turns)
                   AND t.status='failed' AND s.creator_user_id=?1 AND t.from_user_id=?1",
            )?;
            q.query_map(params![human, RECENT_TURNS], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut noticed = Vec::new();
        for session in sessions {
            let open: Option<(String, i64, i64, String)> = tx
                .query_row(
                    "SELECT incident,first_turn,opened_at,reason FROM turn_failure_incidents
                     WHERE session_id=?1 AND human_id=?2 AND resolved_at IS NULL",
                    params![session, human],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            if let Some((incident, first, opened, reason)) = open {
                // The session answers again only if its latest finished turn
                // completed: one that failed after a completed turn between
                // two looks is the same episode.
                let answered: Option<i64> = tx
                    .query_row(
                        "SELECT t.id FROM guarded_turns t WHERE t.id>=?2 AND t.status='completed'
                           AND t.id=(SELECT MAX(n.id) FROM guarded_turns n WHERE n.session_id=?1)",
                        params![session, first],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(answered) = answered {
                    tx.execute(
                        "UPDATE turn_failure_incidents SET resolved_at=?2 WHERE incident=?1",
                        params![incident, now],
                    )?;
                    if let Some(settings) = alerts {
                        let mut payload = open_payload(settings, &incident, &reason, opened, now);
                        payload["revision"] = json!(2);
                        payload["processing_state"] = json!("resolved");
                        payload["summary"] = json!(
                            "A later turn in the Gateway topic completed; the run of failed turns has ended."
                        );
                        payload["action"] =
                            json!("No action is needed. This notice started no work.");
                        insert_outbox(&tx, settings, &incident, &payload)?;
                    }
                    // The all-clear answers a notice the human saw: written
                    // only after one, on the turn that completed. The
                    // publication scope checks both again when it is sent.
                    let cleared = tx.execute(
                        "INSERT OR IGNORE INTO topic_publications
                           (local_turn,session_id,human_id,kind,source,body,phase,instance_id)
                         SELECT t.id,t.session_id,?3,'turn_failure_notice',?4||':resolved',?5,'ready',''
                         FROM turns t WHERE t.id=?2 AND t.session_id=?1 AND t.from_user_id=?3
                           AND EXISTS(SELECT 1 FROM topic_publications p
                             WHERE p.kind='turn_failure_notice' AND p.source=?4 AND p.session_id=?1
                               AND p.phase IN ('publishing','sent'))",
                        params![
                            session,
                            answered,
                            human,
                            incident,
                            resolved_text(voice.spanish)
                        ],
                    )?;
                    if cleared > 0 {
                        noticed.push(session_key(&tx, session)?);
                    }
                } else {
                    // Refresh the retained episode locally; Alerts keeps one open revision.
                    tx.execute(
                        "UPDATE turn_failure_incidents SET
                           last_turn=COALESCE((SELECT MAX(id) FROM guarded_turns WHERE session_id=?2 AND status='failed'),last_turn),
                           reason=COALESCE((SELECT r.reason FROM guarded_turns t JOIN turn_failure_reasons r ON r.turn_id=t.id
                             WHERE t.session_id=?2 AND t.status='failed' ORDER BY t.id DESC LIMIT 1),reason)
                         WHERE incident=?1",
                        params![incident, session],
                    )?;
                }
                continue;
            }
            let latest: Vec<(i64, String, Option<String>, Option<String>)> = {
                let mut q = tx.prepare(
                    "SELECT t.id,t.status,t.completed_at,r.reason FROM guarded_turns t
                     LEFT JOIN turn_failure_reasons r ON r.turn_id=t.id
                     WHERE t.session_id=?1
                     ORDER BY t.id DESC LIMIT ?2",
                )?;
                q.query_map(params![session, FAILURE_STREAK as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<rusqlite::Result<_>>()?
            };
            if latest.len() < FAILURE_STREAK
                || latest.iter().any(|(_, status, _, _)| status != "failed")
            {
                continue;
            }
            let (Some(newest), Some(oldest)) = (
                latest[0].2.as_deref().and_then(parse),
                latest[FAILURE_STREAK - 1].2.as_deref().and_then(parse),
            ) else {
                continue;
            };
            if now - newest > FAILURE_WINDOW_SECONDS || newest - oldest > FAILURE_WINDOW_SECONDS {
                continue;
            }
            let first = latest[FAILURE_STREAK - 1].0;
            let last = latest[0].0;
            let reason = latest[0].3.clone().unwrap_or_else(|| "unclassified".into());
            let incident = format!("turn-failures-{session}-{first}");
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO turn_failure_incidents
                   (incident,session_id,human_id,first_turn,last_turn,reason,opened_at,resolved_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,NULL)",
                params![incident, session, human, first, last, reason, oldest],
            )?;
            if inserted == 0 {
                continue;
            }
            if let Some(settings) = alerts {
                let payload = open_payload(settings, &incident, &reason, oldest, now);
                insert_outbox(&tx, settings, &incident, &payload)?;
            }
            // One notice per episode, anchored to the newest failed turn.
            let key = session_key(&tx, session)?;
            let notice = tx.execute(
                "INSERT OR IGNORE INTO topic_publications
                   (local_turn,session_id,human_id,kind,source,body,phase,instance_id)
                 SELECT t.id,s.id,?3,'turn_failure_notice',?4,?5,'ready',''
                 FROM turns t JOIN sessions s ON s.id=t.session_id
                 JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
                 WHERE t.id=?1 AND s.id=?2 AND s.creator_user_id=?3 AND t.from_user_id=?3",
                params![
                    last,
                    session,
                    human,
                    incident,
                    notice_text(&reason, voice.spanish, voice.general == Some(key))
                ],
            )?;
            if notice > 0 {
                noticed.push(key);
            }
        }
        for key in super::unsent_messages::tell_on(&tx, human, now, voice, &self.instance_id)? {
            if !noticed.contains(&key) {
                noticed.push(key);
            }
        }
        // Reasons only matter for recent turns.
        tx.execute(
            "DELETE FROM turn_failure_reasons WHERE turn_id<(SELECT COALESCE(MAX(id),0)-?1 FROM turns)",
            [RECENT_TURNS],
        )?;
        tx.commit()?;
        Ok(noticed)
    }
}

pub(super) fn session_key(conn: &Connection, session: i64) -> Result<SessionKey> {
    let (chat, thread): (i64, i64) = conn.query_row(
        "SELECT chat_id,thread_id FROM sessions WHERE id=?1",
        [session],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(SessionKey::new(chat, Some(thread)))
}

fn open_payload(
    settings: &GoalRecoveryAlerts,
    incident: &str,
    reason: &str,
    source: i64,
    now: i64,
) -> Value {
    json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
        "incident_id":incident,"operation_id":incident,"revision":1,
        "receiving_scope":settings.receiving_scope,"phase":"topic_turns",
        "resource_ref":settings.resource_ref,"severity":"error","problem_code":problem_code(reason),
        "summary":format!("Turns in one Gateway topic keep failing ({FAILURE_STREAK} or more in a row, no completed turn between them). Reason class: {reason}. The paired human was told in that topic."),
        "action":"Inspect the topic's worker outcome and the queued originals. The human's messages are retained; this notice starts no work.",
        "source_at":source,"updated_at":now,"processing_state":"open","work_preserved":true})
}

fn insert_outbox(
    conn: &Connection,
    settings: &GoalRecoveryAlerts,
    incident: &str,
    payload: &Value,
) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,?3,?4,NULL)",
        params![
            settings.producer_id,
            incident,
            payload["revision"].as_i64(),
            payload.to_string()
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> GoalRecoveryAlerts {
        GoalRecoveryAlerts {
            command: vec!["synthetic-adapter".into()],
            human_id: 100,
            producer_id: "test-gateway".into(),
            receiving_scope: "fictional-human".into(),
            resource_ref: "fictional-topics".into(),
            after_seconds: 600,
        }
    }

    fn voice() -> NoticeVoice {
        NoticeVoice {
            spanish: true,
            general: None,
            general_quota_resumes: false,
            general_projected: false,
        }
    }

    fn fixture() -> (tempfile::NamedTempFile, Store, i64) {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let session = store
            .ensure_session(
                SessionKey::new(100, Some(7)),
                100,
                &super::super::tests::defaults(),
            )
            .unwrap();
        (file, store, session.id)
    }

    fn start(store: &Store, session: i64) -> i64 {
        let request = TurnRequest {
            session_key: SessionKey::new(100, Some(7)),
            from_user_id: 100,
            prompt: "synthetic".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        store.record_turn_started(session, &request).unwrap()
    }

    fn turn(store: &Store, session: i64, status: &str, reason: Option<&str>) -> i64 {
        let id = start(store, session);
        finish(store, id, status, reason);
        id
    }

    fn finish(store: &Store, id: i64, status: &str, reason: Option<&str>) {
        store.record_turn_finished(id, status, None).unwrap();
        if let Some(reason) = reason {
            let conn = store.conn.lock().unwrap();
            retain_failure_reason_on(&conn, id, &json!({"phase":"not_submitted","reason":reason}))
                .unwrap();
        }
    }

    fn count(store: &Store, sql: &str) -> i64 {
        store
            .conn
            .lock()
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn reason_class_keeps_only_plain_codes() {
        assert_eq!(
            reason_class(
                &json!({"phase":"not_submitted","reason":"console_native_continued_after_quota"})
            ),
            "console_native_continued_after_quota"
        );
        assert_eq!(
            reason_class(&json!({"phase":"not_submitted","reason":"/private/path failed"})),
            "not_submitted"
        );
        assert_eq!(reason_class(&Value::Null), "unclassified");
    }

    #[test]
    fn failed_turn_keeps_the_missing_evidence_stage_or_a_specific_reason() {
        let (_file, store, session) = fixture();
        for (native, resident, expected) in [
            (None, None, "preparation_failure_receipt_missing"),
            (Some("native"), None, "native_failure_receipt_missing"),
            (Some("native"), Some("attempt"), "resident_outcome_missing"),
        ] {
            let local = turn(&store, session, "running", None);
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE turns SET native_thread_id=?2,resident_attempt=?3 WHERE id=?1",
                    params![local, native, resident],
                )
                .unwrap();
            store.record_turn_finished(local, "failed", None).unwrap();
            let reason = || {
                store
                    .conn
                    .lock()
                    .unwrap()
                    .query_row(
                        "SELECT reason FROM turn_failure_reasons WHERE turn_id=?1",
                        [local],
                        |row| row.get::<_, String>(0),
                    )
                    .unwrap()
            };
            assert_eq!(reason(), expected);
            retain_failure_reason_on(
                &store.conn.lock().unwrap(),
                local,
                &json!({"reason":"console_exited"}),
            )
            .unwrap();
            store.record_turn_finished(local, "failed", None).unwrap();
            assert_eq!(reason(), "console_exited");
        }
    }

    #[test]
    fn failing_topic_opens_one_incident_and_one_notice_until_a_turn_completes() {
        let (_file, store, session) = fixture();
        let alerts = settings();
        let now = Utc::now().timestamp();
        let reason = "console_native_continued_after_quota";
        turn(&store, session, "completed", None);
        turn(&store, session, "failed", Some(reason));
        turn(&store, session, "failed", Some(reason));
        assert!(
            store
                .turn_failure_guard_prepare(100, Some(&alerts), now, &voice())
                .unwrap()
                .is_empty(),
            "Two failures do not open an episode"
        );
        turn(&store, session, "failed", Some(reason));
        let noticed = store
            .turn_failure_guard_prepare(100, Some(&alerts), now, &voice())
            .unwrap();
        assert_eq!(noticed, vec![SessionKey::new(100, Some(7))]);
        for _ in 0..3 {
            turn(&store, session, "failed", Some(reason));
            assert!(
                store
                    .turn_failure_guard_prepare(100, Some(&alerts), now, &voice())
                    .unwrap()
                    .is_empty(),
                "Retries must not repeat the notice"
            );
        }
        let due = store.goal_recovery_alerts_due(&alerts).unwrap();
        assert_eq!(due.len(), 1);
        let open = &due[0];
        assert_eq!(open["revision"], 1);
        assert_eq!(open["phase"], "topic_turns");
        assert_eq!(open["problem_code"], "quota_exhausted");
        assert!(open["summary"].as_str().unwrap().contains(reason));
        assert!(open["summary"].as_str().unwrap().chars().count() <= 280);
        assert!(!open.to_string().contains("synthetic"), "No message text");
        let body: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT body FROM topic_publications WHERE kind='turn_failure_notice'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(body, notice_text(reason, true, false));
        assert!(!body.contains(reason), "No internal reason code: {body}");
        assert!(!body.contains("incidente"), "No internal jargon: {body}");
        let receipt = json!({"schema":"daimon-alerts/v1","producer_id":alerts.producer_id,
            "incident_id":open["incident_id"],"revision":1});
        store.goal_recovery_alert_accepted(open, &receipt).unwrap();

        turn(&store, session, "completed", None);
        store
            .turn_failure_guard_prepare(100, Some(&alerts), now, &voice())
            .unwrap();
        let resolved = store.goal_recovery_alerts_due(&alerts).unwrap().remove(0);
        assert_eq!(resolved["revision"], 2);
        assert_eq!(resolved["processing_state"], "resolved");
        for field in [
            "incident_id",
            "source_at",
            "phase",
            "resource_ref",
            "producer_id",
        ] {
            assert_eq!(
                resolved[field], open[field],
                "Immutable provenance: {field}"
            );
        }
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM turn_failure_incidents WHERE resolved_at IS NULL"
            ),
            0
        );

        // A later run of failures is a new episode with its own notice.
        for _ in 0..3 {
            turn(&store, session, "failed", None);
        }
        assert_eq!(
            store
                .turn_failure_guard_prepare(100, Some(&alerts), now, &voice())
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM topic_publications WHERE kind='turn_failure_notice'"
            ),
            2
        );
        let last: String = store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT reason FROM turn_failure_incidents WHERE resolved_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(last, "preparation_failure_receipt_missing");
    }

    #[test]
    fn stale_or_spread_failures_open_nothing_and_alerts_are_optional() {
        let (_file, store, session) = fixture();
        let now = Utc::now().timestamp();
        for _ in 0..3 {
            turn(&store, session, "failed", Some("console_writer_busy"));
        }
        assert!(
            store
                .turn_failure_guard_prepare(100, None, now + FAILURE_WINDOW_SECONDS + 60, &voice())
                .unwrap()
                .is_empty(),
            "An old streak is not announced as current"
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET completed_at=?1 WHERE id=(SELECT MIN(id) FROM turns)",
                [
                    chrono::DateTime::from_timestamp(now - 2 * FAILURE_WINDOW_SECONDS, 0)
                        .unwrap()
                        .to_rfc3339(),
                ],
            )
            .unwrap();
        assert!(
            store
                .turn_failure_guard_prepare(100, None, now, &voice())
                .unwrap()
                .is_empty(),
            "Failures spread beyond the window are not one streak"
        );
        turn(&store, session, "failed", Some("console_writer_busy"));
        assert_eq!(
            store
                .turn_failure_guard_prepare(100, None, now, &voice())
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            count(&store, "SELECT COUNT(*) FROM goal_recovery_alert_outbox"),
            0,
            "No Alerts projection without configured Alerts"
        );
        let body: String = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT body FROM topic_publications", [], |r| r.get(0))
            .unwrap();
        assert_eq!(body, notice_text("console_writer_busy", true, false));
        assert_eq!(
            count(&store, "SELECT COUNT(*) FROM incoming_updates"),
            0,
            "The guard starts no work"
        );
        // Another human's topics are not observed.
        assert!(
            store
                .turn_failure_guard_prepare(200, None, now, &voice())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn notice_is_claimed_directly_while_open_and_retired_after_resolution() {
        let (_file, store, session) = fixture();
        let key = SessionKey::new(100, Some(7));
        let now = Utc::now().timestamp();
        for _ in 0..3 {
            turn(&store, session, "failed", Some("console_writer_busy"));
        }
        store
            .turn_failure_guard_prepare(100, None, now, &voice())
            .unwrap();
        let claimed = store.topic_publication_claim(key, 100).unwrap().unwrap();
        assert_eq!(claimed.kind, "turn_failure_notice");
        assert!(
            claimed.direct,
            "Sent to the topic without a projection opt-in"
        );
        store.topic_publication_finish(claimed.id).unwrap();

        for _ in 0..3 {
            turn(&store, session, "failed", None);
        }
        // Still the same open episode: no second notice.
        store
            .turn_failure_guard_prepare(100, None, now, &voice())
            .unwrap();
        assert!(store.topic_publication_claim(key, 100).unwrap().is_none());

        turn(&store, session, "completed", None);
        store
            .turn_failure_guard_prepare(100, None, now, &voice())
            .unwrap();
        assert_eq!(publish(&store, key).unwrap(), resolved_text(true));
        for _ in 0..3 {
            turn(&store, session, "failed", None);
        }
        store
            .turn_failure_guard_prepare(100, None, now, &voice())
            .unwrap();
        turn(&store, session, "completed", None);
        store
            .turn_failure_guard_prepare(100, None, now, &voice())
            .unwrap();
        assert!(
            store.topic_publication_claim(key, 100).unwrap().is_none(),
            "An unsent notice of a resolved episode is retired"
        );
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM topic_publications WHERE source LIKE '%:resolved'"
            ),
            1,
            "Only the episode whose notice was sent has an all-clear"
        );
    }

    /// Claims, sends and finishes the next publication as the journal does.
    fn publish(store: &Store, key: SessionKey) -> Option<String> {
        let claimed = store.topic_publication_claim(key, 100).unwrap()?;
        assert_eq!(claimed.kind, "turn_failure_notice");
        assert!(claimed.direct);
        let parts = store
            .topic_publication_parts(claimed.id, std::slice::from_ref(&claimed.body))
            .unwrap();
        assert_eq!(parts.len(), 1);
        assert!(store.topic_publication_reserve(claimed.id, 0).unwrap());
        store
            .topic_publication_receipt(claimed.id, 0, Some(claimed.id), false)
            .unwrap();
        store.topic_publication_finish(claimed.id).unwrap();
        Some(claimed.body)
    }

    #[test]
    fn a_console_that_cannot_start_is_told_once_in_its_thread_and_cleared_once() {
        for spanish in [true, false] {
            for general in [false, true] {
                let (_file, store, session) = fixture();
                let key = SessionKey::new(100, Some(7));
                let voice = NoticeVoice {
                    spanish,
                    general: general.then_some(key),
                    general_quota_resumes: false,
                    general_projected: false,
                };
                let now = Utc::now().timestamp();
                let observe = || {
                    store
                        .turn_failure_guard_prepare(100, None, now, &voice)
                        .unwrap()
                };
                for _ in 0..3 {
                    turn(&store, session, "failed", Some("console_unit_start_failed"));
                }
                assert_eq!(observe(), vec![key]);
                let body = publish(&store, key).unwrap();
                let (cause, advice) = if spanish {
                    ("la consola de Claude no pudo arrancar", "mandalo de nuevo")
                } else {
                    ("the Claude console could not start", "send it again")
                };
                assert!(body.contains(cause) && body.contains(advice), "{body}");
                assert_eq!(body.contains("/new"), !general, "{body}");
                assert!(
                    !body.contains("entreg") && !body.contains("deliver"),
                    "{body}"
                );
                assert!(!body.contains("console_unit") && !body.contains("synthetic"));
                for _ in 0..138 {
                    turn(&store, session, "failed", Some("console_unit_start_failed"));
                }
                assert!(observe().is_empty());
                assert_eq!(publish(&store, key), None, "One notice while it fails");

                turn(&store, session, "completed", None);
                assert_eq!(observe(), vec![key]);
                assert_eq!(publish(&store, key).unwrap(), resolved_text(spanish));
                turn(&store, session, "completed", None);
                assert!(observe().is_empty());
                assert_eq!(publish(&store, key), None, "One all-clear");
                assert_eq!(count(&store, "SELECT COUNT(*) FROM incoming_updates"), 0);
                assert_eq!(
                    count(&store, "SELECT COUNT(*) FROM interaction_instructions"),
                    0,
                    "Nothing is started or retried"
                );
            }
        }
    }

    #[test]
    fn an_all_clear_needs_a_sent_notice_and_a_session_that_still_answers() {
        let key = SessionKey::new(100, Some(7));
        let now = Utc::now().timestamp();
        // The notice's delivery is uncertain when the episode ends, or the
        // session fails again before its all-clear leaves.
        for fails_again in [false, true] {
            let (_file, store, session) = fixture();
            let observe = || {
                store
                    .turn_failure_guard_prepare(100, None, now, &voice())
                    .unwrap()
            };
            for _ in 0..3 {
                turn(&store, session, "failed", None);
            }
            observe();
            if fails_again {
                publish(&store, key).unwrap();
            } else {
                store.topic_publication_claim(key, 100).unwrap().unwrap();
            }
            turn(&store, session, "completed", None);
            assert_eq!(observe(), vec![key]);
            if fails_again {
                for _ in 0..3 {
                    turn(&store, session, "failed", None);
                }
                assert_eq!(observe(), vec![key]);
                assert_eq!(publish(&store, key).unwrap(), notice_text("", true, false));
            } else {
                store
                    .conn
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE topic_publications SET phase='uncertain' WHERE phase='publishing'",
                        [],
                    )
                    .unwrap();
            }
            assert_eq!(publish(&store, key), None);
            assert_eq!(
                count(
                    &store,
                    "SELECT COUNT(*) FROM topic_publications WHERE source LIKE '%:resolved' AND phase='retired'"
                ),
                1
            );
        }
    }

    #[test]
    fn failures_after_a_completed_turn_are_the_same_episode_and_clear_nothing() {
        let key = SessionKey::new(100, Some(7));
        let now = Utc::now().timestamp();
        let observe = |store: &Store| {
            store
                .turn_failure_guard_prepare(100, None, now, &voice())
                .unwrap()
        };
        let fail = |store: &Store, session: i64, times: usize| {
            for _ in 0..times {
                turn(store, session, "failed", None);
            }
        };
        for later in [1, 3] {
            // Completed and failing again before the guard looks.
            let (_file, store, session) = fixture();
            fail(&store, session, 3);
            observe(&store);
            publish(&store, key).unwrap();
            turn(&store, session, "completed", None);
            fail(&store, session, later);
            assert!(observe(&store).is_empty());
            assert_eq!(publish(&store, key), None, "It is failing again");
            turn(&store, session, "completed", None);
            assert_eq!(observe(&store), vec![key]);
            assert_eq!(publish(&store, key).unwrap(), resolved_text(true));

            // Failing again after the guard looked, before the claim or
            // between the claim and the send.
            for claimed in [false, true] {
                let (_file, store, session) = fixture();
                fail(&store, session, 3);
                observe(&store);
                publish(&store, key).unwrap();
                turn(&store, session, "completed", None);
                assert_eq!(observe(&store), vec![key]);
                let claim = claimed.then(|| {
                    let claim = store.topic_publication_claim(key, 100).unwrap().unwrap();
                    store
                        .topic_publication_parts(claim.id, std::slice::from_ref(&claim.body))
                        .unwrap();
                    claim.id
                });
                fail(&store, session, later);
                match claim {
                    Some(id) => assert!(!store.topic_publication_reserve(id, 0).unwrap()),
                    None => assert_eq!(publish(&store, key), None),
                }
            }
        }
    }

    #[test]
    fn a_turn_the_person_stopped_neither_opens_ends_nor_lengthens_an_episode() {
        let key = SessionKey::new(100, Some(7));
        let now = Utc::now().timestamp();
        // However the harness reports the end of the stopped turn.
        for (coordinated, ended) in [
            (false, "failed"),
            (true, "failed"),
            (false, "completed"),
            (true, "completed"),
        ] {
            let (_file, store, session) = fixture();
            let observe = || {
                store
                    .turn_failure_guard_prepare(100, None, now, &voice())
                    .unwrap()
            };
            let stop = || {
                let turn = start(&store, session);
                if coordinated {
                    store
                        .save_bot_state(&format!("stopped_turn:{turn}"), "operation")
                        .unwrap();
                } else {
                    store.mark_person_stopped(turn).unwrap();
                }
                let reason = (ended == "failed").then_some("interrupted");
                finish(&store, turn, ended, reason);
            };
            let fail = || turn(&store, session, "failed", Some("console_exited"));
            let episodes = |filter: &str| {
                count(
                    &store,
                    &format!("SELECT COUNT(*) FROM turn_failure_incidents WHERE {filter}"),
                )
            };
            for _ in 0..3 {
                stop();
                assert!(observe().is_empty());
            }
            assert_eq!(episodes("1"), 0, "Three stops are no episode");

            // Between failures it does not count for the three, nor break them.
            fail();
            stop();
            fail();
            stop();
            assert!(observe().is_empty(), "Two failures are not three");
            let last = fail();
            assert_eq!(observe(), vec![key]);
            assert!(publish(&store, key).unwrap().contains("se cerró"));

            // In an open episode it is neither its end nor its last failure.
            stop();
            assert!(observe().is_empty());
            assert_eq!(
                episodes(&format!(
                    "resolved_at IS NULL AND last_turn={last} AND reason='console_exited'"
                )),
                1
            );

            // After an answer it does not hold the end back.
            turn(&store, session, "completed", None);
            stop();
            assert_eq!(observe(), vec![key]);
            stop();
            assert_eq!(publish(&store, key).unwrap(), resolved_text(true));

            // An all-clear overtaken by a failure stays unsent, though a
            // stopped turn is the last to finish.
            for _ in 0..3 {
                fail();
            }
            assert_eq!(observe(), vec![key]);
            publish(&store, key).unwrap();
            turn(&store, session, "completed", None);
            assert_eq!(observe(), vec![key]);
            fail();
            stop();
            assert_eq!(publish(&store, key), None);
        }
    }

    #[test]
    fn a_stop_ordered_after_a_turn_ended_does_not_hide_its_result() {
        let now = Utc::now().timestamp();
        let (_file, store, session) = fixture();
        for _ in 0..3 {
            let ended = turn(&store, session, "failed", Some("console_exited"));
            store.mark_person_stopped(ended).unwrap();
        }
        let key = SessionKey::new(100, Some(7));
        assert_eq!(
            store
                .turn_failure_guard_prepare(100, None, now, &voice())
                .unwrap(),
            vec![key]
        );
    }

    /// Every failure class a worker or the Gateway can report, with the words
    /// the notice uses (docs/silence-supervision.md has the same table).
    #[test]
    fn each_reason_has_its_words_or_none() {
        for (words, reasons) in [
            (
                Some("la consola de Claude no pudo arrancar"),
                &["console_unit_start_failed", "console_start_failed"][..],
            ),
            (
                Some("la consola de Claude se cerró mientras trabajaba"),
                &["console_exited"],
            ),
            (
                Some("la consola de Claude quedó esperando una confirmación"),
                &[
                    "console_permission_waiting",
                    "console_dialog_waiting",
                    "console_quota_menu",
                ],
            ),
            (
                Some("la sesión siguió trabajando por su cuenta después del límite de uso"),
                &[
                    "console_native_continued_after_quota",
                    "console_native_active_after_quota",
                ],
            ),
            (
                Some("se agotó el límite de uso de la cuenta"),
                &["quota_exhausted", "native_rate_limit"],
            ),
            (
                Some("la consola estaba ocupada con otro trabajo"),
                &["console_writer_busy", "console_workspace_busy"],
            ),
            (
                Some("la sesión no estaba disponible"),
                &[
                    "topic_native_session_unavailable",
                    "claude_resume_session_missing",
                ],
            ),
            (
                Some("falló el acceso a la cuenta"),
                &[
                    "claude_api_auth_unverified",
                    "claude_subscription_auth_unverified",
                    "muse_subscription_credential_required",
                    "login_missing",
                ],
            ),
            (
                None,
                &[
                    "interrupted",
                    "uncertain",
                    "not_submitted",
                    "subscription_limited",
                    "unclassified",
                    "console_turn_deadline",
                    "console_original_write_unconfirmed",
                    "console_native_acceptance_unconfirmed",
                    "console_correction_terminal_unconfirmed",
                    "console_interrupted_with_corrections",
                    "console_draft_not_submitted",
                    "console_workspace_mismatch",
                    "console_subscription_unverified",
                    "gateway_submission_not_recorded",
                    "claude_pinned_subscription_unavailable",
                    "claude_subscription_pool_unavailable",
                    "claude_workspace_relocation_conflict",
                    "claude_goal_control_unavailable",
                    "native_result_unconfirmed",
                    "resident_outcome_missing",
                    "native_failure_receipt_missing",
                    "preparation_failure_receipt_missing",
                ],
            ),
        ] {
            for reason in reasons {
                assert_eq!(
                    super::super::silence::cause_words(reason, true),
                    words,
                    "{reason}"
                );
            }
        }
    }
}
