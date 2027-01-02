//! Transaction-local activity invalidation; no inference, polling or new event bus.
use super::*;

impl Store {
    pub(super) fn init_observer_freshness(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS interaction_observer_activity(
            session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,native_thread TEXT NOT NULL,
            revision INTEGER NOT NULL,PRIMARY KEY(session_id,native_thread));
            CREATE TABLE IF NOT EXISTS interaction_observer_checks(
            session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,native_thread TEXT NOT NULL,
            source_revision TEXT NOT NULL,activity_cut INTEGER NOT NULL,checked_at TEXT NOT NULL,instance_id TEXT NOT NULL,
            PRIMARY KEY(session_id,native_thread,source_revision));")?;
        // Static owning-table triggers only maintain a derived counter. Each
        // bump commits or rolls back with its original evidence transaction.
        for (name, table, event, condition, session, native) in [
            (
                "message_insert",
                "interaction_native_messages",
                "AFTER INSERT",
                "",
                "(SELECT session_id FROM turns WHERE id=NEW.local_turn)",
                "NEW.native_thread",
            ),
            (
                "message_delete",
                "interaction_native_messages",
                "BEFORE DELETE",
                "",
                "(SELECT session_id FROM turns WHERE id=OLD.local_turn)",
                "OLD.native_thread",
            ),
            (
                "input_insert",
                "interaction_instructions",
                "AFTER INSERT",
                "",
                "NEW.session_id",
                "s.codex_thread_id",
            ),
            (
                "input_update",
                "interaction_instructions",
                "AFTER UPDATE",
                "WHEN NEW.phase IS NOT OLD.phase OR NEW.doc IS NOT OLD.doc",
                "NEW.session_id",
                "s.codex_thread_id",
            ),
            (
                "turn_insert",
                "turns",
                "AFTER INSERT",
                "",
                "NEW.session_id",
                "COALESCE(NEW.native_thread_id,s.codex_thread_id)",
            ),
            (
                "turn_update",
                "turns",
                "AFTER UPDATE",
                "WHEN NEW.status IS NOT OLD.status OR NEW.native_thread_id IS NOT OLD.native_thread_id OR NEW.prompt IS NOT OLD.prompt OR NEW.assistant_text IS NOT OLD.assistant_text",
                "NEW.session_id",
                "COALESCE(NEW.native_thread_id,s.codex_thread_id)",
            ),
            (
                "turn_delete",
                "turns",
                "BEFORE DELETE",
                "",
                "OLD.session_id",
                "COALESCE(OLD.native_thread_id,s.codex_thread_id)",
            ),
            (
                "pending_insert",
                "human_interactions",
                "AFTER INSERT",
                "",
                "NEW.session_id",
                "NEW.native_thread",
            ),
            (
                "pending_update",
                "human_interactions",
                "AFTER UPDATE",
                "WHEN NEW.state IS NOT OLD.state OR NEW.payload_json IS NOT OLD.payload_json",
                "NEW.session_id",
                "NEW.native_thread",
            ),
            (
                "pending_delete",
                "human_interactions",
                "BEFORE DELETE",
                "",
                "OLD.session_id",
                "OLD.native_thread",
            ),
        ] {
            conn.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS interaction_observer_{name} {event} ON {table} {condition} BEGIN
                INSERT INTO interaction_observer_activity(session_id,native_thread,revision)
                SELECT s.id,{native},1 FROM sessions s WHERE s.id={session} AND {native} IS NOT NULL
                ON CONFLICT(session_id,native_thread) DO UPDATE SET revision=revision+1;
                END;"))?;
        }
        Ok(())
    }
}
