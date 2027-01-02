//! Integrator duties delivered to a Claude-served general conversation.
//!
//! A Codex-served general receives returns as native tool outputs. When the
//! general is served by Claude, each duty becomes one attributed next-turn
//! input of the same native session. This journal is its receipt: one row per
//! (kind, source, attempt), never replayed after it may have reached the
//! native session.
use super::*;
use crate::execution::Harness;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GeneralDeliveryRecord {
    pub id: String,
    /// The worker coordinate of this attempt (a UUID), never reused.
    pub input_id: String,
    pub human: i64,
    pub session: i64,
    pub kind: String,
    pub source: String,
    pub attempt: u8,
    pub harness: Harness,
    pub body: String,
    pub phase: String,
    pub local_turn: Option<i64>,
    pub native_session: Option<String>,
}

fn read_on(conn: &Connection, id: &str) -> Result<Option<GeneralDeliveryRecord>> {
    conn
        .query_row(
            "SELECT id,human_id,session_id,kind,source,attempt,harness,body,phase,local_turn,native_session,input_id
             FROM general_deliveries WHERE id=?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, u8>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, String>(11)?,
                ))
            },
        )
        .optional()?
        .map(
            |(id, human, session, kind, source, attempt, harness, body, phase, local_turn, native, input_id)| {
                Ok::<_, anyhow::Error>(GeneralDeliveryRecord {
                    id,
                    input_id,
                    human,
                    session,
                    kind,
                    source,
                    attempt,
                    harness: serde_json::from_value(Value::String(harness))?,
                    body,
                    phase,
                    local_turn,
                    native_session: native,
                })
            },
        )
        .transpose()
}

/// The current entry generation; a /new or Stop retires earlier deliveries.
fn generation_on(conn: &Connection, session: i64) -> Result<String> {
    conn.query_row(
        "SELECT generation FROM conversation_entry_generations WHERE session_id=?1",
        [session],
        |r| r.get(0),
    )
    .context("Entry generation unavailable")
}

fn admitted_on(conn: &Connection, record: &GeneralDeliveryRecord, writer: &str) -> Result<bool> {
    let entry: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT s.chat_id,s.thread_id,d.generation FROM general_deliveries d
             JOIN sessions s ON s.id=d.session_id AND s.creator_user_id=d.human_id
             JOIN users u ON u.tg_user_id=d.human_id AND u.allowed=1
             WHERE d.id=?1 AND d.instance_id=?2 AND s.force_fresh_thread=0",
            params![record.id, writer],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((chat, thread, generation)) = entry else {
        return Ok(false);
    };
    let key = SessionKey::new(chat, Some(thread));
    Ok(generation_on(conn, record.session)? == generation
        && !crate::store::stopping::fenced_on(conn, key)?
        && !crate::store::maintenance_writer_held_on(conn, key)?
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [writer],
            |row| row.get::<_, bool>(0),
        )?)
}

/// A Claude turn carrying a delivery may use the integrating controller only
/// while its delivery is the exact one being sent by this writer.
pub(in crate::store) fn general_delivery_controller_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
) -> Result<Option<Harness>> {
    Ok(
        general_delivery_controller_record_on(conn, local, key, human, writer)?
            .map(|record| record.harness),
    )
}

