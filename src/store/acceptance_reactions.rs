//! Stage two of the visible Telegram receipt: the selected harness natively
//! accepted a human's Telegram original (the model has it and is preparing
//! its reply). Stage one, the Gateway receipt, is set at ingress.
//!
//! SQLite triggers on the existing acceptance receipts are the only writer,
//! so every harness path records the acceptance in the same transaction as
//! its receipt: Codex native input receipts, and the native acceptance of a
//! direct original routed to Claude (SDK or console), Codex, Antigravity,
//! Muse or another ACP worker, and the native acceptance (or accepted steer)
//! of a Telegram original of a Claude-served general. Each message is
//! reacted to at most once.
use super::*;

/// Acceptances older than this are not shown: a late reaction after the
/// reply would misreport the stage.
const FRESH_MINUTES: i64 = 10;

impl Store {
    pub(super) fn init_acceptance_reactions(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(ACCEPTANCE_REACTIONS_SCHEMA)?;
        Ok(())
    }

    /// Claim the unsent fresh acceptances once; older rows are pruned.
    pub(crate) fn claim_acceptance_reactions(&self) -> Result<Vec<(i64, i64)>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let now = chrono::Utc::now();
        let fresh = (now - chrono::Duration::minutes(FRESH_MINUTES))
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string();
        let stale = (now - chrono::Duration::days(2))
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string();
        conn.execute(
            "DELETE FROM telegram_acceptance_reactions WHERE observed_at<?1",
            [&stale],
        )?;
        conn.execute(
            "DELETE FROM general_telegram_originals WHERE created_at<?1",
            [&stale],
        )?;
        let mut claim = conn.prepare_cached(
            "UPDATE telegram_acceptance_reactions SET claimed_at=?1
             WHERE claimed_at IS NULL AND observed_at>=?2
             RETURNING chat_id,message_id",
        )?;
        let rows = claim
            .query_map(
                params![now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(), fresh],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?;
        Ok(rows)
    }

    /// Remember the Telegram update of a Claude-served general's original,
    /// before it is captured, so its native acceptance can react to it.
    pub(crate) fn general_telegram_origin(&self, input: &str, update: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT OR IGNORE INTO general_telegram_originals(input_id,update_id,created_at)
             VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
            params![input, update],
        )?;
        Ok(())
    }
}

const ACCEPTANCE_REACTIONS_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS telegram_acceptance_reactions(
    chat_id INTEGER NOT NULL,
    message_id INTEGER NOT NULL,
    observed_at TEXT NOT NULL,
    claimed_at TEXT,
    PRIMARY KEY(chat_id,message_id));
