//! Tables of functions this engine no longer has: the Nexus route, `/merge`
//! and the team board. Nothing writes them. An older store keeps its rows, and
//! they still decide three things, each read here or named here:
//!
//! - `nexus_bindings`: a topic that was bound to one native thread on purpose
//!   never takes another one of its directory ([`Store::retired_binding`]).
//! - `nexus_input_context`: an input written for one thread, and sent late,
//!   goes only to that thread ([`Store::retired_input_target`]).
//! - `merge_legs`: a turn that carried a context packet is not sent again by
//!   `/retry` (`Store::retry_request_for_turn`).
//!
//! `src/continuity.rs` carries the rows of a topic in its bundle and restores
//! them whole, and `scripts/topic_acceptance.py` counts `team_tasks`.

use super::*;

impl Store {
    pub(super) fn init_retired_tables(&self) -> Result<()> {
        self.conn.lock().expect("store mutex poisoned").execute_batch(
            "CREATE TABLE IF NOT EXISTS nexus_input_context(update_id INTEGER PRIMARY KEY REFERENCES incoming_updates(update_id), target TEXT NOT NULL, capture TEXT, captured_at TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS nexus_bindings(table_id TEXT NOT NULL,author_ref TEXT NOT NULL,doc TEXT NOT NULL,PRIMARY KEY(table_id,author_ref));
             CREATE TABLE IF NOT EXISTS nexus_requests(id TEXT PRIMARY KEY,doc TEXT NOT NULL,phase TEXT NOT NULL,dispatch_id TEXT,local_turn INTEGER,native_turn TEXT,instance_id TEXT NOT NULL,reason TEXT,echo_attempted INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS nexus_executions(local_turn INTEGER NOT NULL,native_turn TEXT NOT NULL,terminal TEXT,reply TEXT NOT NULL DEFAULT '',PRIMARY KEY(local_turn,native_turn));
             CREATE TABLE IF NOT EXISTS nexus_receipts(id INTEGER PRIMARY KEY,request_id TEXT NOT NULL,status TEXT NOT NULL,doc TEXT NOT NULL,sent INTEGER NOT NULL DEFAULT 0,UNIQUE(request_id,status));
             CREATE TABLE IF NOT EXISTS merge_operations(id TEXT PRIMARY KEY,origin_session INTEGER NOT NULL,requester INTEGER NOT NULL,update_id INTEGER NOT NULL UNIQUE,doc TEXT NOT NULL,phase TEXT NOT NULL,instance_id TEXT NOT NULL,created_at TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS merge_legs(id TEXT PRIMARY KEY,operation TEXT NOT NULL REFERENCES merge_operations(id),target TEXT NOT NULL,packet TEXT NOT NULL,phase TEXT NOT NULL,local_turn INTEGER,native_turn TEXT,reply TEXT,reason TEXT,instance_id TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS merge_executions(local_turn INTEGER NOT NULL,native_turn TEXT NOT NULL,reply TEXT,terminal TEXT,PRIMARY KEY(local_turn,native_turn));
             CREATE TABLE IF NOT EXISTS team_tasks(human_id INTEGER NOT NULL,chat_id INTEGER NOT NULL,id INTEGER NOT NULL,
               subject TEXT NOT NULL,description TEXT NOT NULL,owner_topic INTEGER,blocked_by TEXT NOT NULL,
               status TEXT NOT NULL CHECK(status IN ('pending','in_progress','completed','failed')),
               result TEXT,created_by_topic INTEGER NOT NULL,revision INTEGER NOT NULL,updated_at TEXT NOT NULL,
               PRIMARY KEY(human_id,chat_id,id));
             CREATE TABLE IF NOT EXISTS team_task_marks(human_id INTEGER NOT NULL,chat_id INTEGER NOT NULL,
               high INTEGER NOT NULL,PRIMARY KEY(human_id,chat_id));",
        )?;
        Ok(())
    }

    /// A topic somebody bound to its native thread on purpose.
    pub(crate) fn retired_binding(&self, key: SessionKey) -> Result<bool> {
        Ok(self.conn.lock().expect("store mutex poisoned").query_row(
            "SELECT EXISTS(SELECT 1 FROM nexus_bindings
                 WHERE json_extract(doc,'$.target.chat_id')=?1
                   AND json_extract(doc,'$.target.topic_id')=?2)",
            params![key.chat_id, key.thread_id],
            |r| r.get(0),
        )?)
    }

    /// Refuses an input that was written for another topic, person or native
    /// thread than the ones it would reach now.
    pub(crate) fn retired_input_target(
        &self,
        update: Option<i64>,
        key: SessionKey,
        human: i64,
    ) -> Result<()> {
        let moved: bool = self.conn.lock().expect("store mutex poisoned").query_row(
            "SELECT EXISTS(SELECT 1 FROM nexus_input_context c WHERE c.update_id=?1
               AND NOT EXISTS(SELECT 1 FROM sessions s
                 WHERE s.chat_id=?2 AND s.thread_id=?3 AND s.creator_user_id=?4
                   AND s.force_fresh_thread=0
                   AND s.chat_id=json_extract(c.target,'$.chat_id')
                   AND s.thread_id=json_extract(c.target,'$.topic_id')
                   AND s.creator_user_id=json_extract(c.target,'$.human_user_id')
                   AND s.codex_thread_id=json_extract(c.target,'$.native_thread_id')))",
            params![update, key.chat_id, key.thread_id, human],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            !moved,
            "The conversation this input was written for changed; it was not sent"
        );
        Ok(())
    }
}
