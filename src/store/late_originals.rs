//! Late originals packet: paired human originals that reached their session
//! too late to act as live instructions.
//!
//! Nicolás decided (original b267b385) that originals retained unsent for a
//! long time are delivered to their session once, together, as attributed
//! historical context: never as live instructions and never replayed one by
//! one. A packet is a Gateway-authored input admitted through the ordinary
//! local-session admission path, so Stop fences, maintenance holds, busy
//! sessions (queue or steer at the next boundary) and the pinned native session
//! apply as for any other attributed input. Each original keeps its own
//! receipt (`$.late_context`) and is never selected again, neither by the
//! live delivery loop nor by owner recovery.

use super::*;
use crate::interaction::Instruction;
use serde_json::{Value, json};

pub(crate) const LATE_CHANNEL: &str = "local-late-originals";
pub(crate) const LATE_AUTHOR: &str = "late_originals";

pub(crate) fn utc_minute(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|at| {
            at.with_timezone(&Utc)
                .format("%Y-%m-%d %H:%M UTC")
                .to_string()
        })
        .unwrap_or_else(|_| raw.to_owned())
}

/// A packet instruction stays admissible while its packet is the recorded one
/// for this exact instruction and paired human.
pub(super) fn late_packet_allowed_on(
    conn: &Connection,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    if author["kind"] != LATE_AUTHOR || author["authorized_human"].as_i64() != Some(input.human_id)
    {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM late_original_packets
         WHERE id=?1 AND instruction=?2 AND human_id=?3 AND session_id=?4)",
        params![
            author["packet"].as_str(),
            input.id,
            input.human_id,
            input.target_session
        ],
        |row| row.get(0),
    )?)
}

impl Store {
    pub(super) fn init_late_originals(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS late_original_packets(
                id TEXT PRIMARY KEY, human_id INTEGER NOT NULL, session_id INTEGER NOT NULL,
                instruction TEXT NOT NULL UNIQUE, originals TEXT NOT NULL, mode TEXT NOT NULL,
                created_at TEXT NOT NULL);",
        )?;
        Ok(())
    }

    /// The packet receipt of one original, with its packet's current phase.
    pub(crate) fn late_context_status(&self, id: &str) -> Result<Option<Value>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let receipt: Option<String> = conn
            .query_row(
                "SELECT json_extract(doc,'$.late_context') FROM interaction_instructions
                 WHERE id=?1 AND json_type(doc,'$.late_context')='object'",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(receipt) = receipt else {
            return Ok(None);
        };
        let mut receipt: Value = serde_json::from_str(&receipt)?;
        let packet: Option<(String, Option<bool>)> = conn
            .query_row(
                "SELECT phase,json_extract(doc,'$.native_input_accepted') FROM interaction_instructions WHERE id=?1",
                [receipt["instruction"].as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((phase, accepted)) = packet {
            receipt["packet_phase"] = json!(phase);
            receipt["packet_incorporated"] = json!(phase == "accepted" || accepted == Some(true));
        }
        Ok(Some(receipt))
    }
}
