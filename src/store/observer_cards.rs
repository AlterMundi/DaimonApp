//! Derived operational summaries with retained originals and atomic revision/cursor commits.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObserverCard {
    pub revision: i64,
    pub native: String,
    pub source_revision: String,
    pub boundary: Option<String>,
    pub policy: String,
    pub summary: String,
    pub supports: Vec<usize>,
    pub gap: bool,
    pub bounded: bool,
    pub observed_at: String,
    pub committed_at: String,
}

pub(super) fn binding(conn: &Connection, key: SessionKey, human: i64, native: &str) -> Result<i64> {
    conn.query_row("SELECT s.id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3 AND u.allowed=1 AND s.codex_thread_id=?4",
        params![key.chat_id,key.thread_id,human,native],|r|r.get(0))
        .optional()?.context("Observer source is no longer an owned native binding")
}

// Original observer evidence survives logical session removal, like the
// existing routed request ledger. Retained session IDs are never reassigned.
fn migrate_retained_observer_history(conn: &mut Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA foreign_key_list(interaction_observer_attempts)")?;
    let session_fk = stmt
        .query_map([], |r| r.get::<_, String>(2))?
        .collect::<std::result::Result<Vec<_>, _>>()?
        .iter()
        .any(|table| table == "sessions");
    drop(stmt);
    if !session_fk {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch("CREATE TABLE interaction_observer_attempts_retained(
        id TEXT PRIMARY KEY,session_id INTEGER NOT NULL,human_id INTEGER NOT NULL,
        native_thread TEXT NOT NULL,source_revision TEXT NOT NULL,policy TEXT NOT NULL,
        expected_revision INTEGER NOT NULL,source_doc TEXT NOT NULL,observed_at TEXT NOT NULL,
        phase TEXT NOT NULL,instance_id TEXT NOT NULL);
        INSERT INTO interaction_observer_attempts_retained SELECT * FROM interaction_observer_attempts;
        CREATE TABLE interaction_observer_cards_retained(
        session_id INTEGER NOT NULL,native_thread TEXT NOT NULL,revision INTEGER NOT NULL,
        attempt_id TEXT NOT NULL UNIQUE REFERENCES interaction_observer_attempts_retained(id),
        doc TEXT NOT NULL,PRIMARY KEY(session_id,native_thread,revision));
        INSERT INTO interaction_observer_cards_retained SELECT * FROM interaction_observer_cards;
        DROP TABLE interaction_observer_cards;
        DROP TABLE interaction_observer_attempts;
        ALTER TABLE interaction_observer_attempts_retained RENAME TO interaction_observer_attempts;
        ALTER TABLE interaction_observer_cards_retained RENAME TO interaction_observer_cards;
        CREATE INDEX interaction_observer_source ON interaction_observer_attempts(session_id,native_thread,source_revision,policy);
        CREATE UNIQUE INDEX interaction_observer_active ON interaction_observer_attempts(session_id,native_thread,source_revision,policy) WHERE phase='summarizing';")?;
    tx.commit()?;
    Ok(())
}

impl Store {
    pub(super) fn init_observer_cards(&self) -> Result<()> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch("CREATE TABLE IF NOT EXISTS interaction_observer_attempts(
            id TEXT PRIMARY KEY,session_id INTEGER NOT NULL,human_id INTEGER NOT NULL,
            native_thread TEXT NOT NULL,source_revision TEXT NOT NULL,policy TEXT NOT NULL,
            expected_revision INTEGER NOT NULL,source_doc TEXT NOT NULL,observed_at TEXT NOT NULL,
            phase TEXT NOT NULL,instance_id TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS interaction_observer_source
              ON interaction_observer_attempts(session_id,native_thread,source_revision,policy);
            CREATE UNIQUE INDEX IF NOT EXISTS interaction_observer_active
              ON interaction_observer_attempts(session_id,native_thread,source_revision,policy) WHERE phase='summarizing';
            CREATE TABLE IF NOT EXISTS interaction_observer_cards(
              session_id INTEGER NOT NULL,native_thread TEXT NOT NULL,
              revision INTEGER NOT NULL,attempt_id TEXT NOT NULL UNIQUE REFERENCES interaction_observer_attempts(id),
              doc TEXT NOT NULL,PRIMARY KEY(session_id,native_thread,revision));")?;
        migrate_retained_observer_history(&mut conn)?;
        conn.execute("UPDATE interaction_observer_attempts SET phase='uncertain' WHERE phase='summarizing' AND instance_id!=?",[&self.instance_id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    #[test]
    fn legacy_session_links_migrate_without_losing_originals_or_blocking_session_removal() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE sessions(id INTEGER PRIMARY KEY AUTOINCREMENT);
            INSERT INTO sessions VALUES(1);
            CREATE TABLE interaction_observer_attempts(id TEXT PRIMARY KEY,session_id INTEGER NOT NULL REFERENCES sessions(id),human_id INTEGER NOT NULL,native_thread TEXT NOT NULL,source_revision TEXT NOT NULL,policy TEXT NOT NULL,expected_revision INTEGER NOT NULL,source_doc TEXT NOT NULL,observed_at TEXT NOT NULL,phase TEXT NOT NULL,instance_id TEXT NOT NULL);
            CREATE TABLE interaction_observer_cards(session_id INTEGER NOT NULL REFERENCES sessions(id),native_thread TEXT NOT NULL,revision INTEGER NOT NULL,attempt_id TEXT NOT NULL UNIQUE REFERENCES interaction_observer_attempts(id),doc TEXT NOT NULL,PRIMARY KEY(session_id,native_thread,revision));
            INSERT INTO interaction_observer_attempts VALUES('a',1,100,'native-source','source-one','policy',0,'{\"original\":\"retained\"}','observed','committed','old-instance');
            INSERT INTO interaction_observer_cards VALUES(1,'native-source',1,'a','{\"summary\":\"retained interpretation\"}');").unwrap();
        assert!(conn.execute("DELETE FROM sessions WHERE id=1", []).is_err());
        migrate_retained_observer_history(&mut conn).unwrap();
        migrate_retained_observer_history(&mut conn).unwrap();
        conn.execute("DELETE FROM sessions WHERE id=1", []).unwrap();
        let original: String = conn
            .query_row(
                "SELECT source_doc FROM interaction_observer_attempts",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let card: String = conn
            .query_row("SELECT doc FROM interaction_observer_cards", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&original).unwrap()["original"],
            "retained"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&card).unwrap()["summary"],
            "retained interpretation"
        );
        assert!(
            conn.prepare("PRAGMA foreign_key_check")
                .unwrap()
                .query([])
                .unwrap()
                .next()
                .unwrap()
                .is_none()
        );
    }
}
