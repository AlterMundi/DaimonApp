//! Repetition guard: per-topic memory of outgoing assistant replies and the
//! durable episodes ("trips") opened when a session keeps sending the same
//! reply. Detection is `crate::repetition`; the actions that stop the loop
//! run in `app::repetition_guard`. A suppressed reply is retained here (text
//! and time) and is never published to Telegram or the web.
use super::*;

impl Store {
    pub(super) fn init_repetition_guard(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS topic_repetition_replies(
                   id INTEGER PRIMARY KEY AUTOINCREMENT,chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,
                   at INTEGER NOT NULL,source TEXT NOT NULL,normalized TEXT NOT NULL,human_mark INTEGER NOT NULL,
                   suppressed_by TEXT,body TEXT,after_prompt INTEGER NOT NULL DEFAULT 0,excerpt TEXT);
                 CREATE INDEX IF NOT EXISTS topic_repetition_replies_topic
                   ON topic_repetition_replies(chat_id,thread_id,id);
                 CREATE TABLE IF NOT EXISTS topic_repetition_trips(
                   id TEXT PRIMARY KEY,chat_id INTEGER NOT NULL,thread_id INTEGER NOT NULL,
                   human_id INTEGER NOT NULL,rule TEXT NOT NULL,replies INTEGER NOT NULL,
                   similarity REAL NOT NULL,source TEXT NOT NULL,human_mark INTEGER NOT NULL,
                   opened_at INTEGER NOT NULL,stop_state TEXT NOT NULL DEFAULT 'pending',
                   stop_receipt TEXT,native_stop TEXT,suppressed INTEGER NOT NULL DEFAULT 0,
                   resolved_at INTEGER,resolution TEXT,resolved_reply INTEGER);
                 CREATE UNIQUE INDEX IF NOT EXISTS topic_repetition_trips_open
                   ON topic_repetition_trips(chat_id,thread_id) WHERE resolved_at IS NULL;",
            )?;
        super::add_column_if_missing(
            &conn,
            "topic_repetition_replies",
            "after_prompt",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        super::add_column_if_missing(&conn, "topic_repetition_replies", "excerpt", "TEXT")?;
        Ok(())
    }
}