CREATE TRIGGER IF NOT EXISTS acceptance_reaction_native_input_receipts
AFTER INSERT ON native_input_receipts BEGIN
    INSERT OR IGNORE INTO telegram_acceptance_reactions(chat_id,message_id,observed_at)
    SELECT json_extract(i.payload_json,'$.message.chat.id'),json_extract(i.payload_json,'$.message.message_id'),
           strftime('%Y-%m-%dT%H:%M:%fZ','now')
    FROM incoming_updates i
    WHERE i.update_id=NEW.update_id AND json_valid(i.payload_json)
      AND json_extract(i.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(i.payload_json,'$.message.message_id') IS NOT NULL;
END;
CREATE TRIGGER IF NOT EXISTS acceptance_reaction_interaction_instructions
AFTER UPDATE OF phase,doc ON interaction_instructions
WHEN json_valid(NEW.doc) AND (
    (json_extract(NEW.doc,'$.native_input_accepted')=1
     AND coalesce(json_extract(CASE WHEN json_valid(OLD.doc) THEN OLD.doc END,'$.native_input_accepted'),0)=0)
    OR (NEW.phase='accepted' AND OLD.phase IS NOT 'accepted'))
BEGIN
    INSERT OR IGNORE INTO telegram_acceptance_reactions(chat_id,message_id,observed_at)
    SELECT json_extract(NEW.doc,'$.origin.chat_id'),json_extract(NEW.doc,'$.origin.message_id'),
           strftime('%Y-%m-%dT%H:%M:%fZ','now')
    WHERE json_extract(NEW.doc,'$.origin.message_id') IS NOT NULL
      AND json_extract(NEW.doc,'$.origin.chat_id')=json_extract(NEW.doc,'$.target.chat_id')
      AND json_extract(NEW.doc,'$.origin.thread_id')=json_extract(NEW.doc,'$.target.thread_id');
END;
CREATE TABLE IF NOT EXISTS general_telegram_originals(
    input_id TEXT PRIMARY KEY,
    update_id INTEGER NOT NULL,
    created_at TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS acceptance_reaction_general_telegram_originals
AFTER UPDATE OF phase,doc ON conversation_inputs
WHEN json_valid(NEW.doc) AND (
    (json_extract(NEW.doc,'$.native_input_accepted')=1
     AND coalesce(json_extract(CASE WHEN json_valid(OLD.doc) THEN OLD.doc END,'$.native_input_accepted'),0)=0)
    OR (NEW.phase='accepted' AND OLD.phase IS NOT 'accepted'))
BEGIN
    INSERT OR IGNORE INTO telegram_acceptance_reactions(chat_id,message_id,observed_at)
    SELECT json_extract(i.payload_json,'$.message.chat.id'),json_extract(i.payload_json,'$.message.message_id'),
           strftime('%Y-%m-%dT%H:%M:%fZ','now')
    FROM general_telegram_originals o JOIN incoming_updates i ON i.update_id=o.update_id
    WHERE o.input_id=NEW.id AND json_valid(i.payload_json)
      AND json_extract(i.payload_json,'$.message.from.id')=NEW.human_id
      AND json_extract(i.payload_json,'$.message.chat.id') IS NOT NULL
      AND json_extract(i.payload_json,'$.message.message_id') IS NOT NULL;
END;
";

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, params};

    fn fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,payload_json TEXT NOT NULL);
             CREATE TABLE native_input_receipts(update_id INTEGER PRIMARY KEY,native_thread TEXT NOT NULL,native_turn TEXT NOT NULL,observed_at TEXT NOT NULL);
             CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,phase TEXT NOT NULL,doc TEXT NOT NULL);
             CREATE TABLE conversation_inputs(id TEXT PRIMARY KEY,human_id INTEGER NOT NULL,phase TEXT NOT NULL,doc TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute_batch(super::ACCEPTANCE_REACTIONS_SCHEMA)
            .unwrap();
        conn
    }

    fn reactions(conn: &Connection) -> Vec<(i64, i64)> {
        let mut rows = conn
            .prepare(
                "SELECT chat_id,message_id FROM telegram_acceptance_reactions ORDER BY message_id",
            )
            .unwrap();
        rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn codex_native_input_receipt_records_one_acceptance() {
        let conn = fixture();
        conn.execute(
            "INSERT INTO incoming_updates VALUES(7,?1)",
            [r#"{"message":{"chat":{"id":100},"message_id":55,"message_thread_id":3}}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO native_input_receipts VALUES(7,'thread','turn','now')",
            [],
        )
        .unwrap();
        assert_eq!(reactions(&conn), vec![(100, 55)]);
    }

    #[test]
    fn general_telegram_original_acceptance_and_accepted_steer_record_once() {
        let conn = fixture();
        conn.execute_batch(
            r#"INSERT INTO incoming_updates VALUES
                 (8,'{"message":{"chat":{"id":100},"message_id":70,"from":{"id":100}}}'),
                 (9,'{"message":{"chat":{"id":100},"message_id":71,"from":{"id":100}}}'),
                 (10,'{"message":{"chat":{"id":100},"message_id":72,"from":{"id":999}}}');
               INSERT INTO general_telegram_originals VALUES('t1',8,'now'),('t2',9,'now'),('t3',10,'now');
               INSERT INTO conversation_inputs VALUES
                 ('t1',100,'sending','{}'),('t2',100,'steering','{}'),('t3',100,'sending','{}'),
                 ('app',100,'sending','{}');"#,
        )
        .unwrap();
        // Dispatch alone is not native acceptance.
        conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.local_turn',1)",
            [],
        )
        .unwrap();
        assert!(reactions(&conn).is_empty());
        conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.native_input_accepted',json('true'))
             WHERE id IN ('t1','t3','app')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE conversation_inputs SET phase='accepted' WHERE id='t2'",
            [],
        )
        .unwrap();
        // Repeated receipts and later phases add nothing; another sender's
        // update and an app original are never reacted to.
        conn.execute(
            "UPDATE conversation_inputs SET phase='claude_replied',
               doc=json_set(doc,'$.native_input_accepted',json('true'))",
            [],
        )
        .unwrap();
        assert_eq!(reactions(&conn), vec![(100, 70), (100, 71)]);
    }

    #[test]
    fn portable_direct_acceptance_records_once_and_relays_do_not() {
        let conn = fixture();
        let direct = r#"{"origin":{"chat_id":100,"thread_id":3,"message_id":60},"target":{"chat_id":100,"thread_id":3}}"#;
        let relayed = r#"{"origin":{"chat_id":100,"thread_id":1,"message_id":61},"target":{"chat_id":100,"thread_id":3}}"#;
        conn.execute(
            "INSERT INTO interaction_instructions VALUES('a','submitting',?1)",
            [direct],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO interaction_instructions VALUES('b','submitting',?1)",
            [relayed],
        )
        .unwrap();
        // Preparation alone is not native acceptance.
        conn.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_thread','n')",
            [],
        )
        .unwrap();
        assert!(reactions(&conn).is_empty());
        conn.execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true'))",
            [],
        )
        .unwrap();
        conn.execute("UPDATE interaction_instructions SET phase='accepted'", [])
            .unwrap();
        assert_eq!(reactions(&conn), vec![(100, 60)]);
    }

    #[test]
    fn claim_returns_each_fresh_acceptance_once() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store =
            crate::store::Store::open(file.path(), &[100], &super::super::tests::defaults())
                .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO telegram_acceptance_reactions(chat_id,message_id,observed_at) VALUES(100,1,strftime('%Y-%m-%dT%H:%M:%fZ','now')),(100,2,'2000-01-01T00:00:00.000Z')",
                params![],
            )
            .unwrap();
        assert_eq!(store.claim_acceptance_reactions().unwrap(), vec![(100, 1)]);
        assert!(store.claim_acceptance_reactions().unwrap().is_empty());
    }
}
