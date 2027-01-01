//! The cores of the being, open to read the words that a row points to.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_core::files::digest_of;
use daimon_core::model::{Attachment, Audience, Delivery, Original, Turn};
use daimon_stream::{Conversation, Words, words};
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};
use serde::de::DeserializeOwned;

/// The largest file that is given: as the core's own bound of one that it sends.
const MAX_FILE: u64 = 50_000_000;

/// Why words or bytes are not given.
#[derive(Debug)]
pub enum Lacks {
    /// They are not there: nobody kept them, or they are gone.
    Gone,
    /// They cannot be read now, and why.
    Now(String),
}

impl From<rusqlite::Error> for Lacks {
    fn from(e: rusqlite::Error) -> Self {
        Self::Now(e.to_string())
    }
}

/// The stores of the conversations. Each is opened when something of it is
/// asked for, and never written.
#[derive(Debug)]
pub struct Cores {
    person: String,
    open: HashMap<PathBuf, Connection>,
}

impl Cores {
    /// Those of the being of `person`.
    pub fn of(person: &str) -> Self {
        Self {
            person: person.to_owned(),
            open: HashMap::new(),
        }
    }

    /// What a person reads at the place that a row names.
    pub fn text(&mut self, of: &Conversation, at: &Words) -> Result<String, Lacks> {
        if at.doc == "original" {
            let original: Original = self.document(&of.store, "original", &at.id)?;
            words::of_original(&original, at.part.as_deref()).ok_or(Lacks::Gone)
        } else {
            self.said(of, &at.id)
        }
    }

    /// What was said, whole. The old Gateway sent a long one in parts, with one
    /// row for all of them, which names the first: the rest are beside it
    /// (`d-pubN-P` and `d-int-N-P` of `crates/daimon-continuity-bridge`). Each
    /// part that a core made has a row of its own.
    fn said(&mut self, of: &Conversation, id: &str) -> Result<String, Lacks> {
        let first = self.delivery(of, id)?;
        let mut all = first.text;
        let old = id.starts_with("d-pub") || id.starts_with("d-int-");
        let Some(name) = id.strip_suffix("-0").filter(|_| old) else {
            return Ok(all);
        };
        for part in 1..first.parts {
            match self.delivery(of, &format!("{name}-{part}")) {
                Ok(next) => all.push_str(&next.text),
                Err(Lacks::Gone) => {}
                Err(now) => return Err(now),
            }
        }
        Ok(all)
    }

    /// The bytes of a file that the document of a row names, by their digest
    /// (bare SHA-256).
    pub fn file(&mut self, of: &Conversation, at: &Words, sha256: &str) -> Result<Vec<u8>, Lacks> {
        let digest = format!("sha256:{sha256}");
        let named = |f: &Attachment| f.digest == digest;
        let kept = if at.doc == "original" {
            let original: Original = self.document(&of.store, "original", &at.id)?;
            let file = original.attachments.into_iter().find(named);
            file.ok_or(Lacks::Gone)?.kept_at
        } else {
            let delivery = self.delivery(of, &at.id)?;
            (delivery.file.filter(|f| f.digest == digest)).ok_or(Lacks::Gone)?;
            None
        };
        let store = self.store(&of.store)?;
        let body: Option<Vec<u8>> = store
            .prepare_cached("SELECT body FROM files WHERE digest=?1")?
            .query_row([&digest], |r| r.get(0))
            .optional()?;
        if let Some(body) = body {
            return Ok(body);
        }
        // One that the harness opens by itself is beside, by its path.
        let path = kept.ok_or(Lacks::Gone)?;
        whole(Path::new(&path), &digest)
    }

    /// What was said, if it was to this person: that a row points to it gives no
    /// permission.
    fn delivery(&mut self, of: &Conversation, id: &str) -> Result<Delivery, Lacks> {
        let delivery: Delivery = self.document(&of.store, "delivery", id)?;
        match &delivery.audience {
            Audience::Everyone => Ok(delivery),
            Audience::Human { id } if id.0 == self.person => Ok(delivery),
            _ => Err(Lacks::Gone),
        }
    }

