//! The order of everything that happened to a being, over all its
//! conversations (#1787). Each conversation has a core of its own; whoever
//! shows them to the person needs one sequence over all, and this is it.
//!
//! - **Of the being.** One file, beside what the being keeps. The entries of
//!   its conversations write it; whoever serves the person only reads it.
//! - **Order and pointers, never words.** A row says which document of which
//!   core has its words, and [`words`] says how a person reads that document.
//!   Where this and a core differ, the core is right.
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

mod read;
pub mod words;

pub use read::{Page, Reader};

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use daimon_core::files::digest_of;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, TransactionBehavior, params};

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

/// What is known of each conversation. An index of before has none; it is made
/// where it is missing, and who knew only the rest reads on.
const CONVERSATIONS: &str = "
CREATE TABLE IF NOT EXISTS conversations(
  id      TEXT PRIMARY KEY,
  topic   TEXT,
  session INTEGER,
  store   TEXT NOT NULL,
  name    TEXT NOT NULL,
  status  TEXT
) STRICT;";

/// A conversation, for who reads its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// What a row calls it.
    pub id: String,
    /// What the clients call it ([`topic`]). None: it has no session yet.
    pub topic: Option<String>,
    /// The number of its session in the Gateway.
    pub session: Option<i64>,
    /// The store of its core on this host, where its words are.
    pub store: PathBuf,
    /// Its title.
    pub name: String,
    /// Where its entry says how it is (`127.0.0.1:PORT`), while it is awake.
    pub status: Option<String>,
}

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
    /// The conversation where it is seen. None: it is of none.
    pub shown: Option<String>,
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
    /// It is a database of something else.
    Other,
    /// The path of a store is not text.
    Name,
    /// The file is not made or looked at.
    File(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(e) => write!(f, "{e}"),
            Self::Later(v) => write!(f, "a later release made it (version {v})"),
            Self::Another(person) => write!(f, "it is of another person, {person}"),
            Self::Other => write!(f, "it is a database of something else"),
            Self::Name => write!(f, "the path of the store of a conversation is not text"),
            Self::File(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::File(e)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Store(e)
    }
}

/// What the clients call a conversation: by its session in the Gateway, as the
/// dashboard works it out. They keep it, so it is the same for as long as its
/// session and its native thread are.
#[must_use]
pub fn topic(session: i64, chat: i64, thread: Option<i64>, native: Option<&str>) -> String {
    let thread = thread.map_or("null".into(), |t| t.to_string());
    let native = serde_json::Value::from(native);
    let name = format!("[{session}, {chat}, {thread}, {native}]");
    let (digest, _) = digest_of(name.as_bytes()).unwrap_or_default();
    digest
        .trim_start_matches("sha256:")
        .chars()
        .take(24)
        .collect()
}

/// How long it waits for another one that has it.
const WAIT: Duration = Duration::from_secs(5);

/// The index, open to write it.
#[derive(Debug)]
pub struct Index {
    conn: Connection,
}

impl Index {
    /// Opens the one of `person`, and makes it where there is none. Several
    /// entries may do it at once. One that is refused stays as it was.
    pub fn open(path: &Path, person: &str) -> Result<Self, Error> {
        // SQLite does not wait for the other ones while one of them turns it
        // into a store that is read as it is written.
        let end = Instant::now() + WAIT;
        loop {
            match Self::open_now(path, person) {
                Err(Error::Store(e))
                    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && Instant::now() < end =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                done => return done,
            }
        }
    }

