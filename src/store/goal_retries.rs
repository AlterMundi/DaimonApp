//! Durable scheduling around the existing conditional goal-control writer.
//! A retry is new continuation of a retained goal, never replay of failed input.
use super::*;
use anyhow::bail;
use serde_json::{Value, json};

pub(crate) struct GoalRetry {
    pub human: i64,
    pub target: SessionKey,
    pub native: String,
    pub context: Value,
    pub phase: String,
    pub control: Option<String>,
}

pub(super) fn policy_on(conn: &Connection, human: i64, key: SessionKey) -> Result<Option<Value>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?1",
            [format!(
                "goal_recovery_policy:{human}:{}:{}",
                key.chat_id, key.thread_id
            )],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| serde_json::from_str(&s).map_err(Into::into))
        .transpose()
}

/// The native error shape currently contains no Retry-After field. Use explicit
/// fallback timing, with stable jitter surviving duplicate events/restarts.
fn delay_seconds(id: &str, attempt: u32) -> i64 {
    let base = 30i64.saturating_mul(1i64 << attempt.min(6)).min(1800);
    let jitter = id
        .bytes()
        .fold(0u64, |n, b| n.wrapping_mul(31).wrapping_add(b as u64))
        % 21;
    base * (90 + jitter as i64) / 100
}

fn retained_on(conn: &Connection, id: &str) -> Result<GoalRetry> {
    let raw:(i64,i64,i64,String,String,String,String,String,Option<String>)=conn.query_row("SELECT human_id,target_chat,target_topic,native_thread,failed_turn,goal,context,phase,control_id FROM goal_retries WHERE id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?,r.get(8)?)))?;
    Ok(GoalRetry {
        human: raw.0,
        target: SessionKey::new(raw.1, Some(raw.2)),
        native: raw.3,
        context: serde_json::from_str(&raw.6)?,
        phase: raw.7,
        control: raw.8,
    })
}

fn authority_on(conn: &Connection, job: &GoalRetry) -> Result<()> {
    let binding = super::goal_controls::binding_on(conn, job.human, job.target)?;
    let grant = super::goal_delegations::grant_on(conn, job.human, job.target, true)?;
    if binding != job.context["binding"]
        || grant["revision"] != job.context["delegation"]["revision"]
        || serde_json::to_value(policy_on(conn, job.human, job.target)?)? != job.context["policy"]
        || super::stopping::fenced_on(conn, job.target)?
        || super::maintenance_writer_held_on(conn, job.target)?
    {
        bail!("Recovery binding, delegation, policy or writer fence changed");
    }
    let generation = super::goal_controls::command_generation_on(conn, job.target)?;
    if serde_json::to_value(&generation)? != job.context["command_generation"]
        && generation != job.control
    {
        bail!("Later goal direction superseded capacity recovery");
    }
    let barrier = job.context["original_barrier"]
        .as_i64()
        .context("Recovery capture barrier unavailable")?;
    let newer:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM conversation_inputs c JOIN original_ingress_order o ON o.channel='conversation' AND o.event_id=c.id WHERE c.human_id=?1 AND c.native_thread=?2 AND o.id>?3) OR EXISTS(SELECT 1 FROM incoming_updates i JOIN original_ingress_order o ON o.channel='telegram' AND o.event_id=CAST(i.update_id AS TEXT) WHERE o.id>?3 AND json_extract(i.payload_json,'$.message.from.id')=?1 AND json_extract(i.payload_json,'$.message.chat.id')=?4 AND COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),0)=?5 AND (COALESCE(json_extract(i.payload_json,'$.message.text'),'') NOT LIKE '/%' OR (json_extract(i.payload_json,'$.message.text') LIKE '/goal%' AND instr(json_extract(i.payload_json,'$.message.text'),' ')>0) OR trim(json_extract(i.payload_json,'$.message.text'))='/stop'))",params![job.human,job.native,barrier,job.target.chat_id,job.target.thread_id],|r|r.get(0))?;
    if newer {
        bail!("A later captured human input superseded automatic capacity recovery");
    }
    Ok(())
}

pub(super) fn validate_control_on(
    conn: &Connection,
    human: i64,
    target: SessionKey,
    doc: &Value,
) -> Result<()> {
    let id = doc["recovery"]["id"]
        .as_str()
        .context("Recovery association missing")?;
    let job = retained_on(conn, id)?;
    authority_on(conn, &job)?;
    if job.human != human
        || job.target != target
        || job.control.as_deref() != doc["recovery"]["control"].as_str()
        || !matches!(job.phase.as_str(), "claimed" | "submitted")
    {
        bail!("Recovery control no longer owns this attempt");
    }
    Ok(())
}

