//! Execution ownership is independent of publication and native collection.
use super::*;

fn key(local: i64) -> String {
    format!("heartbeat_execution:{local}")
}
pub(super) fn load(conn: &Connection, local: i64) -> Result<Option<Value>> {
    conn.query_row(
        "SELECT value FROM bot_state WHERE key=?1",
        [key(local)],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
    .transpose()
}
pub(super) fn save(conn: &Connection, local: i64, value: &Value) -> Result<()> {
    conn.execute("INSERT INTO bot_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key(local),serde_json::to_string(value)?])?;
    if matches!(value["phase"].as_str(), Some("terminal" | "transferred"))
        && matches!(
            value["terminal_status"].as_str(),
            Some("completed" | "failed" | "interrupted")
        )
        && let Some(source) = value["source"].as_str()
    {
        super::producer::settle_observed_return_on(conn, local, source)?;
    }
    Ok(())
}
pub(in crate::store) fn recover_departed_collection_on(
    conn: &Connection,
    local: i64,
) -> Result<()> {
    let Some(mut record) = load(conn, local)? else {
        return Ok(());
    };
    if !matches!(record["phase"].as_str(), Some("owned" | "stopping"))
        || !record["physical"].is_null()
    {
        return Ok(());
    }
    let source = record["source"]
        .as_str()
        .context("Missing heartbeat source")?;
    let Some((parent, index)) = super::producer::load_return(conn, source)? else {
        return Ok(());
    };
    let returned = &parent.native_returns[index];
    let submitting: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM native_collections WHERE local_turn=?1)",
        [local],
        |r| r.get(0),
    )?;
    if !submitting
        && returned.local == Some(local)
        && returned.native_turn.is_none()
        && returned.collection_local.is_none()
        && matches!(returned.phase.as_str(), "reserved" | "retained_unsent")
        && record["native"] == parent.native
        && record["generation"].as_u64() == returned.attention_generation
    {
        // NativeTurnSubmitting persists its marker before the native write.
        // A departed reserved source with no marker has not crossed it.
        record["phase"] = json!("terminal");
        record["terminal_status"] = json!("not_submitted");
        save(conn, local, &record)?;
    }
    // Known physical work and possible/lost ACKs retain original ownership.
    // The existing exact native observation and no-replay rules still apply.
    Ok(())
}

pub(super) fn selected(conn: &Connection, human: i64, entry: SessionKey) -> Result<Vec<Value>> {
    let (session, _) = super::super::presentation::entry_on(conn, human, entry)?;
    let mut q=conn.prepare("SELECT b.value FROM bot_state b JOIN turns t ON b.key='heartbeat_execution:'||t.id WHERE t.from_user_id=?2 AND ((t.session_id=?1 AND json_extract(b.value,'$.owner') IS NULL) OR (json_extract(b.value,'$.owner.entry.chat_id')=?3 AND json_extract(b.value,'$.owner.entry.thread_id')=?4)) ORDER BY t.id DESC LIMIT 18")?;
    q.query_map(
        params![session, human, entry.chat_id, entry.thread_id],
        |r| r.get::<_, String>(0),
    )?
    .map(|raw| Ok(serde_json::from_str(&raw?)?))
    .collect()
}

pub(super) fn unresolved_on(conn: &Connection, human: i64, entry: SessionKey) -> Result<bool> {
    Ok(selected(conn, human, entry)?
        .iter()
        .any(|r| matches!(r["phase"].as_str(), Some("owned" | "stopping"))))
}

impl Store {
    pub(crate) fn heartbeat_executions(
        &self,
        human: i64,
        entry: SessionKey,
        claim_pause: bool,
    ) -> Result<Vec<Value>> {
        self.heartbeat_executions_scoped(human, entry, claim_pause, None)
    }
    pub(crate) fn heartbeat_executions_scoped(
        &self,
        human: i64,
        entry: SessionKey,
        claim_pause: bool,
        lane: Option<HeartbeatLane>,
    ) -> Result<Vec<Value>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let mut records = selected(&tx, human, entry)?;
        if claim_pause {
            // The caller persisted pause first. A competing external input
            // either transferred ownership before this transaction or refuses
            // before its provider write once this claim wins.
            for r in &mut records {
                if r["phase"] == "owned"
                    && lane.is_none_or(|lane| {
                        r["activation"]["lane"] == serde_json::to_value(lane).unwrap()
                    })
                {
                    r["phase"] = json!("stopping");
                    save(
                        &tx,
                        r["local"].as_i64().context("Invalid heartbeat turn")?,
                        r,
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(records)
    }
}