    fn open_now(path: &Path, person: &str) -> Result<Self, Error> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            // It is only for who writes it, from its first moment.
            let mut new = std::fs::OpenOptions::new();
            match new.write(true).create_new(true).mode(0o600).open(path) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
                _ => {}
            }
        }
        #[cfg(not(unix))]
        drop(Connection::open(path)?);
        let there = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        there.busy_timeout(WAIT)?;
        Self::is_there(&there, person)?;
        drop(there);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if std::fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            }
        }
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(WAIT)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another entry may have made it meanwhile.
        if !Self::is_of(&tx, person)? {
            tx.execute_batch(SCHEMA)?;
            tx.execute(
                "INSERT INTO being(one, person, epoch) VALUES(1, ?1, lower(hex(randomblob(16))))",
                [person],
            )?;
            tx.pragma_update(None, "user_version", VERSION)?;
        }
        tx.execute_batch(CONVERSATIONS)?;
        tx.commit()?;
        Ok(Self { conn })
    }

    /// The same as [`Index::is_of`], of one moment: another entry may be making it.
    fn is_there(conn: &Connection, person: &str) -> Result<bool, Error> {
        let moment = conn.unchecked_transaction()?;
        Self::is_of(&moment, person)
    }

    /// Whether the index of `person` is there. Not: there is nothing at all.
    fn is_of(conn: &Connection, person: &str) -> Result<bool, Error> {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > VERSION {
            return Err(Error::Later(version));
        }
        if version == 0 {
            let all: i64 =
                conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
            return if all == 0 {
                Ok(false)
            } else {
                Err(Error::Other)
            };
        }
        // It has what this release reads and writes, and is of one person.
        let strange = |e: rusqlite::Error| match e {
            rusqlite::Error::SqliteFailure(ref why, _)
                if why.code != rusqlite::ErrorCode::Unknown =>
            {
                Error::Store(e)
            }
            _ => Error::Other,
        };
        conn.prepare(
            "SELECT seq,kind,source,key,at,shown,core,doc,id,part,links,moved FROM stream",
        )
        .map_err(strange)?;
        let (whose, epoch): (String, String) = conn
            .query_row("SELECT person,epoch FROM being WHERE one=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(strange)?;
        if epoch.is_empty() {
            return Err(Error::Other);
        }
        if whose == person {
            Ok(true)
        } else {
            Err(Error::Another(whose))
        }
    }

    /// Which index it is: another one has other numbers.
    pub fn epoch(&self) -> Result<String, Error> {
        let sql = "SELECT epoch FROM being";
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }

    /// Writes rows with the numbers that they have, all or none. One that is
    /// there stays as it is, but for the place of its words where it had none,
    /// and for its links: what is told now is what a client reads beside them.
    /// It gives those that could not be: their number is of another row, or they
    /// are there with another number, time, place or words. Nothing is locked
    /// where there is nothing to write.
    pub fn put(&mut self, lines: &[Line]) -> Result<Vec<Line>, Error> {
        let mut news = Vec::new();
        for l in lines {
            if Self::there(&self.conn, l)? != Some(There::Same) {
                news.push(l);
            }
        }
        let mut not = Vec::new();
        if news.is_empty() {
            return Ok(not);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for l in news {
            let of = l.words.as_ref();
            let (core, doc, id, part) = (
                of.map(|w| &w.core),
                of.map(|w| w.doc),
                of.map(|w| &w.id),
                of.and_then(|w| w.part.as_ref()),
            );
            let done = match Self::there(&tx, l)? {
                Some(There::Same) => 1,
                // What it has of its words is not taken from it.
                Some(There::Less) => tx
                    .prepare_cached(
                        "UPDATE stream SET links=?6,core=ifnull(?2,core),doc=ifnull(?3,doc),
                                id=ifnull(?4,id),part=ifnull(?5,part) WHERE seq=?1",
                    )?
                    .execute(params![l.seq, core, doc, id, part, l.links])?,
                Some(There::Other) => 0,
                None => tx
                    .prepare_cached(
                        "INSERT INTO stream(seq,kind,source,key,at,shown,core,doc,id,part,links)
                         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                         ON CONFLICT DO NOTHING",
                    )?
                    .execute(params![
                        l.seq, l.kind, l.source, l.key, l.at, l.shown, core, doc, id, part, l.links
                    ])?,
            };
            if done == 0 {
                not.push(l.clone());
            }
        }
        tx.commit()?;
        Ok(not)
    }

    /// What is known of a conversation from now on.
    pub fn knows(&mut self, one: &Conversation) -> Result<(), Error> {
        let store = one.store.to_str().ok_or(Error::Name)?;
        let all = params![one.id, one.topic, one.session, store, one.name, one.status];
        let sql = "SELECT 1 FROM conversations WHERE id=?1 AND topic IS ?2 AND session IS ?3
                   AND store=?4 AND name=?5 AND status IS ?6";
        if !self.conn.prepare_cached(sql)?.exists(all)? {
            self.conn.execute(
                "INSERT INTO conversations(id,topic,session,store,name,status)
                 VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(id) DO UPDATE SET topic=?2, session=?3, store=?4, name=?5,
                   status=?6",
                all,
            )?;
        }
        Ok(())
    }

    /// The same of several: all or none.
    pub fn know_all(&mut self, all: &[Conversation]) -> Result<(), Error> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        let done = all.iter().try_for_each(|one| self.knows(one));
        let end = if done.is_ok() { "COMMIT" } else { "ROLLBACK" };
        let ended = self.conn.execute_batch(end);
        done?;
        Ok(ended?)
    }

    /// What is there under the key of a row.
    fn there(conn: &Connection, l: &Line) -> Result<Option<There>, Error> {
        let mut one = conn.prepare_cached(
            "SELECT seq,at,shown,links,core,doc,id,part,moved FROM stream
             WHERE source=?1 AND key=?2 AND kind=?3",
        )?;
        let found = one.query_row(params![l.source, l.key, l.kind], |r| {
            let place: (i64, String, Option<String>) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let links: String = r.get(3)?;
            let words: [Option<String>; 4] = [r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?];
            Ok((place, links, words, r.get::<_, bool>(8)?))
        });
        let Some(((seq, at, shown), links, [core, doc, id, part], moved)) = found.optional()?
        else {
            return Ok(None);
        };
        if seq != l.seq || at != l.at || shown != l.shown {
            return Ok(Some(There::Other));
        }
        // What was brought of before has words of its own, and says of whoever wrote
        // them only what was recorded: both stay.
        if moved && core.is_some() {
            return Ok(Some(There::Same));
        }
        let wordless = match (&l.words, core) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(w), Some(core)) => {
                let same = core == w.core
                    && doc.as_deref() == Some(w.doc)
                    && id.as_ref() == Some(&w.id)
                    && part == w.part;
                if !same {
                    return Ok(Some(There::Other));
                }
                false
            }
        };
        Ok(Some(if wordless || links != l.links {
            There::Less
        } else {
            There::Same
        }))
    }
}

/// What the index has of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum There {
    /// It, whole.
    Same,
    /// It, without where its words are, or with the links of before.
    Less,
    /// It, with another number, time, place or words.
    Other,
}

#[cfg(test)]
#[path = "../tests/unit/stream.rs"]
mod tests;
