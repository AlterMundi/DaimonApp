//! Durable admission belongs to the topic writer, never to native context.
use super::*;
use anyhow::bail;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct TribuAdmission {
    pub id: String,
    pub state: String,
}

pub(super) fn paused_on(conn: &Connection, key: SessionKey) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT value FROM bot_state WHERE key=?",
            [tribu_pause_key(key)],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|v| v == "true"))
}

impl Store {
    pub fn tribu_check_owner(&self, key: SessionKey, human: i64) -> Result<()> {
        let creator: i64 = self.conn.lock().expect("store mutex poisoned").query_row(
            "SELECT creator_user_id FROM sessions WHERE chat_id=? AND thread_id=?",
            params![key.chat_id, key.thread_id],
            |r| r.get(0),
        )?;
        if creator != human {
            bail!("Tribu destination belongs to a different human");
        }
        Ok(())
    }

    pub fn tribu_execution(&self, id: &str) -> Result<Option<Value>> {
        self.conn.lock().expect("store mutex poisoned").query_row("SELECT id,state,native_thread,native_turn,terminal,deadline_at FROM tribu_admissions WHERE id=?",[id],|r|Ok(json!({"id":r.get::<_,String>(0)?,"state":r.get::<_,String>(1)?,"native_thread":r.get::<_,Option<String>>(2)?,"native_turn":r.get::<_,Option<String>>(3)?,"terminal":r.get::<_,Option<String>>(4)?,"deadline_at":r.get::<_,Option<String>>(5)?}))).optional().map_err(Into::into)
    }

    pub fn tribu_unsettled(&self, key: SessionKey) -> Result<Vec<Value>> {
        self.tribu_controllable(key, false)
    }

