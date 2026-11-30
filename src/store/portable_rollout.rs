//! Temporary admission fence for replacing a Gateway collector. Native workers
//! and the SQLite writer keep operating while the fence is armed.
use super::Store;
use crate::interaction::{Instruction, TransportPhase};
use anyhow::{Result, bail};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const FENCE: &str = "portable_rollout";
const DEFERRED: &str = "portable_rollout_deferred:";
const WINDOW_SECONDS: i64 = 180;

#[derive(Deserialize, Serialize)]
struct Rollout {
    id: Uuid,
    writer: String,
    expires_at: i64,
}

fn fence_on(conn: &Connection, writer: &str) -> Result<Option<Rollout>> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM bot_state WHERE key=?1", [FENCE], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let fence: Rollout = serde_json::from_str(&raw)?;
    Ok((fence.writer == writer && fence.expires_at > Utc::now().timestamp()).then_some(fence))
}

fn ensure_writer_on(conn: &Connection, writer: &str) -> Result<()> {
    anyhow::ensure!(
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [writer],
            |row| row.get::<_, bool>(0),
        )?,
        "Rollout requires the current SQLite writer"
    );
    Ok(())
}

pub(super) fn defer_on(conn: &Connection, writer: &str, input: &Instruction) -> Result<bool> {
    let Some(fence) = fence_on(conn, writer)? else {
        return Ok(false);
    };
    let mut deferred = input.clone();
    deferred.phase = TransportPhase::RetainedUnsent;
    let changed = conn.execute(
        "UPDATE interaction_instructions SET phase='retained_unsent',doc=?2 WHERE id=?1 AND phase='queued'",
        params![input.id, serde_json::to_string(&deferred)?],
    )?;
    anyhow::ensure!(changed == 1, "Portable original changed before deferral");
    conn.execute(
        "INSERT INTO bot_state(key,value) VALUES (?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![format!("{DEFERRED}{}", input.id), fence.id.to_string()],
    )?;
    Ok(true)
}

pub(super) fn claimed_on(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM bot_state WHERE key=?1",
        [format!("{DEFERRED}{id}")],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn portable_rollout_control(&self, verb: &str, id: Uuid) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure_writer_on(&tx, &self.instance_id)?;
        let active = fence_on(&tx, &self.instance_id)?;
        let fence = match verb {
            "begin" => {
                if let Some(fence) = active {
                    anyhow::ensure!(fence.id == id, "Another rollout is already draining");
                    Some(fence)
                } else {
                    let fence = Rollout {
                        id,
                        writer: self.instance_id.clone(),
                        expires_at: Utc::now().timestamp() + WINDOW_SECONDS,
                    };
                    tx.execute(
                        "INSERT INTO bot_state(key,value) VALUES(?1,?2)
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                        params![FENCE, serde_json::to_string(&fence)?],
                    )?;
                    Some(fence)
                }
            }
            "status" => active.filter(|f| f.id == id),
            "cancel" => {
                anyhow::ensure!(
                    active.is_some_and(|f| f.id == id),
                    "Rollout fence has changed or expired"
                );
                tx.execute("DELETE FROM bot_state WHERE key=?1", [FENCE])?;
                None
            }
            _ => bail!("Use rollout begin|status|cancel UUID"),
        };
        let preparing: i64 = tx.query_row(
            "SELECT count(*) FROM turns WHERE status='running'
             AND execution_harness IS NOT NULL AND execution_harness!='codex'
             AND resident_attempt IS NULL",
            [],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(json!({
            "rollout": id,
            "armed": fence.is_some(),
            "ready": fence.is_some() && preparing == 0,
            "preparing": preparing,
            "expires_at": fence.as_ref().map(|value| value.expires_at),
        }))
    }

    pub(crate) fn requeue_rollout_originals(
        &self,
        human: i64,
        limit: usize,
    ) -> Result<Vec<Instruction>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure_writer_on(&tx, &self.instance_id)?;
        if fence_on(&tx, &self.instance_id)?.is_some() {
            return Ok(Vec::new());
        }
        tx.execute(
            "DELETE FROM bot_state AS marker WHERE marker.key IN (
                SELECT b.key FROM bot_state b
                LEFT JOIN interaction_instructions i ON b.key=?1||i.id
                WHERE b.key GLOB (?1||'*')
                  AND (i.id IS NULL OR i.phase NOT IN ('retained_unsent','queued'))
                LIMIT ?2
             )",
            params![DEFERRED, limit],
        )?;
        let ids = {
            let mut statement = tx.prepare(
                "SELECT i.id FROM bot_state b
                 JOIN interaction_instructions i ON b.key=?1||i.id
                 JOIN interaction_sources s ON s.id=i.input_id
                 WHERE s.human_id=?2 AND i.phase='retained_unsent'
                   AND json_extract(i.doc,'$.local_turn') IS NULL
                   AND json_extract(i.doc,'$.native_thread') IS NULL
                   AND json_extract(i.doc,'$.native_turn') IS NULL
                   AND json_extract(i.doc,'$.native_muse_command_id') IS NULL
                   AND NOT coalesce(json_extract(i.doc,'$.native_input_accepted'), 0)
                 ORDER BY i.rowid LIMIT ?3",
            )?;
            statement
                .query_map(params![DEFERRED, human, limit], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut ready = Vec::new();
        for id in ids {
            let Some(mut input) = super::interaction::instruction_on(&tx, &id, human)? else {
                continue;
            };
            if !super::routed_portable::current_on(&tx, &input, &self.instance_id)? {
                // Keep the source retained for ordinary scoped recovery if
                // the current admission conditions no longer allow it.
                claimed_on(&tx, &id)?;
                continue;
            }
            input.phase = TransportPhase::Queued;
            tx.execute(
                "UPDATE interaction_instructions SET phase='queued',doc=?2,instance_id=?3
                 WHERE id=?1 AND phase='retained_unsent'",
                params![id, serde_json::to_string(&input)?, self.instance_id],
            )?;
            ready.push(input);
        }
        tx.commit()?;
        Ok(ready)
    }
}
