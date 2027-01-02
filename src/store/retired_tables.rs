//! Tables of functions this Gateway no longer has: the Nexus route, `/merge`
//! and the team board. Nothing here writes or reads them: they are made for the
//! release before, which opens the same store, and
//! `scripts/topic_acceptance.py` counts `team_tasks`.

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
}