impl Store {
    pub(super) fn init_goal_retries(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS goal_retries(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,target_chat INTEGER NOT NULL,target_topic INTEGER NOT NULL,native_thread TEXT NOT NULL,failed_turn TEXT NOT NULL,goal TEXT NOT NULL,context TEXT NOT NULL,phase TEXT NOT NULL,next_at INTEGER NOT NULL,attempts INTEGER NOT NULL,control_id TEXT,created_at TEXT NOT NULL,detail TEXT,last_settlement TEXT,UNIQUE(human_id,session_id,native_thread,failed_turn));")?;
        Ok(())
    }
    pub(super) fn reconcile_goal_retries(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        // The goal-control ledger has already reconciled the old writer. Mirror
        // its exact outcome; a submitted/unknown effect is never requeued.
        conn.execute("UPDATE goal_retries SET phase=CASE WHEN (SELECT phase FROM interaction_goal_controls WHERE id=control_id) IN ('known_unsent','retained_unsent') THEN 'waiting' WHEN (SELECT phase FROM interaction_goal_controls WHERE id=control_id) IN ('acknowledged','rejected','partial','uncertain','superseded') THEN (SELECT phase FROM interaction_goal_controls WHERE id=control_id) ELSE 'uncertain' END WHERE phase IN ('claimed','submitted')",[])?;
        Ok(())
    }
}

/// Called in the exact goal receipt transaction, including collector retirement
/// and startup reconciliation. Routine retry outcomes never generate bot spam.
pub(super) fn settle_on(conn: &Connection, control: &str, phase: &str) -> Result<()> {
    let row:Option<(String,u32,Option<String>,Option<String>)>=conn.query_row("SELECT j.id,j.attempts,j.last_settlement,json_extract(c.doc,'$.attempt') FROM goal_retries j JOIN interaction_goal_controls c ON c.id=j.control_id WHERE j.control_id=?1",[control],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((id, attempts, previous, attempt)) = row else {
        return Ok(());
    };
    let settlement = json!([control, attempt, phase]).to_string();
    if previous.as_deref() == Some(&settlement) {
        return Ok(());
    }
    let state = if matches!(phase, "known_unsent" | "retained_unsent") {
        "waiting"
    } else {
        phase
    };
    conn.execute("UPDATE goal_retries SET phase=?2,next_at=?3,detail=?4,last_settlement=?5 WHERE id=?1",params![id,state,Utc::now().timestamp()+delay_seconds(&id,attempts),format!("Conditional native control: {phase}; acknowledgment is separate from useful recovered work"),settlement])?;
    Ok(())
}

pub(super) fn view_on(
    conn: &Connection,
    human: i64,
    key: SessionKey,
    session: i64,
    native: &str,
) -> Result<Value> {
    let grant = super::goal_delegations::grant_on(conn, human, key, true).ok();
    let policy = policy_on(conn, human, key)?;
    let backend: Option<Value> = conn
        .query_row(
            "SELECT value FROM bot_state WHERE key='goal_recovery_backend'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|s| serde_json::from_str(&s))
        .transpose()?;
    type RetryStatus = (String, String, i64, u32, Option<String>, Option<String>);
    let row:Option<RetryStatus>=conn.query_row("SELECT id,phase,next_at,attempts,control_id,detail FROM goal_retries WHERE human_id=?1 AND session_id=?2 AND native_thread=?3 ORDER BY rowid DESC LIMIT 1",params![human,session,native],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?;
    let latest=row.map(|(id,phase,due,attempts,control,detail)|json!({"id":id,"state":phase,"next_attempt_at":if phase=="waiting" {json!(due)}else{Value::Null},"attempts":attempts,"control":control,"detail":detail,"principal":"telecodex.goal-recovery"}));
    Ok(
        json!({"schema":"telecodex.goal-recovery-state/v1","authorized":grant.is_some(),"delegation_revision":grant.as_ref().map(|g|&g["revision"]),"policy":policy,"backend":backend,"effective_enabled":backend.as_ref().map(|b|b["enabled"]==true && grant.is_some() && policy.as_ref().is_none_or(|p|p["enabled"]!=false)),"enabled_by_scope":grant.is_some() && policy.as_ref().is_none_or(|p|p["enabled"]!=false),"latest":latest,"meaning":"Authorization and retained scheduler state; acknowledged continuation is separate from useful native recovery."}),
    )
}

pub(super) fn compact_view_on(
    conn: &Connection,
    human: i64,
    key: SessionKey,
    session: i64,
    native: &str,
) -> Result<Value> {
    let view = view_on(conn, human, key, session, native)?;
    Ok(
        json!({"enabled":view["effective_enabled"],"state":view["latest"]["state"],"next_attempt_at":view["latest"]["next_attempt_at"],"attempts":view["latest"]["attempts"]}),
    )
}

#[cfg(test)]
mod tests {
    thread_local! {
        // Model a native event in the second after grant installation, without
        // sleeps or unstable timestamps across duplicate observations.
        static GOAL_TIME: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }
}
