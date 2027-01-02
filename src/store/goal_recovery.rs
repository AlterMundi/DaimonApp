//! Native failure evidence for the shared goal service, independent of ingress.
//!
//! This ledger observes; it never authorizes a control or retries model work.
use super::*;
use serde_json::{Value, json};

/// Deliberately narrow: neither message text nor `blocked` establishes capacity.
fn capacity_error(error: &Value) -> bool {
    error.get("codexErrorInfo").and_then(Value::as_str) == Some("serverOverloaded")
}

impl Store {
    pub(super) fn init_goal_recovery(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS goal_failure_observations(
            session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            human_id INTEGER NOT NULL,native_thread TEXT NOT NULL,native_turn TEXT NOT NULL,
            blocked_goal TEXT,terminal_error TEXT,observed_at TEXT NOT NULL,
            PRIMARY KEY(human_id,session_id,native_thread,native_turn));",
        )?;
        add_column_if_missing(&conn, "goal_failure_observations", "block_context", "TEXT")?;
        Ok(())
    }

    /// One compact observation per target keeps aggregate presentation inside
    /// the existing owner socket's response bound. Details use goal inspection.
    pub fn goal_recovery_summary(&self, human: i64, key: SessionKey) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let (session, native) = super::presentation::entry_on(&conn, human, key)?;
        let row: Option<(String, bool, Option<String>, String)> = conn
            .query_row(
                "SELECT native_turn,blocked_goal IS NOT NULL,terminal_error,observed_at
             FROM goal_failure_observations WHERE human_id=?1 AND session_id=?2 AND native_thread=?3
             ORDER BY rowid DESC LIMIT 1",
                params![human, session, native],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let latest = row
            .map(|(turn, blocked, error, observed)| {
                let error: Option<Value> =
                    error.as_deref().map(serde_json::from_str).transpose()?;
                Ok::<_, anyhow::Error>(json!({"native_turn":turn,"observed_at":observed,
                "linked_capacity_failure":blocked && error.as_ref().is_some_and(capacity_error)}))
            })
            .transpose()?;
        Ok(
            json!({"schema":"telecodex.goal-failure-summary/v1","target":key,"native_thread":native,
            "latest":latest,"historical":true,"read_only":true,"recovery":super::goal_retries::view_on(&conn,human,key,session,&native)?}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_requires_structured_code_not_text_or_quota() {
        for code in [
            "rateLimitExceeded",
            "usageLimitExceeded",
            "unauthorized",
            "badRequest",
            "other",
        ] {
            assert!(!capacity_error(
                &json!({"codexErrorInfo":code,"message":"Selected model is at capacity"})
            ));
        }
        assert!(!capacity_error(
            &json!({"message":"Selected model is at capacity"})
        ));
        assert!(capacity_error(
            &json!({"codexErrorInfo":"serverOverloaded"})
        ));
    }
}
