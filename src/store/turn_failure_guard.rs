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
        for key in super::unsent_messages::tell_on(&tx, human, voice)? {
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

    /// Every failure class a worker or the Gateway can report, with the words
    /// the notice uses.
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