    pub fn tribu_controllable(&self, key: SessionKey, include_running: bool) -> Result<Vec<Value>> {
        let ids = {
            let conn = self.conn.lock().expect("store mutex poisoned");
            let mut statement=conn.prepare("SELECT id FROM tribu_admissions WHERE chat_id=? AND topic_id=? AND (state='undetermined' OR (?3 AND state='running')) LIMIT 100")?;
            statement
                .query_map(params![key.chat_id, key.thread_id, include_running], |r| {
                    r.get::<_, String>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        ids.iter()
            .map(|id| {
                self.tribu_execution(id)?
                    .context("missing unsettled execution")
            })
            .collect()
    }

    pub fn tribu_reconcile(&self, id: &str, native_turn: &str, status: &str) -> Result<()> {
        if !matches!(status, "completed" | "failed" | "interrupted") {
            return Ok(());
        }
        self.tribu_native_turn(id, native_turn, Some(status))?;
        self.conn.lock().expect("store mutex poisoned").execute(
            "UPDATE tribu_admissions SET state=?,updated_at=? WHERE id=? AND state='undetermined'",
            params![status, now_string(), id],
        )?;
        Ok(())
    }
    pub(super) fn init_tribu(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS tribu_admissions (
            id TEXT PRIMARY KEY, chat_id INTEGER NOT NULL, topic_id INTEGER NOT NULL,
            source TEXT, record TEXT NOT NULL, state TEXT NOT NULL,
            local_turn INTEGER, native_thread TEXT, native_turn TEXT,
            terminal TEXT, submitted INTEGER NOT NULL DEFAULT 0, deadline_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
        ); CREATE UNIQUE INDEX IF NOT EXISTS tribu_original_destination
          ON tribu_admissions(source,chat_id,topic_id) WHERE source IS NOT NULL;",
        )?;
        // No worker survived restart. Queued work never reached native submission;
        // keep it visible but require another explicit request instead of replaying it.
        conn.execute("UPDATE tribu_admissions SET state=CASE WHEN terminal IN ('completed','failed','interrupted') THEN terminal WHEN submitted=0 THEN 'withdrawn-restart' ELSE 'undetermined' END,updated_at=?1 WHERE state IN ('queued','reserved','running')", [now_string()])?;
        Ok(())
    }

    pub fn tribu_admission(&self, id: &str) -> Result<Option<TribuAdmission>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT id,state FROM tribu_admissions WHERE id=?",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
        .map(|(id, state)| Ok(TribuAdmission { id, state }))
        .transpose()
    }

    pub fn tribu_check_thread(&self, session: &SessionRecord) -> Result<()> {
        let pin = self.bot_state_value(&tribu_thread_key(session.key))?;
        if let Some(pin) = pin {
            if session.codex_thread_id.as_deref() != Some(pin.as_str()) {
                bail!("Tribu native conversation binding differs from its preparation pin");
            }
        } else if session.codex_thread_id.is_some() || !session.force_fresh_thread {
            bail!("Tribu must begin with a new dedicated native thread");
        }
        Ok(())
    }

    pub fn tribu_native_turn(&self, id: &str, turn: &str, terminal: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let old = conn
            .query_row(
                "SELECT native_turn FROM tribu_admissions WHERE id=?",
                [id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        if old.as_deref().is_some_and(|p| p != turn) {
            bail!("Tribu native turn changed unexpectedly");
        }
        conn.execute("UPDATE tribu_admissions SET native_turn=?,terminal=COALESCE(?,terminal),updated_at=? WHERE id=?",params![turn,terminal,now_string(),id])?;
        Ok(())
    }

    /// Current integrated originals, separate from legacy dedicated admission state.
    pub fn tribu_integrated_status(&self, key: SessionKey) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut query = conn.prepare("SELECT c.id,c.phase,c.native_thread,c.local_turn,json_extract(c.doc,'$.tribu_source.record.id'),json_extract(c.doc,'$.tribu_source.record.revision') FROM conversation_inputs c JOIN sessions s ON s.id=c.session_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND json_extract(c.doc,'$.tribu_source') IS NOT NULL ORDER BY c.rowid DESC LIMIT 20")?;
        let recent = query
            .query_map(params![key.chat_id, key.thread_id], |r| {
                Ok(json!({
                    "id":r.get::<_,String>(0)?, "state":r.get::<_,String>(1)?,
                    "native_thread":r.get::<_,String>(2)?, "local_turn":r.get::<_,Option<i64>>(3)?,
                    "source_id":r.get::<_,String>(4)?, "revision":r.get::<_,String>(5)?
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"mode":"interaction","paused":paused_on(&conn,key)?,"recent":recent}))
    }

    pub fn tribu_status(&self, key: SessionKey) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let paused = conn
            .query_row(
                "SELECT value FROM bot_state WHERE key=?",
                [tribu_pause_key(key)],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|v| v == "true");
        let mut statement=conn.prepare("SELECT id,state,native_thread,native_turn,terminal FROM tribu_admissions WHERE chat_id=? AND topic_id=? ORDER BY created_at DESC LIMIT 20")?;
        let rows=statement.query_map(params![key.chat_id,key.thread_id],|r|Ok(json!({"id":r.get::<_,String>(0)?,"state":r.get::<_,String>(1)?,"native_thread":r.get::<_,Option<String>>(2)?,"native_turn":r.get::<_,Option<String>>(3)?,"terminal":r.get::<_,Option<String>>(4)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let unknown:i64=conn.query_row("SELECT COUNT(*) FROM tribu_admissions WHERE chat_id=? AND topic_id=? AND state='undetermined'",params![key.chat_id,key.thread_id],|r|r.get(0))?;
        Ok(json!({"paused":paused,"undetermined_count":unknown,"recent":rows}))
    }
}

fn tribu_pause_key(key: SessionKey) -> String {
    format!("tribu_pause:{}:{}", key.chat_id, key.thread_id)
}
fn tribu_thread_key(key: SessionKey) -> String {
    format!("tribu_thread:{}:{}", key.chat_id, key.thread_id)
}
