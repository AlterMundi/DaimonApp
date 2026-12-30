//! With the old engine switched off, its topics are opened on the new core by
//! `scripts/topic/move_topic.py`. When that stops looking, what a person had
//! written waits with nobody to say so. One incident for each time it stops:
//! an Alerts incident (open, then resolved) and one sentence in each topic.
use super::*;
use crate::config::GoalRecoveryAlerts;
use serde_json::json;

impl Store {
    pub(super) fn init_unopened(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS unopened_incidents(
                 since INTEGER PRIMARY KEY,opened_at INTEGER NOT NULL,resolved_at INTEGER);
             CREATE TABLE IF NOT EXISTS unopened_told(
                 since INTEGER NOT NULL,conversation TEXT NOT NULL,PRIMARY KEY(since,conversation));",
            )?;
        Ok(())
    }

    /// `since`: nobody looks since then (in ms), and something waits; one
    /// incident is open at a time. `None`: somebody looks again, this engine
    /// serves again, or nothing waits any more.
    pub(crate) fn unopened_observe(
        &self,
        since: Option<u64>,
        alerts: Option<&GoalRecoveryAlerts>,
        now: i64,
    ) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let queue = |since: i64, revision: i64, at: i64| -> Result<()> {
            let Some(settings) = alerts else {
                return Ok(());
            };
            let incident = format!("topics-not-opened-{since}");
            let open = revision == 1;
            let payload = json!({"schema":"daimon-alerts/v1","producer_id":settings.producer_id,
                "incident_id":incident,"operation_id":incident,"revision":revision,
                "receiving_scope":settings.receiving_scope,"phase":"topics_not_opened",
                "resource_ref":settings.resource_ref,"severity":"error",
                "problem_code":"dispatch_unresolved",
                "summary": if open {
                    "The old engine is switched off and nothing opens its Topics on the new core: what was written or commissioned there waits."
                } else {
                    "The Topics that wait are looked at again, none waits any more, or the old engine serves again."
                },
                "action": if open {
                    "Look at the timer of scripts/topic/open_topic.py, at `moves` in its configuration, and at its `check`: whether new Topics are accepted. It is kept, and is taken when it works again."
                } else {
                    "No action is needed. This notice started no work."
                },
                "source_at":at,"updated_at":now,
                "processing_state": if open { "open" } else { "resolved" },"work_preserved":true});
            tx.execute(
                "INSERT OR IGNORE INTO goal_recovery_alert_outbox VALUES(?1,?2,?3,?4,NULL)",
                params![
                    settings.producer_id,
                    incident,
                    revision,
                    payload.to_string()
                ],
            )?;
            Ok(())
        };
        match since {
            Some(since) => {
                let since = i64::try_from(since)?;
                if tx.execute(
                    "INSERT OR IGNORE INTO unopened_incidents SELECT ?1,?2,NULL
                     WHERE NOT EXISTS(SELECT 1 FROM unopened_incidents WHERE resolved_at IS NULL)",
                    params![since, now],
                )? > 0
                {
                    queue(since, 1, now)?;
                }
            }
            None => {
                let ended = {
                    let mut q = tx.prepare(
                        "UPDATE unopened_incidents SET resolved_at=?1 WHERE resolved_at IS NULL RETURNING since,opened_at",
                    )?;
                    q.query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?
                };
                for (since, at) in ended {
                    queue(since, 2, at)?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Takes the one sentence of this incident in this conversation: whether
    /// it is still to be said.
    pub(crate) fn unopened_tells(&self, since: u64, conversation: &str) -> Result<bool> {
        Ok(self.conn.lock().expect("store mutex poisoned").execute(
            "INSERT OR IGNORE INTO unopened_told VALUES(?1,?2)",
            params![i64::try_from(since)?, conversation],
        )? > 0)
    }

    /// Whether this topic of this human has a session here in which nothing
    /// ever ran.
    pub(crate) fn never_served(&self, key: SessionKey, human: i64) -> Result<bool> {
        Ok(self.conn.lock().expect("store mutex poisoned").query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.chat_id=?1 AND s.thread_id=?2
               AND s.creator_user_id=?3 AND s.codex_thread_id IS NULL
               AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=s.id))",
            params![key.chat_id, key.thread_id, human],
            |r| r.get(0),
        )?)
    }

    /// Telegram did not take it: a later look says it.
    pub(crate) fn unopened_not_told(&self, since: u64, conversation: &str) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute(
            "DELETE FROM unopened_told WHERE since=?1 AND conversation=?2",
            params![i64::try_from(since)?, conversation],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_time_nobody_opens_is_one_incident_and_one_sentence_in_each_topic() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let alerts = GoalRecoveryAlerts {
            command: vec!["/bin/true".into()],
            human_id: 1,
            producer_id: "gateway-fixture".into(),
            receiving_scope: "scope".into(),
            resource_ref: "resource".into(),
            after_seconds: 600,
        };
        let told = || -> Vec<(String, i64, String)> {
            let conn = store.conn.lock().unwrap();
            let mut q = conn
                .prepare("SELECT incident,revision,json_extract(payload,'$.processing_state') FROM goal_recovery_alert_outbox ORDER BY rowid")
                .unwrap();
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let see = |since, now| store.unopened_observe(since, Some(&alerts), now).unwrap();
        see(None, 1);
        assert!(told().is_empty());
        see(Some(5), 2);
        see(Some(5), 3);
        assert!(store.unopened_tells(5, "100:60").unwrap());
        assert!(!store.unopened_tells(5, "100:60").unwrap());
        assert!(store.unopened_tells(5, "100:61").unwrap());
        store.unopened_not_told(5, "100:61").unwrap();
        assert!(store.unopened_tells(5, "100:61").unwrap());
        see(None, 4);
        see(None, 5);
        see(Some(9), 6);
        assert!(store.unopened_tells(9, "100:60").unwrap());
        // The same one, though the oldest that waits is another now.
        see(Some(11), 7);
        let row = |i: &str, n, s: &str| (format!("topics-not-opened-{i}"), n, s.to_owned());
        assert_eq!(
            told(),
            [
                row("5", 1, "open"),
                row("5", 2, "resolved"),
                row("9", 1, "open")
            ]
        );
    }
}
