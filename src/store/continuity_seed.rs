//! A one-time continuity block for the first Claude turn after a topic moved
//! to Claude from another harness.
//!
//! The owner stages the prepared seed (the latest Observer summary and the
//! bounded exchanges after it) under the migration ID. Gateway attaches it to
//! every eligible routed Claude turn of that session until one turn that
//! carried it completes; only then is it consumed. A retry or an unconfirmed
//! attempt carries the same seed again, so delivery is idempotent and never
//! depends on a lost acknowledgement. The seed is attributed source data: it
//! is never shown as human text and authorizes no replay.

use super::{Store, now_string};
use crate::models::SessionKey;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Largest seed Gateway accepts. It rides in the worker start frame next to
/// the original, the standing identity and the other startup context.
pub(crate) const CONTINUITY_SEED_MAX: usize = 32 * 1024;

/// Markers the workers use to delimit the original and this block.
const RESERVED_MARKERS: &[&str] = &[
    "[Gateway original ",
    "[Gateway continuity block",
    "[end Gateway continuity block]",
];

/// A staged seed, as attached to a Claude start frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContinuitySeed {
    pub migration_id: String,
    pub session_id: i64,
    pub sha256: String,
    pub text: String,
    /// The history an R3 import prepared (`origin = 'engine_history'`).
    pub history: bool,
}

/// The first words of the history block an R3 import prepares (core M5, C3
/// on the way back): the conversation's own record, served by the other
/// engine. Attributed context, so it rides on any work turn of the topic.
pub(crate) const ENGINE_HISTORY_HEADER: &str =
    "[History of this conversation while another engine served it";

impl ContinuitySeed {
    /// True for the history block of an R3 import (see `ENGINE_HISTORY_HEADER`).
    pub(crate) fn is_engine_history(&self) -> bool {
        self.history
    }

    /// The `continuitySeed` start-frame field.
    pub(crate) fn start_value(&self) -> Value {
        json!({"migrationId":self.migration_id,"sha256":self.sha256,"text":self.text})
    }
}

/// Bounded, marker-free text whose digest the owner named.
pub(crate) fn validate_seed(text: &str, sha256: &str) -> Result<()> {
    anyhow::ensure!(
        !text.trim().is_empty() && text.len() <= CONTINUITY_SEED_MAX && !text.contains('\0'),
        "Continuity seed must be 1-{CONTINUITY_SEED_MAX} bytes"
    );
    anyhow::ensure!(
        !RESERVED_MARKERS.iter().any(|marker| text.contains(marker)),
        "Continuity seed contains a reserved Gateway marker"
    );
    anyhow::ensure!(
        format!("{:x}", Sha256::digest(text.as_bytes())) == sha256,
        "Continuity seed digest does not match"
    );
    Ok(())
}

/// The text of the seed that the next Claude turn of this session would carry,
/// read only: what `pending_continuity_seed` selects, with one that a completed
/// turn already carried left out as it does.
pub(crate) fn staged_continuity_seed_on(
    conn: &Connection,
    key: SessionKey,
    session: i64,
) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT s.text FROM claude_continuity_seeds s
              WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.session_id=?3 AND s.state='pending'
                AND NOT EXISTS(SELECT 1 FROM claude_continuity_seed_deliveries d
                  JOIN turns t ON t.id=d.local_turn
                  WHERE d.migration_id=s.migration_id AND t.status='completed')",
            params![key.chat_id, key.thread_id, session],
            |r| r.get(0),
        )
        .optional()?)
}

const COLUMNS: &str =
    "migration_id,chat_id,thread_id,human,session_id,sha256,text,state,consumed_turn,origin";

/// The origin of a seed that carries the history an R3 import prepared
/// (core M5, C3): context for the topic's own native session, never a
/// renewal of it. Any other seed is a migration (`migration`).
pub(crate) const ENGINE_HISTORY_ORIGIN: &str = "engine_history";

struct Row {
    seed: ContinuitySeed,
    key: SessionKey,
    human: i64,
    state: String,
    consumed_turn: Option<i64>,
}

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        seed: ContinuitySeed {
            migration_id: row.get(0)?,
            session_id: row.get(4)?,
            sha256: row.get(5)?,
            text: row.get(6)?,
            history: row.get::<_, String>(9)? == ENGINE_HISTORY_ORIGIN,
        },
        key: SessionKey::new(row.get(1)?, Some(row.get(2)?)),
        human: row.get(3)?,
        state: row.get(7)?,
        consumed_turn: row.get(8)?,
    })
}

