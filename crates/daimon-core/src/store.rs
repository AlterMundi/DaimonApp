//! Durable store: one SQLite file holding the core documents and the event
//! outbox. Every state change and its events are written in one transaction.
//!
//! Retention (F12): the outbox is bounded by age and row count
//! ([`Store::compact_outbox`]); contractual history (originals and their
//! receipts) is never deleted here and is reported against a storage budget.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::CoreError;
use crate::events::CoreEvent;
use crate::ids::Timestamp;

/// Schema version written in `meta`.
const SCHEMA_VERSION: &str = "1";

/// The SQLite store.
pub struct Store {
    conn: Connection,
    fail_commits: u32,
    pass_commits: u32,
    stats: StoreStats,
}

/// What the store wrote since it was opened (for the latency benchmark:
/// each commit is one durable transaction, one sync under `synchronous=FULL`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct StoreStats {
    /// Transactions committed.
    pub commits: u64,
    /// Documents written or deleted.
    pub docs: u64,
    /// Outbox events written.
    pub events: u64,
    /// Bytes of document and event bodies written.
    pub bytes: u64,
    /// Outbox compactions run (only when the outbox was over a bound).
    pub compactions: u64,
    /// Outbox rows they dropped.
    pub compacted_rows: u64,
    /// Time they took, in microseconds.
    pub compaction_us: u64,
}

/// One document write: `None` deletes it.
pub(crate) struct DocWrite {
    pub kind: &'static str,
    pub id: String,
    pub body: Option<String>,
}

