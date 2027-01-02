//! Gateway-run goals for portable harnesses without a native goal loop.
//! The objective is durable per topic. After each completed turn Gateway
//! admits one attributed continuation in the same topic until the session
//! marks the goal complete, the paired human or a session pauses or clears
//! it, or a Stop fence holds the topic. A continuation is new attributed
//! work, never a replay of an earlier input.
use super::*;
use crate::interaction::Instruction;
use serde_json::{Value, json};

pub(crate) const GOAL_CHANNEL: &str = "local-goal-continuation";

impl Store {
    pub(super) fn init_gateway_goals(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS gateway_goals(
                chat_id INTEGER NOT NULL, thread_id INTEGER NOT NULL, human_id INTEGER NOT NULL,
                id TEXT NOT NULL, objective TEXT NOT NULL, status TEXT NOT NULL,
                parent_instruction TEXT NOT NULL, rounds INTEGER NOT NULL DEFAULT 0,
                last_instruction TEXT, pending_dispatch INTEGER NOT NULL DEFAULT 0, detail TEXT, updated_at TEXT NOT NULL,
                PRIMARY KEY(chat_id, thread_id));",
        )?;
        Ok(())
    }
}

fn goal_on(conn: &Connection, key: SessionKey, human: i64) -> Result<Option<Value>> {
    Ok(conn
        .query_row(
            "SELECT id,objective,status,parent_instruction,rounds,last_instruction,detail,updated_at
             FROM gateway_goals WHERE chat_id=?1 AND thread_id=?2 AND human_id=?3",
            params![key.chat_id, key.thread_id, human],
            |r| {
                Ok(json!({"id":r.get::<_,String>(0)?,"objective":r.get::<_,String>(1)?,
                    "status":r.get::<_,String>(2)?,"parent_instruction":r.get::<_,String>(3)?,
                    "rounds":r.get::<_,i64>(4)?,"last_instruction":r.get::<_,Option<String>>(5)?,
                    "detail":r.get::<_,Option<String>>(6)?,"updated_at":r.get::<_,String>(7)?}))
            },
        )
        .optional()?)
}

/// A continuation stays allowed only while its goal is the current active one.
pub(super) fn continuation_allowed_on(
    conn: &Connection,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    if author["kind"] != "goal_continuation"
        || author["authorized_human"].as_i64() != Some(input.human_id)
    {
        return Ok(false);
    }
    // A native goal re-arm stays allowed while its row is the current one; a
    // Gateway round only while its goal is active.
    let native = author["native_goal_rearm"] == true;
    Ok(
        goal_on(conn, input.target, input.human_id)?.is_some_and(|goal| {
            goal["status"] == if native { "native" } else { "active" }
                && goal["id"] == author["goal"]
        }),
    )
}
