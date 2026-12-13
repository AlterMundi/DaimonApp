//! An invalid standing identity is loud (#1602, 2026-12-13: an oversize
//! identity refused every turn of every daimon for 40 minutes and nobody was
//! told). One incident per distinct invalid revision: one Alerts incident for
//! the human (open, then resolved) and one notice to the daimon's general per
//! stage. This journal only decides who is told and when; serving the last
//! valid revision is `identity_prompt`'s.
use super::*;
use crate::config::GoalRecoveryAlerts;
use crate::identity_prompt::IdentityFault;
use serde_json::{Value, json};

/// One notice to the general that has not been delivered yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdentityAlert {
    pub incident: String,
    pub stage: TopicAlertStage,
    pub reason: String,
    pub fallback: bool,
}

const HOW_TO_FIX: &str = "Fix the identity file and write it with \
`daimon-gateway --identity-write CONFIG CANDIDATE` (check first with \
`--identity-check`); the writer refuses an invalid text.";

fn summary(reason: &str, fallback: bool) -> String {
    let served = if fallback {
        "Every daimon keeps running on the last valid revision until it is fixed."
    } else {
        "No valid earlier revision is kept, so turns that need the identity are retained, not sent, until it is fixed."
    };
    format!("The standing identity file is invalid: {reason}. {served}")
        .chars()
        .take(1500)
        .collect()
}