impl Store {
    /// Opens (or creates) a store file.
    pub fn open(path: &Path) -> Result<Self, CoreError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        Self::init(conn)
    }

    /// An in-memory store for tests.
    pub fn memory() -> Result<Self, CoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, CoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS docs(kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id));
             CREATE TABLE IF NOT EXISTS outbox(seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, body TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS files(digest TEXT PRIMARY KEY, body BLOB NOT NULL);",
        )?;
        conn.execute(
            "INSERT INTO meta(key, value) VALUES('schema', ?1) ON CONFLICT(key) DO NOTHING",
            params![SCHEMA_VERSION],
        )?;
        Ok(Self {
            conn,
            fail_commits: 0,
            pass_commits: 0,
            stats: StoreStats::default(),
        })
    }

    /// Where it is, so that another connection can read it; `None` in memory.
    pub(crate) fn path(&self) -> Option<std::path::PathBuf> {
        let path = self.conn.path().filter(|p| !p.is_empty())?;
        Some(path.into())
    }

    /// For what reads with a connection of its own where there is a file.
    pub(crate) const fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Whether the core whose store is at `path` keeps of that process that it
    /// has an answer it could not write ([`crate::model::Conversation`]), for
    /// whoever ends it by hand, with the core at work or not.
    ///
    /// # Errors
    /// The store is there and cannot be read.
    pub fn keeps_unwritten(path: &Path, pid: u32, start: u64) -> Result<bool, CoreError> {
        if !path.try_exists().map_err(|e| {
            let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN);
            rusqlite::Error::SqliteFailure(code, Some(e.to_string()))
        })? {
            return Ok(false);
        }
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut all = conn.prepare("SELECT body FROM docs WHERE kind = 'conversation'")?;
        let all = all.query_map([], |row| row.get::<_, String>(0))?;
        for body in all {
            let c: crate::model::Conversation = serde_json::from_str(&body?)?;
            if c.unwritten.contains(&(pid, start)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Every document of one kind, as stored JSON.
    pub(crate) fn load(&self, kind: &str) -> Result<Vec<String>, CoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT body FROM docs WHERE kind = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![kind], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// A meta value.
    pub(crate) fn meta(&self, key: &str) -> Result<Option<String>, CoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The bytes of a file.
    pub(crate) fn file(&self, digest: &str) -> Result<Option<Vec<u8>>, CoreError> {
        let found = self.conn.query_row(
            "SELECT body FROM files WHERE digest = ?1",
            params![digest],
            |row| row.get(0),
        );
        Ok(found.optional()?)
    }

    /// The digests of all files.
    pub(crate) fn files(&self) -> Result<Vec<String>, CoreError> {
        let mut all = self.conn.prepare("SELECT digest FROM files")?;
        let found = all.query_map([], |row| row.get(0))?;
        Ok(found.collect::<Result<_, _>>()?)
    }

    pub(crate) fn has_file(&self, digest: &str) -> Result<bool, CoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM files WHERE digest = ?1)",
            params![digest],
            |row| row.get(0),
        )?)
    }

    /// Writes documents, files (`None` drops one), meta values and events in
    /// one transaction. `owed` goes with them, each value under the first of
    /// its keys that takes it and never over one that is there; a store that
    /// refuses all of them refuses nothing else. Whether every one is kept.
    pub(crate) fn commit(
        &mut self,
        docs: &[DocWrite],
        files: &BTreeMap<String, Option<Vec<u8>>>,
        meta: &[(&str, String)],
        events: &[CoreEvent],
        owed: &[([String; 2], &str)],
    ) -> Result<bool, CoreError> {
        if self.fail_commits > 0 && self.pass_commits > 0 {
            self.pass_commits -= 1;
        } else if self.fail_commits > 0 {
            self.fail_commits -= 1;
            return Err(CoreError::Store(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                Some("injected write failure".into()),
            )));
        }
        let mut tx = self.conn.transaction()?;
        let mut bytes = 0;
        for doc in docs {
            bytes += doc.body.as_ref().map_or(0, String::len);
            match &doc.body {
                Some(body) => tx.execute(
                    "INSERT INTO docs(kind, id, body) VALUES(?1, ?2, ?3) ON CONFLICT(kind, id) DO UPDATE SET body = excluded.body",
                    params![doc.kind, doc.id, body],
                )?,
                None => tx.execute(
                    "DELETE FROM docs WHERE kind = ?1 AND id = ?2",
                    params![doc.kind, doc.id],
                )?,
            };
        }
        for (digest, body) in files {
            match body {
                Some(body) => tx.execute(
                    "INSERT INTO files(digest, body) VALUES(?1, ?2) ON CONFLICT(digest) DO NOTHING",
                    params![digest, body],
                )?,
                None => tx.execute("DELETE FROM files WHERE digest = ?1", params![digest])?,
            };
        }
        for (key, value) in meta {
            tx.execute(
                "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
        }
        for event in events {
            let body = serde_json::to_string(event)?;
            bytes += body.len();
            tx.execute(
                "INSERT INTO outbox(at, body) VALUES(?1, ?2)",
                params![event.at.0 as i64, body],
            )?;
        }
        let mut kept = true;
        for (keys, value) in owed {
            let mut taken = false;
            for key in keys {
                // Its own savepoint: what refuses it undoes only it.
                let own = tx.savepoint()?;
                let wrote = own.execute(
                    "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO NOTHING",
                    params![key, value],
                );
                if wrote.is_ok() {
                    own.commit()?;
                    taken = true;
                    break;
                }
                drop(own);
                if tx.is_autocommit() {
                    // The failure (a full disk) ended the whole transaction.
                    wrote?;
                }
            }
            kept &= taken;
        }
        tx.commit()?;
        self.stats.commits += 1;
        self.stats.docs += docs.len() as u64;
        self.stats.events += events.len() as u64;
        self.stats.bytes += bytes as u64;
        Ok(kept)
    }

    /// What this store wrote since it was opened.
    pub fn stats(&self) -> StoreStats {
        self.stats
    }

    /// Fault injection: the next `n` commits fail before writing anything.
    pub fn fail_next_commits(&mut self, n: u32) {
        self.fail_commits_after(0, n);
    }

    /// Fault injection: after `pass` more commits succeed, the next `n`
    /// fail before writing anything (a crash between two commits).
    pub fn fail_commits_after(&mut self, pass: u32, n: u32) {
        self.pass_commits = pass;
        self.fail_commits = n;
    }

    /// Events after `cursor`, at most `limit`, with their sequence numbers.
    pub fn events_after(
        &self,
        cursor: u64,
        limit: usize,
    ) -> Result<Vec<(u64, CoreEvent)>, CoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT seq, body FROM outbox WHERE seq > ?1 ORDER BY seq LIMIT ?2")?;
        let rows = stmt.query_map(params![cursor as i64, limit as i64], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, body) = row?;
            out.push((
                u64::try_from(seq).unwrap_or(0),
                serde_json::from_str(&body)?,
            ));
        }
        Ok(out)
    }

    /// The first and last sequence numbers in the outbox (0 when empty): a
    /// consumer whose cursor is before `first - 1` missed compacted events
    /// and rebuilds its state by id.
    pub fn outbox_bounds(&self) -> Result<(u64, u64), CoreError> {
        let (first, last): (i64, i64) = self.conn.query_row(
            // Two lookups on the key, not one scan (review of #1579: 13.2 ms
            // at 100,000 rows together, 0.004 ms apart).
            "SELECT COALESCE((SELECT MIN(seq) FROM outbox), 0), COALESCE((SELECT MAX(seq) FROM outbox), 0)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((
            u64::try_from(first).unwrap_or(0),
            u64::try_from(last).unwrap_or(0),
        ))
    }

    /// Rows in the outbox.
    pub fn outbox_len(&self) -> Result<u64, CoreError> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM outbox", [], |row| row.get(0))?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Whether the outbox is over a bound now (measured: its oldest event's
    /// age and its row count), so a compaction has something to drop. A
    /// read; nothing is written.
    pub fn outbox_over(
        &self,
        now: Timestamp,
        max_age_ms: u64,
        max_rows: u64,
    ) -> Result<bool, CoreError> {
        let (rows, oldest): (i64, Option<i64>) = self.conn.query_row(
            "SELECT COALESCE((SELECT MAX(seq) FROM outbox) - (SELECT MIN(seq) FROM outbox) + 1, 0), (SELECT at FROM outbox ORDER BY seq LIMIT 1)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let cutoff = now.0.saturating_sub(max_age_ms) as i64;
        Ok(u64::try_from(rows).unwrap_or(0) > max_rows || oldest.is_some_and(|at| at < cutoff))
    }

    /// Bounds the outbox: drops events older than `max_age_ms` and, when
    /// over `max_rows`, keeps nine tenths of that many of the newest.
    /// Returns the rows dropped.
    pub fn compact_outbox(
        &mut self,
        now: Timestamp,
        max_age_ms: u64,
        max_rows: u64,
    ) -> Result<u64, CoreError> {
        let started = std::time::Instant::now();
        let cutoff = now.0.saturating_sub(max_age_ms) as i64;
        let tx = self.conn.transaction()?;
        // Events are written in time order: the aged ones are those before
        // the first young one, found from the start of the key (no scan of
        // the whole table; measured 14 ms at 100,000 rows by `at`).
        let aged = tx.execute(
            "DELETE FROM outbox WHERE seq < COALESCE((SELECT seq FROM outbox WHERE at >= ?1 ORDER BY seq LIMIT 1), (SELECT MAX(seq) FROM outbox) + 1)",
            params![cutoff],
        )?;
        // Over the row bound, down to nine tenths of it, so the next
        // compaction is not due at the next measure.
        let rows: i64 = tx.query_row(
            "SELECT COALESCE((SELECT MAX(seq) FROM outbox) - (SELECT MIN(seq) FROM outbox) + 1, 0)",
            [],
            |row| row.get(0),
        )?;
        let over = if u64::try_from(rows).unwrap_or(0) > max_rows {
            tx.execute(
                "DELETE FROM outbox WHERE seq <= (SELECT MAX(seq) FROM outbox) - ?1",
                params![(max_rows - max_rows / 10) as i64],
            )?
        } else {
            0
        };
        tx.commit()?;
        self.stats.compactions += 1;
        self.stats.compacted_rows += (aged + over) as u64;
        self.stats.compaction_us +=
            u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        Ok((aged + over) as u64)
    }

    /// Bytes of contractual documents (originals and attempts), for the
    /// storage budget report.
    pub fn contractual_bytes(&self) -> Result<u64, CoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(LENGTH(body)), 0) FROM docs WHERE kind IN ('original', 'attempt', 'delivery')",
            [],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(n).unwrap_or(0))
    }
}
