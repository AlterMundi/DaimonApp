//! The attributed maintenance writer hold of one conversation (#1829).
//!
//! `native_writer_hold:CHAT:THREAD` already fences every writer of the
//! conversation (`maintenance_writer_held_on`): fresh turns, inputs, goals
//! and publication admission. Until now only migrations wrote it. These two
//! operations let a named cutover place and lift that one row, and nothing
//! else: a human Stop, its operation and its epoch are never read for
//! writing or changed here, so a Stop outlives any acquire/release pair.
//! See docs/interaction-matrix.md, "Maintenance writer hold".
use super::*;
use anyhow::bail;
use serde_json::{Value, json};

const SCHEMA: &str = "telecodex.maintenance-writer-hold/v1";

fn hold_key(key: SessionKey) -> String {
    format!("native_writer_hold:{}:{}", key.chat_id, key.thread_id)
}

/// A cutover id is an operator-chosen label: bounded, printable, no spaces.
fn valid_cutover_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// The cutover id a stored hold names, if it is an attributed hold. A hold
/// written by anything else (a migration, a retired topic) names none and
/// can be neither adopted nor released here.
fn cutover_of(value: &str) -> Option<String> {
    let v: Value = serde_json::from_str(value).ok()?;
    (v.get("schema")?.as_str()? == SCHEMA)
        .then(|| v.get("cutover_id")?.as_str().map(str::to_owned))
        .flatten()
}

fn read_on(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM bot_state WHERE key=?1", [key], |r| {
            r.get(0)
        })
        .optional()?)
}

fn reply(key: SessionKey, state: &str, changed: bool, stored: Option<String>) -> Result<Value> {
    let hold = stored
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()?;
    Ok(json!({
        "chat_id": key.chat_id,
        "thread_id": key.thread_id,
        "state": state,
        "changed": changed,
        // Read back from the store after the transaction committed.
        "hold": hold,
    }))
}

impl Store {
    /// Place the attributed hold, or confirm the same cutover already holds.
    pub(crate) fn maintenance_writer_hold_acquire(
        &self,
        key: SessionKey,
        cutover_id: &str,
        actor: &str,
        now_ms: i64,
    ) -> Result<Value> {
        anyhow::ensure!(valid_cutover_id(cutover_id), "Invalid cutover id");
        let stored = hold_key(key);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let known: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE chat_id=?1 AND thread_id=?2)",
            params![key.chat_id, key.thread_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(known, "Unknown conversation");
        let changed = match read_on(&tx, &stored)? {
            Some(value) if cutover_of(&value).as_deref() == Some(cutover_id) => false,
            Some(_) => bail!("Another maintenance operation holds this conversation"),
            None => {
                let value = json!({
                    "schema": SCHEMA,
                    "cutover_id": cutover_id,
                    "actor": actor,
                    "acquired_at_ms": now_ms,
                });
                tx.execute(
                    "INSERT INTO bot_state(key,value) VALUES(?1,?2)",
                    params![stored, value.to_string()],
                )?;
                true
            }
        };
        tx.commit()?;
        let back = read_on(&conn, &stored)?;
        anyhow::ensure!(
            back.as_deref().and_then(cutover_of).as_deref() == Some(cutover_id),
            "Maintenance writer hold did not read back"
        );
        reply(key, "held", changed, back)
    }

    /// Lift the hold only if this cutover placed it. Absent is success, so a
    /// repeated release after a lost reply is harmless.
    pub(crate) fn maintenance_writer_hold_release(
        &self,
        key: SessionKey,
        cutover_id: &str,
    ) -> Result<Value> {
        anyhow::ensure!(valid_cutover_id(cutover_id), "Invalid cutover id");
        let stored = hold_key(key);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = match read_on(&tx, &stored)? {
            None => false,
            Some(value) if cutover_of(&value).as_deref() == Some(cutover_id) => {
                tx.execute("DELETE FROM bot_state WHERE key=?1", [&stored])?;
                true
            }
            Some(_) => bail!("This conversation's maintenance hold belongs to another operation"),
        };
        tx.commit()?;
        let back = read_on(&conn, &stored)?;
        anyhow::ensure!(
            back.is_none(),
            "Maintenance writer hold did not read back as released"
        );
        reply(key, "released", changed, back)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store, SessionKey) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("app.sqlite"),
            &[100, 200],
            &crate::store::tests::defaults(),
        )
        .unwrap();
        let key = SessionKey::new(100, Some(1));
        store
            .ensure_session(key, 100, &crate::store::tests::defaults())
            .unwrap();
        (dir, store, key)
    }

    #[test]
    fn acquire_is_attributed_idempotent_and_exclusive() {
        let (_dir, store, key) = store();
        let first = store
            .maintenance_writer_hold_acquire(key, "cutover-1829:a", "owner-socket:human:100", 7)
            .unwrap();
        assert_eq!(first["changed"], true);
        assert_eq!(first["hold"]["cutover_id"], "cutover-1829:a");
        assert_eq!(first["hold"]["actor"], "owner-socket:human:100");
        assert_eq!(first["hold"]["acquired_at_ms"], 7);
        assert!(store.maintenance_writer_held(key).unwrap());
        // A repeat keeps the original attribution and time.
        let again = store
            .maintenance_writer_hold_acquire(key, "cutover-1829:a", "other", 9)
            .unwrap();
        assert_eq!(again["changed"], false);
        assert_eq!(again["hold"], first["hold"]);
        let other = store
            .maintenance_writer_hold_acquire(key, "cutover-1829:b", "owner-socket:human:100", 9)
            .unwrap_err();
        assert!(other.to_string().contains("Another maintenance operation"));
        for bad in ["", "has space", &"x".repeat(129)] {
            assert!(
                store
                    .maintenance_writer_hold_acquire(key, bad, "a", 1)
                    .is_err()
            );
        }
        assert!(
            store
                .maintenance_writer_hold_acquire(SessionKey::new(100, Some(99)), "c", "a", 1)
                .is_err()
        );
    }

    /// Review of #1862: an earlier release's continuity exporter refuses
    /// every table it does not classify, so opening the Gateway store must
    /// not add the entry journal's publication hold table (or its guard).
    /// Before, the shared journal init created it here too.
    #[test]
    fn opening_the_gateway_store_adds_nothing_an_earlier_exporter_refuses() {
        let (_dir, store, _key) = store();
        let conn = store.conn.lock().unwrap();
        let found: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name LIKE 'conversation_matrix_publication_hold%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(found, 0);
    }

    #[test]
    fn foreign_holds_are_neither_adopted_nor_released() {
        let (_dir, store, key) = store();
        store
            .save_bot_state("native_writer_hold:100:1", "retired-topic:fixture")
            .unwrap();
        assert!(
            store
                .maintenance_writer_hold_acquire(key, "c", "a", 1)
                .is_err()
        );
        assert!(store.maintenance_writer_hold_release(key, "c").is_err());
        assert_eq!(
            store
                .bot_state_value("native_writer_hold:100:1")
                .unwrap()
                .as_deref(),
            Some("retired-topic:fixture")
        );
    }
}
