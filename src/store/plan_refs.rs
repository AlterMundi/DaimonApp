//! Plan references: the first valid work-record reference cited for a human
//! original, recorded once and inherited by every later dispatch made under
//! that original. Append-only; a later different reference never replaces the
//! first. Validation against the work record happens before admission, in the
//! app layer, so nothing here starts a process or reads the network.
use super::*;
use crate::interaction::{InputReference, SourceInput};

/// The refusal line: what is missing and the exact fix.
pub(crate) const PLAN_REF_REQUIRED: &str = "Work dispatch needs a plan reference: pass plan_ref (e.g. cg-1a2b3c4d) or agreement:\"<what we agreed>\" to record it now.";

/// A gated work dispatch refused before any durable effect.
#[derive(Debug)]
pub(crate) struct PlanRefRefused(pub String);
impl std::fmt::Display for PlanRefRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlanRefRefused {}

/// The gate for one fresh admission. `supplied` is a reference already
/// validated (or created) against the work record in this call.
#[derive(Debug, Clone)]
pub(crate) struct PlanGate {
    pub operation: &'static str,
    pub supplied: Option<String>,
}

/// One stable key per human original, whatever operation names it.
pub(crate) fn reference_key(reference: &InputReference) -> String {
    match reference {
        InputReference::Telegram(id) => format!("telegram:{id}"),
        InputReference::Conversation(id) => format!("conversation:{id}"),
    }
}

pub(crate) fn source_key(source: &SourceInput) -> String {
    super::dialogue::source_reference(source)
        .map(|reference| reference_key(&reference))
        .unwrap_or_else(|| format!("{}:{}", source.channel, source.event_id))
}

/// The human original an instruction answers. Attributed handoffs, session
/// results, quota and rollout continuations and Gateway goal rounds inherit
/// from their upstream chain. None for an internal turn that answers no single
/// human original (a late packet carrying several, or another Gateway-authored
/// turn): such turns are never gated.
pub(super) fn instruction_original_on(
    conn: &Connection,
    human: i64,
    instruction: &str,
) -> Result<Option<String>> {
    let mut id = instruction.to_owned();
    for _ in 0..16 {
        let i = super::interaction::instruction_on(conn, &id, human)?
            .context("Plan reference original unavailable")?;
        let author = super::session_requests::author_on(conn, &i.input_id)?;
        let author = author.as_ref();
        // A workflow step names its human original directly.
        if let Some(author) = author.filter(|a| a["kind"] == "workflow_step")
            && let Ok(reference) =
                serde_json::from_value::<InputReference>(author["input_ref"].clone())
        {
            return Ok(Some(reference_key(&reference)));
        }
        let Some(author) = author else {
            // A direct human original.
            return Ok(Some(source_key(&super::routing::source_on(
                conn, &i.id, human,
            )?)));
        };
        let upstream = match author["kind"].as_str() {
            Some("session_request" | "session_result") => author["parent_instruction"].as_str(),
            Some("quota_recovery" | "rollout_continuation") => {
                author["original_instruction"].as_str()
            }
            Some("goal_continuation") => author["prior_instruction"].as_str(),
            _ => None,
        };
        match upstream {
            Some(parent) if parent != id => id = parent.to_owned(),
            _ => return Ok(None),
        }
    }
    Err(anyhow!("Plan reference chain too deep"))
}

pub(super) fn recorded_on(conn: &Connection, human: i64, original: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT plan_ref FROM interaction_plan_refs WHERE human_id=?1 AND parent_original=?2 ORDER BY seq LIMIT 1",
            params![human, original],
            |r| r.get(0),
        )
        .optional()?)
}

/// Inherit the original's recorded reference, or record the supplied one, or
/// refuse. Called only on a fresh admission: exact retries never reach it.
pub(super) fn require_on(
    conn: &Connection,
    human: i64,
    original: &str,
    gate: &PlanGate,
    request_id: Option<&str>,
) -> Result<String> {
    if let Some(recorded) = recorded_on(conn, human, original)? {
        return Ok(recorded);
    }
    let Some(supplied) = gate.supplied.as_deref() else {
        return Err(PlanRefRefused(PLAN_REF_REQUIRED.into()).into());
    };
    conn.execute(
        "INSERT INTO interaction_plan_refs(human_id,parent_original,plan_ref,operation,request_id,at) VALUES(?1,?2,?3,?4,?5,?6)",
        params![human, original, supplied, gate.operation, request_id, Utc::now().to_rfc3339()],
    )?;
    Ok(supplied.to_owned())
}

impl Store {
    pub(super) fn init_plan_refs(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS interaction_plan_refs(seq INTEGER PRIMARY KEY AUTOINCREMENT,
               human_id INTEGER NOT NULL,parent_original TEXT NOT NULL,plan_ref TEXT NOT NULL,
               operation TEXT NOT NULL,request_id TEXT,at TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS interaction_plan_refs_original ON interaction_plan_refs(human_id,parent_original,seq);
             CREATE TRIGGER IF NOT EXISTS interaction_plan_refs_append_only BEFORE UPDATE ON interaction_plan_refs
               BEGIN SELECT RAISE(ABORT,'plan references are append-only'); END;
             CREATE TRIGGER IF NOT EXISTS interaction_plan_refs_keep BEFORE DELETE ON interaction_plan_refs
               BEGIN SELECT RAISE(ABORT,'plan references are append-only'); END;",
        )?;
        Ok(())
    }

    /// The reference recorded for this human original, if any.
    pub(crate) fn plan_ref_recorded(&self, human: i64, original: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        recorded_on(&conn, human, original)
    }

    /// The human original an instruction answers (see instruction_original_on).
    pub(crate) fn plan_ref_original(
        &self,
        human: i64,
        instruction: &str,
    ) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        instruction_original_on(&conn, human, instruction)
    }

    /// Gate one fresh admission outside a store transaction of its own.
    pub(crate) fn plan_ref_require(
        &self,
        human: i64,
        original: &str,
        gate: &PlanGate,
        request_id: Option<&str>,
    ) -> Result<String> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = require_on(&tx, human, original, gate, request_id)?;
        tx.commit()?;
        Ok(reference)
    }

    /// Every reference recorded for an original, oldest first.
    #[cfg(test)]
    pub(crate) fn plan_ref_history(
        &self,
        human: i64,
        original: &str,
    ) -> Result<Vec<serde_json::Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut statement = conn.prepare(
            "SELECT plan_ref,operation,request_id,at FROM interaction_plan_refs WHERE human_id=?1 AND parent_original=?2 ORDER BY seq",
        )?;
        let rows = statement.query_map(params![human, original], |r| {
            Ok(serde_json::json!({"plan_ref":r.get::<_,String>(0)?,"operation":r.get::<_,String>(1)?,
                "request_id":r.get::<_,Option<String>>(2)?,"at":r.get::<_,String>(3)?}))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