/// The exact delivery a running Claude turn of the general carries, as
/// `general_delivery_controller_on` admits it.
pub(in crate::store) fn general_delivery_controller_record_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
) -> Result<Option<GeneralDeliveryRecord>> {
    let id: Option<String> = conn
        .query_row(
            "SELECT d.id FROM general_deliveries d
             JOIN turns t ON t.id=d.local_turn AND t.session_id=d.session_id AND t.from_user_id=d.human_id
             JOIN sessions s ON s.id=d.session_id
             JOIN conversation_entry_generations g ON g.session_id=t.session_id
             WHERE t.id=?1 AND d.human_id=?2 AND d.instance_id=?3 AND d.phase='sending'
               AND s.chat_id=?4 AND s.thread_id=?5 AND t.status='running' AND t.completed_at IS NULL
               AND t.execution_generation=g.generation AND d.generation=g.generation
               AND t.native_thread_id IS NOT NULL AND t.execution_harness=d.harness",
            params![local, human, writer, key.chat_id, key.thread_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = id else {
        return Ok(None);
    };
    let record = read_on(conn, &id)?.context("Delivery disappeared")?;
    anyhow::ensure!(
        admitted_on(conn, &record, writer)?,
        "Delivery admission changed"
    );
    Ok(Some(record))
}

/// Prefix of the binding anchor given to a general that never ran here.
pub(crate) const GENERAL_ANCHOR_PREFIX: &str = "claude-general:";

impl Store {
    /// Give the entry session a stable binding identity if it has none. Never
    /// replaces an existing (Codex) thread; returns the identity in force.
    pub(crate) fn general_binding_anchor(&self, entry: SessionKey) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE sessions SET codex_thread_id=?3,force_fresh_thread=0,updated_at=?4
             WHERE chat_id=?1 AND thread_id=?2 AND codex_thread_id IS NULL",
            params![
                entry.chat_id,
                entry.thread_id,
                format!("{GENERAL_ANCHOR_PREFIX}{}", Uuid::new_v4()),
                now_string()
            ],
        )?;
        conn.query_row(
            "SELECT codex_thread_id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
            params![entry.chat_id, entry.thread_id],
            |r| r.get(0),
        )
        .context("General conversation session missing")
    }

    pub(super) fn init_general_deliveries(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS general_deliveries(
               id TEXT PRIMARY KEY,input_id TEXT NOT NULL UNIQUE,human_id INTEGER NOT NULL,session_id INTEGER NOT NULL,
               generation TEXT NOT NULL,kind TEXT NOT NULL,source TEXT NOT NULL,
               attempt INTEGER NOT NULL,harness TEXT NOT NULL,body TEXT NOT NULL,
               phase TEXT NOT NULL,local_turn INTEGER,native_session TEXT,
               instance_id TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,
               UNIQUE(kind,source,attempt));
             CREATE INDEX IF NOT EXISTS general_deliveries_turn ON general_deliveries(local_turn);",
        )?;
        // Automatic requeues of a known-unsent delivery, and the owner's
        // settlement evidence of an uncertain one.
        super::add_column_if_missing(
            &conn,
            "general_deliveries",
            "requeues",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        super::add_column_if_missing(&conn, "general_deliveries", "settlement", "TEXT")?;
        // A previous writer's queue never ran: it is known unsent. A delivery it
        // may have sent is uncertain and is never replayed.
        let now = now_string();
        conn.execute(
            "UPDATE turns SET status='failed',completed_at=?2 WHERE status='running' AND id IN (
               SELECT local_turn FROM general_deliveries WHERE instance_id<>?1 AND phase IN ('queued','sending'))",
            params![self.instance_id, now],
        )?;
        conn.execute(
            "UPDATE sessions SET busy=0 WHERE id IN (SELECT session_id FROM general_deliveries
              WHERE instance_id<>?1 AND local_turn IS NOT NULL AND phase IN ('queued','sending'))
            AND NOT EXISTS(SELECT 1 FROM turns WHERE session_id=sessions.id AND status='running')",
            [&self.instance_id],
        )?;
        conn.execute(
            "UPDATE general_deliveries SET phase='uncertain',updated_at=?2
             WHERE instance_id<>?1 AND phase IN ('sending','steering','accepted')",
            params![self.instance_id, now],
        )?;
        // A previous writer's general steer may have reached the native
        // session; it stays unconfirmed and is never resent.
        conn.execute(
            "UPDATE conversation_inputs SET phase='claude_unconfirmed'
             WHERE instance_id<>?1 AND json_extract(doc,'$.general_steer')=1
               AND phase IN ('steering','accepted','uncertain')",
            [&self.instance_id],
        )?;
        conn.execute(
            "UPDATE general_deliveries SET phase='retained_unsent',updated_at=?2
             WHERE instance_id<>?1 AND phase IN ('retained','queued')",
            params![self.instance_id, now],
        )?;
        Ok(())
    }
}