    /// A document. What an earlier release wrote of a project's conversation
    /// stands over what this one keeps apart (`daimon_core::engine`).
    fn document<T: DeserializeOwned>(
        &mut self,
        store: &Path,
        kind: &str,
        id: &str,
    ) -> Result<T, Lacks> {
        let conn = self.store(store)?;
        let body: Option<String> = conn
            .prepare_cached(
                "SELECT body FROM docs WHERE kind IN (?1,?2) AND id=?3 ORDER BY kind=?1 DESC LIMIT 1",
            )?
            .query_row(params![kind, format!("project_{kind}"), id], |r| r.get(0))
            .optional()?;
        let body = body.ok_or(Lacks::Gone)?;
        serde_json::from_str(&body).map_err(|e| Lacks::Now(format!("{kind} {id}: {e}")))
    }

    /// What came to a conversation with this identity, as its core has it now.
    /// None: it is not there, which a core that cannot be read does not say.
    pub fn original(&mut self, of: &Conversation, dedup: &str) -> Result<Option<Original>, String> {
        let there = of.store.try_exists().map_err(|e| e.to_string())?;
        if !there {
            return Ok(None); // nothing was said in it yet
        }
        let find = |conn: &Connection| {
            conn.prepare_cached(
                "SELECT body FROM docs WHERE kind IN ('original','project_original')
                   AND json_extract(body,'$.dedup')=?1 ORDER BY kind='original' DESC LIMIT 1",
            )?
            .query_row([dedup], |r| r.get::<_, String>(0))
            .optional()
        };
        let conn = self.store(&of.store).map_err(|e| format!("{e:?}"))?;
        let body = find(conn).map_err(|e| format!("{}: {e}", of.id))?;
        let read = |b: String| serde_json::from_str(&b).map_err(|e| format!("{}: {e}", of.id));
        body.map(read).transpose()
    }

    /// Whether anything that came to a conversation names this identity of an app, as
    /// what it is or as what it answers.
    pub fn names(&mut self, of: &Conversation, id: &str) -> Result<bool, String> {
        if !of.store.try_exists().map_err(|e| e.to_string())? {
            return Ok(false); // nothing was said in it yet
        }
        let conn = self.store(&of.store).map_err(|e| format!("{e:?}"))?;
        let find = || {
            conn.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM docs
                   WHERE kind IN ('original','project_original') AND instr(body,?1)>0)",
            )?
            .query_row([id], |r| r.get(0))
        };
        find().map_err(|e| format!("{}: {e}", of.id))
    }

    /// The turn that an attempt was made for.
    pub fn turn(&mut self, of: &Conversation, attempt: &str) -> Result<Turn, Lacks> {
        let attempt: daimon_core::model::Attempt = self.document(&of.store, "attempt", attempt)?;
        self.document(&of.store, "turn", &attempt.turn.0)
    }

    fn store(&mut self, path: &Path) -> Result<&Connection, Lacks> {
        if !self.open.contains_key(path) {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let conn = Connection::open_with_flags(path, flags)?;
            conn.busy_timeout(Duration::from_secs(5))?;
            self.open.insert(path.to_owned(), conn);
        }
        self.open.get(path).ok_or(Lacks::Gone)
    }
}

/// A file on disk, if it is the one that the digest says.
fn whole(path: &Path, digest: &str) -> Result<Vec<u8>, Lacks> {
    let gone = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => Lacks::Gone,
        _ => Lacks::Now(e.to_string()),
    };
    let about = std::fs::symlink_metadata(path).map_err(gone)?;
    if !about.is_file() || about.len() > MAX_FILE {
        return Err(Lacks::Gone);
    }
    let body = std::fs::read(path).map_err(gone)?;
    let (is, _) = digest_of(body.as_slice()).map_err(gone)?;
    if is == digest {
        Ok(body)
    } else {
        Err(Lacks::Gone)
    }
}
