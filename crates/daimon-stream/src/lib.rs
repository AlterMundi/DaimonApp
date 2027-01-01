//! The order of everything that happened to a being, over all its
//! conversations (#1787). Each conversation has a core of its own; whoever
//! shows them to the person needs one sequence over all, and this is it.
//!
//! - **Of the being.** One file, beside what the being keeps. The entries of
//!   its conversations write it; whoever serves the person only reads it.
//! - **Order and pointers, never words.** A row says which document of which
//!   core has its words. Where this and a core differ, the core is right.
//! - **A number is for ever.** A client keeps `seq` as the place it read up
//!   to, so a row never changes its own and none is used again. They cannot
//!   be made again either: an index that was lost is another one, with
//!   another `epoch`, and its clients read all again.
//!
//! While the old Gateway's `integrator_stream` is still read, it gives the
//! numbers: a row has here the one that it has there. What only that table
//! has is a hole here until the mover brings it.
//! Only meanwhile is a missing index made again by who opens it, with the
//! same numbers; later it comes from the backup of the being.

#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};

/// The name of the file, beside the store of the being.
pub const FILE: &str = "being-stream.sqlite3";

const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE stream(
  seq    INTEGER PRIMARY KEY AUTOINCREMENT,
  kind   TEXT NOT NULL CHECK(kind IN ('original','reply','status')),
  source TEXT NOT NULL,
  key    TEXT NOT NULL,
  at     TEXT NOT NULL,
  shown  TEXT,
  core   TEXT,
  doc    TEXT CHECK(doc IN ('original','delivery')),
  id     TEXT,
  part   TEXT,
  links  TEXT NOT NULL,
  moved  INTEGER NOT NULL DEFAULT 0,
  UNIQUE(source, key, kind),
  CHECK((core IS NULL) = (doc IS NULL) AND (doc IS NULL) = (id IS NULL)),
  CHECK(part IS NULL OR id IS NOT NULL)
) STRICT;
CREATE INDEX stream_shown ON stream(shown, seq);
CREATE TABLE being(
  one    INTEGER PRIMARY KEY CHECK(one = 1),
  person TEXT NOT NULL,
  epoch  TEXT NOT NULL
) STRICT;";

/// Where the words of a row are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    /// The conversation whose core has them: not always the one where they are
    /// seen.
    pub core: String,
    /// The kind of document: `original` or `delivery`.
    pub doc: &'static str,
    /// Its id.
    pub id: String,
    /// Of a batch of messages, the id of this one.
    pub part: Option<String>,
}

/// A row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Its number.
    pub seq: i64,
    /// `original`, `reply` or `status`.
    pub kind: String,
    /// Who made it, as the contract of the clients says.
    pub source: String,
    /// Its key there.
    pub key: String,
    /// When it happened (UTC).
    pub at: String,
    /// The conversation where it is seen.
    pub shown: String,
    /// Where its words are. None: it has none.
    pub words: Option<Words>,
    /// What a client reads beside the words, in JSON: ids, states, and the
    /// names and digests of files.
    pub links: String,
}

/// Why the index is not read or written.
#[derive(Debug)]
pub enum Error {
    /// `SQLite` says no.
    Store(rusqlite::Error),
    /// A later release made it.
    Later(i64),
    /// It is of another person: it says whose.
    Another(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(e) => write!(f, "{e}"),
            Self::Later(v) => write!(f, "a later release made it (version {v})"),
            Self::Another(person) => write!(f, "it is of another person, {person}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Store(e)
    }
}

/// The index, open to write it.
#[derive(Debug)]
pub struct Index {
    conn: Connection,
}

impl Index {
    /// Opens the one of `person`, and makes it where there is none. Several
    /// entries may do it at once.
    pub fn open(path: &Path, person: &str) -> Result<Self, Error> {
        let mut conn = Connection::open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let only = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(path, only)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        }
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > VERSION {
            return Err(Error::Later(version));
        }
        if version == 0 {
            tx.execute_batch(SCHEMA)?;
            tx.execute(
                "INSERT INTO being(one, person, epoch) VALUES(1, ?1, lower(hex(randomblob(16))))",
                [person],
            )?;
            tx.pragma_update(None, "user_version", VERSION)?;
        }
        let whose: String = tx.query_row("SELECT person FROM being", [], |r| r.get(0))?;
        if whose != person {
            return Err(Error::Another(whose));
        }
        tx.commit()?;
        Ok(Self { conn })
    }

    /// Which index it is: another one has other numbers.
    pub fn epoch(&self) -> Result<String, Error> {
        let sql = "SELECT epoch FROM being";
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }

    /// Writes rows with the numbers that they have, all or none. One that is
    /// there stays as it is. It gives those that could not be: their number is
    /// of another row, or they are there with another number.
    pub fn put(&mut self, lines: &[Line]) -> Result<Vec<Line>, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut not = Vec::new();
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO stream(seq,kind,source,key,at,shown,core,doc,id,part,links)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT DO NOTHING",
            )?;
            let mut there =
                tx.prepare_cached("SELECT seq FROM stream WHERE source=?1 AND key=?2 AND kind=?3")?;
            for l in lines {
                let of = l.words.as_ref();
                let new = insert.execute(params![
                    l.seq,
                    l.kind,
                    l.source,
                    l.key,
                    l.at,
                    l.shown,
                    of.map(|w| &w.core),
                    of.map(|w| w.doc),
                    of.map(|w| &w.id),
                    of.and_then(|w| w.part.as_ref()),
                    l.links,
                ])?;
                if new == 0 {
                    let seq: Option<i64> = there
                        .query_row(params![l.source, l.key, l.kind], |r| r.get(0))
                        .optional()?;
                    if seq != Some(l.seq) {
                        not.push(l.clone());
                    }
                }
            }
        }
        tx.commit()?;
        Ok(not)
    }
}

#[cfg(test)]
#[path = "../tests/unit/stream.rs"]
mod tests;
