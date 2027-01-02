//! Owner-installed human delegation, distinct from captured human speech.
//! Grant arguments never come from a model tool. Existing owner authentication
//! supplies the human scope; every revision and idempotent outcome is retained.
use super::*;
use anyhow::bail;
use serde_json::Value;

pub(super) fn current_on(conn: &Connection, human: i64) -> Result<Option<Value>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT doc FROM goal_delegations WHERE human_id=?1 ORDER BY rowid DESC LIMIT 1",
            [human],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| serde_json::from_str(&s).map_err(Into::into))
        .transpose()
}

pub(super) fn grant_on(
    conn: &Connection,
    human: i64,
    target: SessionKey,
    recovery: bool,
) -> Result<Value> {
    super::presentation::entry_on(conn, human, target)?;
    let value = current_on(conn, human)?.context("No retained human goal delegation")?;
    let flag = if recovery { "recovery" } else { "agents" };
    if value["scope"] != "owned_sessions" || value[flag] != true {
        bail!("This goal principal has no effective delegation");
    }
    Ok(value)
}

pub(super) fn validate_on(
    conn: &Connection,
    human: i64,
    target: SessionKey,
    delegation: &Value,
) -> Result<()> {
    let current = grant_on(conn, human, target, delegation["principal"] == "recovery")?;
    if current["revision"] != delegation["revision"] {
        bail!("Goal delegation changed after preparation");
    }
    Ok(())
}

impl Store {
    pub(super) fn init_goal_delegations(&self) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute_batch(
            "CREATE TABLE IF NOT EXISTS goal_delegations(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,request_id TEXT NOT NULL,request TEXT NOT NULL,doc TEXT NOT NULL,UNIQUE(human_id,request_id));"
        )?;
        Ok(())
    }
}
