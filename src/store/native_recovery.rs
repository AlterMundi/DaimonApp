//! Observation checkpoints are independent of native execution and Telegram receipts.
use super::*;

impl Store {
    pub(super) fn init_native_recovery(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let baseline_exists:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='native_recovery_baseline')",[],|r|r.get(0))?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS native_input_receipts(update_id INTEGER PRIMARY KEY REFERENCES incoming_updates(update_id),native_thread TEXT NOT NULL,native_turn TEXT NOT NULL,observed_at TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS native_input_receipts_by_turn ON native_input_receipts(native_thread,native_turn);
             CREATE TABLE IF NOT EXISTS native_collections(local_turn INTEGER PRIMARY KEY REFERENCES turns(id),anchor TEXT NOT NULL,first_turn TEXT NOT NULL,client_id TEXT,phase TEXT NOT NULL DEFAULT 'open',checked_at TEXT NOT NULL DEFAULT '',detail TEXT NOT NULL DEFAULT '');
             CREATE INDEX IF NOT EXISTS native_collection_physical ON native_collections(first_turn,local_turn);
             CREATE TABLE IF NOT EXISTS native_recovery_baseline(native_thread TEXT NOT NULL,native_turn TEXT NOT NULL,item_id TEXT NOT NULL,PRIMARY KEY(native_thread,native_turn,item_id));"
        )?;
        if !baseline_exists {
            // Pre-upgrade canonical items have legacy/unknown Telegram receipts.
            // Freeze their IDs atomically; a later collector must not resend them.
            tx.execute("INSERT INTO native_recovery_baseline SELECT native_thread,native_turn,item_id FROM interaction_native_messages",[])?;
        }
        // Existing explicit local session removal cascades its turns. Retire
        // their outbound work in the same transaction; keep original ingress
        // and native acceptance receipts, which belong to the retained journal.
        tx.execute_batch("CREATE TRIGGER IF NOT EXISTS native_collection_turn_deleted BEFORE DELETE ON turns BEGIN
            DELETE FROM topic_publication_parts WHERE publication IN (SELECT id FROM topic_publications WHERE local_turn=OLD.id);
            DELETE FROM topic_publications WHERE local_turn=OLD.id;
            DELETE FROM direct_topic_turns WHERE local_turn=OLD.id;
            DELETE FROM topic_projection_turns WHERE local_turn=OLD.id;
            DELETE FROM native_collections WHERE local_turn=OLD.id;
            END;")?;
        tx.commit()?;
        Ok(())
    }
}