impl Store {
    pub(super) fn init_identity_alerts(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS standing_identity_alerts(
                 incident TEXT PRIMARY KEY,reason TEXT NOT NULL,fallback INTEGER NOT NULL,
                 opened_at INTEGER NOT NULL,resolved_at INTEGER,
                 general_open INTEGER NOT NULL DEFAULT 0,
                 general_resolved INTEGER NOT NULL DEFAULT 0);",
            )?;
        Ok(())
    }

    /// Record what a probe of the identity found: open an incident for a new
    /// invalid revision, resolve every other open one, and queue the human's
    /// Alerts incident when Alerts is configured. Returns the notices the
    /// general still needs.
    pub(crate) fn identity_alerts_observe(
        &self,
        fault: Option<&IdentityFault>,
        alerts: Option<&GoalRecoveryAlerts>,
        now: i64,
    ) -> Result<Vec<IdentityAlert>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let current = fault.map(IdentityFault::incident);
        if let Some(fault) = fault {
            let incident = fault.incident();
            let fallback = fault.last_valid_sha256.is_some();
            tx.execute(
                "INSERT INTO standing_identity_alerts(incident,reason,fallback,opened_at) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(incident) DO UPDATE SET resolved_at=NULL,general_resolved=0
                 WHERE resolved_at IS NOT NULL",
                params![incident, fault.reason, fallback, now],
            )?;
            if let Some(settings) = alerts {
                let payload = json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
                    "incident_id":incident,"operation_id":incident,"revision":1,
                    "receiving_scope":settings.receiving_scope,"phase":"standing_identity",
                    "resource_ref":settings.resource_ref,"severity":"error",
                    "problem_code":"standing_identity_invalid",
                    "summary":summary(&fault.reason, fallback),"action":HOW_TO_FIX,
                    "source_at":now,"updated_at":now,"processing_state":"open","work_preserved":true});
                tx.execute(
                    "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,1,?3,NULL)",
                    params![settings.producer_id, incident, payload.to_string()],
                )?;
            }
        }
        let resolved = {
            let mut q = tx.prepare(
                "UPDATE standing_identity_alerts SET resolved_at=?1
                 WHERE resolved_at IS NULL AND incident IS NOT ?2 RETURNING incident",
            )?;
            q.query_map(params![now, current], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if let Some(settings) = alerts {
            for incident in &resolved {
                let opened: Option<String> = tx
                    .query_row(
                        "SELECT payload FROM goal_recovery_alert_outbox WHERE producer=?1 AND incident=?2 AND revision=1",
                        params![settings.producer_id, incident],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(opened) = opened else { continue };
                let mut payload: Value = serde_json::from_str(&opened)?;
                payload["revision"] = json!(2);
                payload["processing_state"] = json!("resolved");
                payload["updated_at"] = json!(now);
                payload["summary"] =
                    json!("The standing identity file is valid again and is served as written.");
                payload["action"] = json!(
                    "Nothing to do. Turns retained while no valid revision was served are not replayed by this notice."
                );
                tx.execute(
                    "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,2,?3,NULL)",
                    params![settings.producer_id, incident, payload.to_string()],
                )?;
            }
        }
        let pending = {
            let mut q = tx.prepare(
                "SELECT incident,reason,fallback,resolved_at IS NOT NULL FROM standing_identity_alerts
                 WHERE (general_open=0 AND resolved_at IS NULL)
                    OR (general_open=1 AND general_resolved=0 AND resolved_at IS NOT NULL)
                 ORDER BY opened_at",
            )?;
            q.query_map([], |r| {
                Ok(IdentityAlert {
                    incident: r.get(0)?,
                    reason: r.get(1)?,
                    fallback: r.get(2)?,
                    stage: if r.get::<_, bool>(3)? {
                        TopicAlertStage::Resolved
                    } else {
                        TopicAlertStage::Open
                    },
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(pending)
    }

    pub(crate) fn identity_alert_done(&self, incident: &str, stage: TopicAlertStage) -> Result<()> {
        let column = match stage {
            TopicAlertStage::Open => "general_open",
            TopicAlertStage::Resolved => "general_resolved",
        };
        self.conn.lock().expect("store mutex poisoned").execute(
            &format!("UPDATE standing_identity_alerts SET {column}=1 WHERE incident=?1"),
            [incident],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fault(candidate: char, fallback: bool) -> IdentityFault {
        IdentityFault {
            reason: "Invalid standing identity text: 8405 bytes, over the 8192-byte limit".into(),
            candidate: candidate.to_string().repeat(64),
            last_valid_sha256: fallback.then(|| "f".repeat(64)),
        }
    }

    fn settings() -> GoalRecoveryAlerts {
        GoalRecoveryAlerts {
            command: vec!["/bin/true".into()],
            human_id: 1,
            producer_id: "gateway-fixture".into(),
            receiving_scope: "scope".into(),
            resource_ref: "resource".into(),
            after_seconds: 600,
        }
    }

    fn outbox(store: &Store) -> Vec<Value> {
        let conn = store.conn.lock().unwrap();
        let mut q = conn
            .prepare("SELECT payload FROM goal_recovery_alert_outbox ORDER BY rowid")
            .unwrap();
        q.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|raw| serde_json::from_str(&raw.unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn one_incident_per_invalid_revision_opens_once_and_resolves_once() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let alerts = settings();
        assert!(
            store
                .identity_alerts_observe(None, Some(&alerts), 1)
                .unwrap()
                .is_empty()
        );

        let bad = fault('a', true);
        let pending = store
            .identity_alerts_observe(Some(&bad), Some(&alerts), 2)
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].stage, TopicAlertStage::Open);
        assert!(pending[0].fallback);
        // Every tick while the fault persists: no second incident or notice.
        store
            .identity_alert_done(&pending[0].incident, TopicAlertStage::Open)
            .unwrap();
        assert!(
            store
                .identity_alerts_observe(Some(&bad), Some(&alerts), 3)
                .unwrap()
                .is_empty()
        );
        let sent = outbox(&store);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["problem_code"], "standing_identity_invalid");
        assert_eq!(sent[0]["severity"], "error");
        assert!(
            sent[0]["summary"]
                .as_str()
                .unwrap()
                .contains("last valid revision")
        );

        // Fixed: resolved once for the human and the general.
        let pending = store
            .identity_alerts_observe(None, Some(&alerts), 4)
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].stage, TopicAlertStage::Resolved);
        store
            .identity_alert_done(&pending[0].incident, TopicAlertStage::Resolved)
            .unwrap();
        assert!(
            store
                .identity_alerts_observe(None, Some(&alerts), 5)
                .unwrap()
                .is_empty()
        );
        let sent = outbox(&store);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1]["processing_state"], "resolved");
        assert_eq!(sent[1]["incident_id"], sent[0]["incident_id"]);

        // Another invalid revision without a kept revision: a new incident
        // that says turns are retained; no Alerts settings still tells the general.
        let worse = fault('b', false);
        let pending = store
            .identity_alerts_observe(Some(&worse), None, 6)
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert!(!pending[0].fallback);
        assert_ne!(pending[0].incident, bad.incident());
        assert_eq!(outbox(&store).len(), 2);
    }
}
