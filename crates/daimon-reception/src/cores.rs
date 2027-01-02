//! The cores of the being, open to read the words that a row points to.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_core::files::digest_of;
use daimon_core::history::PAST;
use daimon_core::model::{
    Attachment, Audience, Author, AuthorEvidence, Delivery, Original, Surface, TRIBE_MEMBER, Turn,
};
use daimon_engine_flag::{identity, read_kept_file};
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
    /// The store of the entries: the files that a message names are kept beside it.
    files: Option<PathBuf>,
    open: HashMap<PathBuf, Connection>,
}

impl Cores {
    /// Those of the being of `person`.
    pub fn of(person: &str, files: Option<PathBuf>) -> Self {
        Self {
            person: person.to_owned(),
            files,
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

    /// How an app calls who wrote it, if it was not its person. By the document, and
    /// not by what the row says: a row says `human` of whoever wrote in a group.
    /// One that is not there is of nobody known.
    pub fn another(&mut self, of: &Conversation, at: &Words) -> Result<Option<String>, Lacks> {
        let original: Original = match self.document(&of.store, "original", &at.id) {
            Err(Lacks::Gone) => return Ok(Some("author unknown".into())),
            found => found?,
        };
        let nobody_told =
            original.envelope.as_ref().and_then(|e| e.author) == Some(AuthorEvidence::Presumed);
        Ok(match original.effective_author() {
            Author::Human { id } if id.0 == TRIBE_MEMBER || original.surface == Surface::Matrix => {
                Some(TRIBE_MEMBER.into())
            }
            Author::Human { .. } if nobody_told => Some("author unknown".into()),
            Author::Human { id } if id.0 == self.person => None,
            Author::Human { .. } => Some("another person".into()),
            Author::Module { name } | Author::ExternalWriter { label: name } => Some(name),
            Author::Conversation { .. } => Some("another conversation".into()),
            Author::Session { name, .. } => {
                Some(name.unwrap_or_else(|| "another conversation".into()))
            }
            Author::Core => Some("the core".into()),
        })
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
        // One that the harness opens by itself is beside, by its path. A core lets go
        // of the others once they are given: they are where the entries keep them.
        let beside = kept.map(|path| whole(Path::new(&path), &digest));
        let here = |store: &PathBuf| read_kept_file(store, sha256, MAX_FILE).ok();
        match (beside, self.files.as_ref().and_then(here)) {
            (Some(Ok(body)), _) | (_, Some(body)) => Ok(body),
            (Some(Err(why)), None) => Err(why),
            (None, None) => Err(Lacks::Gone),
        }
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
    /// stands over what this one keeps apart (`daimon_core::engine`), and both
    /// over what the old Gateway had (`daimon_core::history::PAST`).
    fn document<T: DeserializeOwned>(
        &mut self,
        store: &Path,
        kind: &str,
        id: &str,
    ) -> Result<T, Lacks> {
        let conn = self.store(store)?;
        let body: Option<String> = conn
            .prepare_cached(
                "SELECT body FROM docs WHERE kind IN (?1,?2,?3) AND id=?4
                 ORDER BY kind=?1 DESC, kind=?2 DESC LIMIT 1",
            )?
            .query_row(
                params![kind, format!("project_{kind}"), format!("{PAST}{kind}"), id],
                |r| r.get(0),
            )
            .optional()?;
        let body = body.ok_or(Lacks::Gone)?;
        serde_json::from_str(&body).map_err(|e| Lacks::Now(format!("{kind} {id}: {e}")))
    }

    /// What a door gave to a conversation under this id of an app, as its core has it
    /// now. None: it is not there, which a core that cannot be read does not say. An
    /// earlier release that took it gave it the name of those of the Gateway: where
    /// its answer goes says that it is of a door.
    pub fn original(&mut self, of: &Conversation, id: &str) -> Result<Option<Original>, String> {
        let there = of.store.try_exists().map_err(|e| e.to_string())?;
        if !there {
            return Ok(None); // nothing was said in it yet
        }
        let find = |conn: &Connection| {
            conn.prepare_cached(
                "SELECT body FROM docs WHERE kind IN ('original','project_original')
                   AND json_extract(body,'$.return_address.message')=?1
                   AND json_extract(body,'$.dedup') IN (?1,?2) ORDER BY kind='original' DESC LIMIT 1",
            )?
            .query_row([identity(id), format!("web:{id}")], |r| r.get::<_, String>(0))
            .optional()
        };
        let conn = self.store(&of.store).map_err(|e| format!("{e:?}"))?;
        let body = find(conn).map_err(|e| format!("{}: {e}", of.id))?;
        let read = |b: String| serde_json::from_str(&b).map_err(|e| format!("{}: {e}", of.id));
        body.map(read).transpose()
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