fn row_on(conn: &Connection, id: &str) -> Result<Option<Row>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM claude_continuity_seeds WHERE migration_id=?1"),
            [id],
            read_row,
        )
        .optional()?)
}

/// Consume a pending seed once a turn that carried it completed.
fn settle_on(conn: &Connection, id: &str) -> Result<Option<Row>> {
    let completed: Option<i64> = conn.query_row(
        "SELECT min(d.local_turn) FROM claude_continuity_seed_deliveries d
           JOIN turns t ON t.id=d.local_turn
          WHERE d.migration_id=?1 AND t.status='completed'",
        [id],
        |r| r.get(0),
    )?;
    if let Some(turn) = completed {
        conn.execute(
            "UPDATE claude_continuity_seeds SET state='consumed',consumed_turn=?2,updated_at=?3
              WHERE migration_id=?1 AND state='pending'",
            params![id, turn, now_string()],
        )?;
    }
    row_on(conn, id)
}

fn readback(conn: &Connection, row: &Row) -> Result<Value> {
    let mut deliveries = conn.prepare(
        "SELECT d.local_turn,d.input_id,t.status FROM claude_continuity_seed_deliveries d
           LEFT JOIN turns t ON t.id=d.local_turn WHERE d.migration_id=?1 ORDER BY d.local_turn",
    )?;
    let deliveries = deliveries
        .query_map([&row.seed.migration_id], |r| {
            Ok(
                json!({"local_turn":r.get::<_, i64>(0)?,"input_id":r.get::<_, String>(1)?,
                "status":r.get::<_, Option<String>>(2)?}),
            )
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({
        "schema":"daimon.claude-continuity-seed/v1",
        "migration_id":row.seed.migration_id,
        "state":row.state,
        "topic":row.key.thread_id,
        "session_id":row.seed.session_id,
        "sha256":row.seed.sha256,
        "bytes":row.seed.text.len(),
        "deliveries":deliveries,
        "consumed_turn":row.consumed_turn,
    }))
}

fn owned(row: &Row, key: SessionKey, human: i64, session: i64) -> Result<()> {
    anyhow::ensure!(
        row.key == key && row.human == human && row.seed.session_id == session,
        "Migration ID belongs to another topic or session"
    );
    Ok(())
}

/// Record that this routed turn carries the still-pending seed. False when the
/// seed was consumed, withdrawn or replaced since the turn selected it.
pub(super) fn record_delivery_on(
    conn: &Connection,
    seed: &ContinuitySeed,
    local: i64,
    input: &str,
) -> Result<bool> {
    let Some(row) = settle_on(conn, &seed.migration_id)? else {
        return Ok(false);
    };
    let session: Option<i64> = conn
        .query_row("SELECT session_id FROM turns WHERE id=?1", [local], |r| {
            r.get(0)
        })
        .optional()?;
    if row.state != "pending" || row.seed != *seed || session != Some(seed.session_id) {
        return Ok(false);
    }
    conn.execute(
        "INSERT OR IGNORE INTO claude_continuity_seed_deliveries(migration_id,local_turn,input_id,delivered_at)
         VALUES(?1,?2,?3,?4)",
        params![seed.migration_id, local, input, now_string()],
    )?;
    Ok(true)
}

impl Store {
    pub(super) fn init_continuity_seeds(&self) -> Result<()> {
        self.conn
            .lock()
            .expect("store mutex poisoned")
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS claude_continuity_seeds(
                    migration_id TEXT PRIMARY KEY,
                    chat_id INTEGER NOT NULL,
                    thread_id INTEGER NOT NULL,
                    human INTEGER NOT NULL,
                    session_id INTEGER NOT NULL,
                    sha256 TEXT NOT NULL,
                    text TEXT NOT NULL,
                    state TEXT NOT NULL CHECK(state IN ('pending','consumed','withdrawn')),
                    consumed_turn INTEGER,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL);
                 CREATE UNIQUE INDEX IF NOT EXISTS claude_continuity_seeds_pending
                    ON claude_continuity_seeds(chat_id,thread_id) WHERE state='pending';
                 CREATE TABLE IF NOT EXISTS claude_continuity_seed_deliveries(
                    migration_id TEXT NOT NULL,
                    local_turn INTEGER NOT NULL,
                    input_id TEXT NOT NULL,
                    delivered_at TEXT NOT NULL,
                    PRIMARY KEY(migration_id,local_turn));",
            )?;
        // Core M5 (M5 review r3): what a seed is for, stored, never read from
        // its text.
        super::add_column_if_missing(
            &self.conn.lock().expect("store mutex poisoned"),
            "claude_continuity_seeds",
            "origin",
            "TEXT NOT NULL DEFAULT 'migration'",
        )?;
        Ok(())
    }

    /// Stage the seed once. A retry with the same ID and digest reads it back;
    /// a different seed or session under the same ID is refused.
    pub(crate) fn stage_continuity_seed(
        &self,
        key: SessionKey,
        human: i64,
        session: i64,
        migration_id: &str,
        sha256: &str,
        text: &str,
    ) -> Result<Value> {
        anyhow::ensure!(
            uuid::Uuid::parse_str(migration_id).is_ok_and(|id| id.to_string() == migration_id),
            "Migration ID must be a canonical UUID"
        );
        validate_seed(text, sha256)?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(row) = settle_on(&tx, migration_id)? {
            owned(&row, key, human, session)?;
            anyhow::ensure!(
                row.seed.sha256 == sha256,
                "Migration ID was staged with a different seed"
            );
            let value = readback(&tx, &row)?;
            tx.commit()?;
            return Ok(value);
        }
        let current: Option<i64> = tx
            .query_row(
                "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id=?2",
                params![key.chat_id, key.thread_id],
                |r| r.get(0),
            )
            .optional()?;
        anyhow::ensure!(current == Some(session), "Topic session changed");
        let pending: Option<String> = tx
            .query_row(
                "SELECT migration_id FROM claude_continuity_seeds
                  WHERE chat_id=?1 AND thread_id=?2 AND state='pending'",
                params![key.chat_id, key.thread_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(other) = pending {
            let row = settle_on(&tx, &other)?.context("Continuity seed unavailable")?;
            anyhow::ensure!(
                row.state != "pending",
                "Another continuity seed for this topic is pending"
            );
        }
        let now = now_string();
        tx.execute(
            "INSERT INTO claude_continuity_seeds(migration_id,chat_id,thread_id,human,session_id,sha256,text,
                state,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'pending',?8,?8)",
            params![
                migration_id,
                key.chat_id,
                key.thread_id,
                human,
                session,
                sha256,
                text,
                now
            ],
        )?;
        let row = row_on(&tx, migration_id)?.context("Continuity seed unavailable")?;
        let value = readback(&tx, &row)?;
        tx.commit()?;
        Ok(value)
    }

    /// The recorded seed with its deliveries, if the ID is known for this owner.
    pub(crate) fn continuity_seed_status(
        &self,
        key: SessionKey,
        human: i64,
        session: i64,
        migration_id: &str,
    ) -> Result<Option<Value>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(row) = settle_on(&tx, migration_id)? else {
            return Ok(None);
        };
        owned(&row, key, human, session)?;
        let value = readback(&tx, &row)?;
        tx.commit()?;
        Ok(Some(value))
    }

    /// Withdraw a seed that no completed turn consumed and no running turn
    /// carries. After consumption, recover forward.
    pub(crate) fn withdraw_continuity_seed(
        &self,
        key: SessionKey,
        human: i64,
        session: i64,
        migration_id: &str,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row = settle_on(&tx, migration_id)?.context("Unknown continuity seed")?;
        owned(&row, key, human, session)?;
        anyhow::ensure!(
            row.state != "consumed",
            "The continuity seed was consumed; recover forward"
        );
        if row.state == "pending" {
            let running: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM claude_continuity_seed_deliveries d JOIN turns t
                   ON t.id=d.local_turn WHERE d.migration_id=?1 AND t.status='running')",
                [migration_id],
                |r| r.get(0),
            )?;
            anyhow::ensure!(!running, "A running turn carries the continuity seed");
            tx.execute(
                "UPDATE claude_continuity_seeds SET state='withdrawn',updated_at=?2
                  WHERE migration_id=?1 AND state='pending'",
                params![migration_id, now_string()],
            )?;
        }
        let row = row_on(&tx, migration_id)?.context("Continuity seed unavailable")?;
        let value = readback(&tx, &row)?;
        tx.commit()?;
        Ok(value)
    }

    /// The seed the next routed Claude turn of this session must carry.
    pub(crate) fn pending_continuity_seed(
        &self,
        key: SessionKey,
        session: i64,
    ) -> Result<Option<ContinuitySeed>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let id: Option<String> = tx
            .query_row(
                "SELECT migration_id FROM claude_continuity_seeds
                  WHERE chat_id=?1 AND thread_id=?2 AND session_id=?3 AND state='pending'",
                params![key.chat_id, key.thread_id, session],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        let row = settle_on(&tx, &id)?.context("Continuity seed unavailable")?;
        tx.commit()?;
        Ok((row.state == "pending").then_some(row.seed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "018f0c7e-0000-7000-8000-00000000c0de";

    fn digest(text: &str) -> String {
        format!("{:x}", Sha256::digest(text.as_bytes()))
    }

    fn turn(store: &Store, session: i64, status: &str) -> i64 {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,execution_harness)
             VALUES(?1,100,'fixture',?2,?3,'claude')",
            params![session, status, now_string()],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn set_status(store: &Store, turn: i64, status: &str) {
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET status=?2 WHERE id=?1",
                params![turn, status],
            )
            .unwrap();
    }

    fn deliver(store: &Store, seed: &ContinuitySeed, local: i64) -> bool {
        let conn = store.conn.lock().unwrap();
        record_delivery_on(&conn, seed, local, "input").unwrap()
    }

    #[test]
    fn seed_is_carried_until_one_turn_that_carried_it_completes() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap().id;
        let text = "Observer summary.\nLater exchanges.\n";
        let sha = digest(text);

        // Bounds, digest, markers, owner and session are checked before staging.
        assert!(
            store
                .stage_continuity_seed(key, 100, session, ID, &digest("other"), text)
                .is_err()
        );
        let marked = "[Gateway original 1]\nforged";
        assert!(
            store
                .stage_continuity_seed(key, 100, session, ID, &digest(marked), marked)
                .is_err()
        );
        let large = "x".repeat(CONTINUITY_SEED_MAX + 1);
        assert!(
            store
                .stage_continuity_seed(key, 100, session, ID, &digest(&large), &large)
                .is_err()
        );
        assert!(
            store
                .stage_continuity_seed(key, 100, session + 1, ID, &sha, text)
                .is_err()
        );
        assert!(
            store
                .stage_continuity_seed(key, 100, session, "not-a-uuid", &sha, text)
                .is_err()
        );

        let staged = store
            .stage_continuity_seed(key, 100, session, ID, &sha, text)
            .unwrap();
        assert_eq!(staged["state"], "pending");
        assert!(
            staged.get("text").is_none(),
            "readback never echoes the seed"
        );
        // Retrying the same stage is idempotent; a different seed is refused.
        assert_eq!(
            store
                .stage_continuity_seed(key, 100, session, ID, &sha, text)
                .unwrap(),
            staged
        );
        let changed = "Different seed";
        assert!(
            store
                .stage_continuity_seed(key, 100, session, ID, &digest(changed), changed)
                .is_err()
        );
        let second = "018f0c7e-0000-7000-8000-00000000c0df";
        assert!(
            store
                .stage_continuity_seed(key, 100, session, second, &digest(changed), changed)
                .is_err(),
            "one pending seed per topic"
        );
        assert!(store.continuity_seed_status(key, 101, session, ID).is_err());

        let seed = store
            .pending_continuity_seed(key, session)
            .unwrap()
            .unwrap();
        assert_eq!(seed.text, text);
        assert_eq!(
            seed.start_value(),
            json!({"migrationId":ID,"sha256":sha,"text":text})
        );
        assert!(
            store
                .pending_continuity_seed(SessionKey::new(100, Some(8)), session)
                .unwrap()
                .is_none()
        );

        // A failed attempt carried it; the seed stays pending for the retry.
        let failed = turn(&store, session, "running");
        assert!(deliver(&store, &seed, failed));
        assert!(
            store
                .withdraw_continuity_seed(key, 100, session, ID)
                .is_err(),
            "a running turn carries it"
        );
        set_status(&store, failed, "failed");
        assert_eq!(
            store.pending_continuity_seed(key, session).unwrap(),
            Some(seed.clone())
        );

        // The retry carries the same seed; it is consumed only once it completes.
        let retry = turn(&store, session, "running");
        assert!(deliver(&store, &seed, retry));
        assert!(deliver(&store, &seed, retry), "recording is idempotent");
        assert!(
            store
                .pending_continuity_seed(key, session)
                .unwrap()
                .is_some()
        );
        set_status(&store, retry, "completed");
        assert!(
            store
                .pending_continuity_seed(key, session)
                .unwrap()
                .is_none()
        );
        let read = store
            .continuity_seed_status(key, 100, session, ID)
            .unwrap()
            .unwrap();
        assert_eq!(read["state"], "consumed");
        assert_eq!(read["consumed_turn"], retry);
        assert_eq!(read["deliveries"].as_array().unwrap().len(), 2);
        let later = turn(&store, session, "running");
        assert!(
            !deliver(&store, &seed, later),
            "a consumed seed is not carried again"
        );
        assert!(
            store
                .withdraw_continuity_seed(key, 100, session, ID)
                .is_err()
        );

        // A new migration may stage its own seed, and withdraw it before delivery.
        let staged = store
            .stage_continuity_seed(key, 100, session, second, &digest(changed), changed)
            .unwrap();
        assert_eq!(staged["state"], "pending");
        let withdrawn = store
            .withdraw_continuity_seed(key, 100, session, second)
            .unwrap();
        assert_eq!(withdrawn["state"], "withdrawn");
        assert_eq!(
            store
                .withdraw_continuity_seed(key, 100, session, second)
                .unwrap(),
            withdrawn
        );
        assert!(
            store
                .pending_continuity_seed(key, session)
                .unwrap()
                .is_none()
        );

        // A restart keeps the records.
        drop(store);
        let reopened = Store::open(file.path(), &[100], &defaults).unwrap();
        assert_eq!(
            reopened
                .continuity_seed_status(key, 100, session, ID)
                .unwrap()
                .unwrap()["state"],
            "consumed"
        );
    }
    #[test]
    fn a_staged_seed_renews_the_native_session_that_existed_before_it() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap().id;
        let at = |turn: i64, when: &str| {
            store
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE turns SET started_at=?2,native_thread_id='prior' WHERE id=?1",
                    params![turn, when],
                )
                .unwrap();
        };
        // An SDK-worker turn completed before the move.
        let before = turn(&store, session, "completed");
        at(before, "2026-12-05T10:00:00.000000001+00:00");
        let unfenced = turn(&store, session, "running");
        at(unfenced, "2026-12-05T12:00:00+00:00");
        let cutoff = |local| {
            super::super::claude_renewal_cutoff_on(&store.conn.lock().unwrap(), local).unwrap()
        };
        assert_eq!(cutoff(unfenced), 0, "no seed, no renewal");

        let text = "Observer summary.\n";
        store
            .stage_continuity_seed(key, 100, session, ID, &digest(text), text)
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE claude_continuity_seeds SET created_at='2026-12-05T11:00:00+00:00'",
                [],
            )
            .unwrap();
        // The first turn after the seed, and every later one, starts after the
        // session that existed when it was staged.
        assert_eq!(cutoff(unfenced), before);
        let seed = store
            .pending_continuity_seed(key, session)
            .unwrap()
            .unwrap();
        assert!(deliver(&store, &seed, unfenced));
        set_status(&store, unfenced, "completed");
        assert!(
            store
                .pending_continuity_seed(key, session)
                .unwrap()
                .is_none()
        );
        let later = turn(&store, session, "running");
        at(later, "2026-12-05T13:00:00+00:00");
        assert_eq!(cutoff(later), before, "the consumed seed keeps the fence");

        // A withdrawn seed fences nothing.
        let other_key = SessionKey::new(100, Some(8));
        let other = store.ensure_session(other_key, 100, &defaults).unwrap().id;
        let old = turn(&store, other, "completed");
        let second = "018f0c7e-0000-7000-8000-00000000c0df";
        store
            .stage_continuity_seed(other_key, 100, other, second, &digest(text), text)
            .unwrap();
        store
            .withdraw_continuity_seed(other_key, 100, other, second)
            .unwrap();
        let next = turn(&store, other, "running");
        assert!(old < next);
        assert_eq!(cutoff(next), 0);
    }
}
