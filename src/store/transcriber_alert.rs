//! The command that writes voice messages down cannot begin on this host
//! (#2199): every later clip fails the same way, so it is one incident for all
//! of them, in the outbox of the Gateway's alerts, open until a clip is written
//! down again. What was told is only there: it needs no table of its own.
use super::*;
use crate::config::GoalRecoveryAlerts;
use serde_json::{Value, json};

const PHASE: &str = "voice_transcription";

impl Store {
    /// `since`: when it was first seen broken (ms). `None`: it works.
    pub(crate) fn transcriber_alert(
        &self,
        since: Option<u64>,
        settings: &GoalRecoveryAlerts,
        now: i64,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let open: Option<String> = tx
            .query_row(
                "SELECT payload FROM goal_recovery_alert_outbox a
                 WHERE producer=?1 AND revision=1 AND json_extract(payload,'$.phase')=?2
                   AND NOT EXISTS(SELECT 1 FROM goal_recovery_alert_outbox b
                     WHERE b.producer=a.producer AND b.incident=a.incident AND b.revision=2)",
                params![settings.producer_id, PHASE],
                |r| r.get(0),
            )
            .optional()?;
        let payload = match (open, since) {
            (None, Some(since)) => {
                let incident = format!("voice-transcription-{since}");
                let at = i64::try_from(since / 1000)?;
                json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
                    "incident_id":incident,"operation_id":incident,"revision":1,
                    "receiving_scope":settings.receiving_scope,"phase":PHASE,
                    "resource_ref":settings.resource_ref,"severity":"error",
                    "problem_code":"service_unavailable",
                    "summary":"The command that writes voice messages down cannot begin on this host: a module, a program or its binding is missing. Every voice message fails the same way until it is repaired.",
                    "action":"Run scripts/voice_check.py with the installed configuration and repair what it names. The sound of the messages is kept; whoever sent one that failed can ask for it again.",
                    "source_at":at,"updated_at":now,"processing_state":"open","work_preserved":true})
            }
            (Some(open), None) => {
                let mut payload: Value = serde_json::from_str(&open)?;
                payload["revision"] = json!(2);
                payload["processing_state"] = json!("resolved");
                payload["updated_at"] = json!(now);
                payload["summary"] = json!("A voice message was written down again.");
                payload["action"] = json!(
                    "No action is needed. Messages that failed before are not tried again by this notice."
                );
                payload
            }
            _ => return Ok(()),
        };
        tx.execute(
            "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,?3,?4,NULL)",
            params![
                settings.producer_id,
                payload["incident_id"].as_str(),
                payload["revision"].as_i64(),
                payload.to_string()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }
}
