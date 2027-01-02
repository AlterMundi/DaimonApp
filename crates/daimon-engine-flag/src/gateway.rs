//! The way back to the Gateway (#1785): answers the new core owes on a
//! surface only the Gateway serves (DaimonApp, web and voice), and the state
//! of journal items the Gateway handed over.
//!
//! An entry of the new core cannot publish in the app: the Gateway is its
//! backend. So the entry hands each such delivery here, once, under the core's
//! own delivery id, and records its publication with this store's receipt; the
//! Gateway takes the pending ones, shows them in the app (where its audio
//! client speaks them) and records its own receipt. Both writes are idempotent
//! by the delivery id, so a crash on either side, or both, repeats nothing:
//! the entry hands the same id again (ignored), the Gateway shows the same id
//! again (its projection is keyed by it too) and receipts never change once
//! written.

use std::collections::BTreeSet;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use rusqlite::{OptionalExtension, params};
use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::store::{i, u};
use crate::{ConversationKey, FlagError, FlagStore};

/// The table, created with the store (schema 3). A delivery is named by the
/// conversation that produced it and the core's id: each entry numbers its
/// own deliveries, so the id alone repeats across conversations.
pub(crate) const GATEWAY_DELIVERIES: &str =
    "CREATE TABLE IF NOT EXISTS gateway_answers(conversation TEXT NOT NULL, id TEXT NOT NULL,
    surface TEXT NOT NULL, destination TEXT NOT NULL, message TEXT, text TEXT NOT NULL,
    part INTEGER NOT NULL, parts INTEGER NOT NULL, at INTEGER NOT NULL,
    receipt TEXT, delivered_at INTEGER, file_name TEXT, file_type TEXT, file_sha256 TEXT,
    file_bytes INTEGER, tries INTEGER NOT NULL DEFAULT 0, retry_at INTEGER NOT NULL DEFAULT 0,
    failure TEXT, asked_by TEXT, PRIMARY KEY(conversation, id))";

/// Columns added to `gateway_answers` after it was first created.
pub(crate) const GATEWAY_COLUMNS: [(&str, &str); 4] = [
    ("tries", "INTEGER NOT NULL DEFAULT 0"),
    ("retry_at", "INTEGER NOT NULL DEFAULT 0"),
    ("failure", "TEXT"),
    ("asked_by", "TEXT"),
];

/// How long a delivery the Gateway failed to show waits before it is tried
/// again: doubling from one second, at most five minutes.
fn backoff(tries: u32) -> u64 {
    1000u64
        .saturating_mul(1 << tries.saturating_sub(1).min(9))
        .min(300_000)
}

/// The file a delivery sends (#1785, `SabioAstra` r3 #1797-4): its bytes are
/// staged beside the flag store ([`stage_gateway_file`]) before the delivery
/// is handed over, so handing it over transfers the file, not its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayFile {
    /// The name the person sees.
    pub name: String,
    /// Media type.
    pub media_type: String,
    /// SHA-256 of the bytes, lower-case hexadecimal.
    pub sha256: String,
    /// Size in bytes.
    pub bytes: u64,
}

/// The directory where the files of Gateway deliveries are staged: beside
/// the flag store the Gateway and the entry open, private to their user.
pub fn gateway_files(store: &Path) -> PathBuf {
    let mut dir = store.as_os_str().to_owned();
    dir.push(".files");
    PathBuf::from(dir)
}

fn file_error(what: &str, e: impl std::fmt::Display) -> FlagError {
    FlagError::File(format!("{what}: {e}"))
}

fn private_dir(dir: &Path) -> Result<(), FlagError> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(file_error("the staging directory cannot be made", e)),
    }
    let meta =
        std::fs::symlink_metadata(dir).map_err(|e| file_error("the staging directory", e))?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 {
        return Err(FlagError::File(
            "the staging directory is not private to its user".into(),
        ));
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// How many files this process began to stage.
static CALLS: AtomicU64 = AtomicU64::new(0);

/// Stages the bytes of a delivery's file beside `store`, named by their
/// SHA-256 (returned). Idempotent: bytes already there are checked whole.
pub fn stage_gateway_file(store: &Path, bytes: &[u8]) -> Result<String, FlagError> {
    let dir = gateway_files(store);
    private_dir(&dir)?;
    let sha = hex(bytes);
    let path = dir.join(&sha);
    // Kept from now on again: the bound goes by this time, so never while a
    // sweep that already looked at it may take it away.
    let touched = {
        let _held = hold(&dir, FlockOperation::LockExclusive)
            .map_err(|e| file_error("the staging directory", e))?;
        std::fs::File::open(&path).and_then(|f| f.set_modified(SystemTime::now()))
    };
    if touched.is_ok() {
        let kept = read_gateway_file(store, &sha, bytes.len() as u64)?;
        return if kept == bytes {
            Ok(sha)
        } else {
            Err(FlagError::File("a staged file changed".into()))
        };
    }
    // One that a row names is there under another name: this is one more of it, and
    // no copy. Who serves the web reads only this folder.
    let linked = || {
        let _held = hold(&dir, FlockOperation::LockExclusive)?;
        std::fs::hard_link(kept_files(store).join(&sha), &path)?;
        std::fs::File::open(&path)?.set_modified(SystemTime::now())
    };
    if read_in(&kept_files(store), &sha, bytes.len() as u64).is_ok() && linked().is_ok() {
        return Ok(sha);
    }
    // Of this call alone: the same bytes may come twice at once, also to one
    // process, and each of the two is kept whole under the one name.
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{sha}.{}.{call}", std::process::id()));
    let written = || {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        out.write_all(bytes)?;
        out.sync_all()?;
        std::fs::rename(&tmp, &path)
    };
    // One that an earlier process with this number left is of nobody.
    let done = written().or_else(|e| match e.kind() {
        ErrorKind::AlreadyExists => {
            std::fs::remove_file(&tmp)?;
            written()
        }
        _ => Err(e),
    });
    done.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        file_error("the staged file cannot be kept", e)
    })?;
    Ok(sha)
}

/// Where the files are that a row of the being's index names: for as long as
/// the row is there. Each is a second name of the staged file, never a copy, in a
/// folder that no sweep of any release looks at: what becomes of the staged name
/// (another message brings the same bytes, or its 30 days are over) is nothing to
/// this one.
pub fn kept_files(store: &Path) -> PathBuf {
    let mut dir = store.as_os_str().to_owned();
    dir.push(".kept");
    PathBuf::from(dir)
}

/// A row names this file: it is kept for as long as the row is. Whether it is:
/// not one that nobody staged. One that cannot have another name here (another
/// file system), or whose bytes are not whole, is an error.
pub fn keep_gateway_file(store: &Path, sha256: &str) -> Result<bool, FlagError> {
    let failed = |e| file_error("the file is not kept", e);
    let dir = kept_files(store);
    private_dir(&dir)?;
    let held = hold(&dir, FlockOperation::LockExclusive).map_err(failed)?;
    let here = dir.join(sha256);
    if read_in(&dir, sha256, u64::MAX).is_ok() {
        // Since now again ([`all_kept`]): the row that names it may be still to come.
        let same = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(&here, same).map_err(failed)?;
        return Ok(true);
    }
    match std::fs::hard_link(gateway_files(store).join(sha256), &here) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        done => done.map_err(failed)?,
    }
    if let Err(why) = read_in(&dir, sha256, u64::MAX) {
        std::fs::remove_file(&here).map_err(failed)?;
        return Err(why);
    }
    held.sync_all().map_err(failed)?; // Before the row that names it.
    Ok(true)
}

/// Each file that is kept: its digest, how many bytes it has, and since when it
/// is here at least.
pub fn all_kept(store: &Path) -> Result<Vec<(String, u64, SystemTime)>, FlagError> {
    let failed = |e| file_error("the files that are kept", e);
    let all = match std::fs::read_dir(kept_files(store)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        all => all.map_err(failed)?,
    };
    all.map(|one| {
        let one = one?;
        let about = one.metadata()?;
        // To give a file another name changes this time, and nobody can set it.
        let since = Duration::from_secs(u64::try_from(about.ctime()).unwrap_or(0));
        let name = one.file_name().to_string_lossy().into_owned();
        Ok((name, about.len(), SystemTime::UNIX_EPOCH + since))
    })
    .collect::<std::io::Result<_>>()
    .map_err(failed)
}

/// No row names it any more: it goes, unless it is here for less than an hour,
/// when its row may be still to come. Whether it went.
pub fn let_go_gateway_file(store: &Path, sha256: &str) -> Result<bool, FlagError> {
    let_go_after(store, sha256, FRESH)
}

fn let_go_after(store: &Path, sha256: &str, fresh: Duration) -> Result<bool, FlagError> {
    let failed = |e| file_error("the file is not let go of", e);
    let dir = kept_files(store);
    let _held = hold(&dir, FlockOperation::LockExclusive).map_err(failed)?;
    let there = all_kept(store)?.into_iter().find(|(sha, ..)| sha == sha256);
    let old = |since: SystemTime| since.elapsed().unwrap_or_default() >= fresh;
    if !there.is_some_and(|(.., since)| old(since)) {
        return Ok(false);
    }
    std::fs::remove_file(dir.join(sha256)).map_err(failed)?;
    Ok(true)
}

/// The staging directory, held for as long as what it gives is kept.
fn hold(dir: &Path, how: FlockOperation) -> std::io::Result<std::fs::File> {
    let held = std::fs::File::open(dir)?;
    flock(&held, how)?;
    Ok(held)
}

/// How long a staged file is kept, and how much of them a host keeps.
const KEPT: Duration = Duration::from_secs(30 * 24 * 3600);
const MOST_BYTES: u64 = 5_000_000_000;
/// One staged this recently is about to be handed over: it stays.
const FRESH: Duration = Duration::from_secs(3600);

/// Reads a staged file whole and checks its digest: a regular private file
/// of at most `limit` bytes, reached by no link.
pub fn read_gateway_file(store: &Path, sha256: &str, limit: u64) -> Result<Vec<u8>, FlagError> {
    read_in(&gateway_files(store), sha256, limit)
}

/// The same, of one that a row names, or that is staged yet.
pub fn read_kept_file(store: &Path, sha256: &str, limit: u64) -> Result<Vec<u8>, FlagError> {
    read_in(&kept_files(store), sha256, limit).or_else(|_| read_gateway_file(store, sha256, limit))
}

fn read_in(dir: &Path, sha256: &str, limit: u64) -> Result<Vec<u8>, FlagError> {
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(FlagError::File("not a digest".into()));
    }
    let path = dir.join(sha256);
    let meta = std::fs::symlink_metadata(&path).map_err(|e| file_error("the staged file", e))?;
    if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.len() > limit {
        return Err(FlagError::File(
            "the staged file is not a private bounded file".into(),
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(limit.saturating_add(1)).read_to_end(&mut bytes))
        .map_err(|e| file_error("the staged file cannot be read", e))?;
    if bytes.len() as u64 > limit || hex(&bytes) != sha256 {
        return Err(FlagError::File(
            "the staged file does not match its digest".into(),
        ));
    }
    Ok(bytes)
}

/// What became of the original the new core took from a journal item the
/// Gateway handed over (a heartbeat batch), written once by the entry when
/// the original reaches a terminal phase (schema 3).
pub(crate) const JOURNAL_OUTCOMES: &str =
    "CREATE TABLE IF NOT EXISTS journal_outcomes(conversation TEXT NOT NULL, dedup TEXT NOT NULL,
    outcome TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(conversation, dedup))";

/// The terminal fate of an original the new core took from the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalOutcome {
    /// A turn's result covered it with an answer: reviewed.
    Reviewed,
    /// It may have been worked on, but nothing proves a review: exposed with
    /// no outcome (uncertain), stopped by quota after acceptance
    /// (reconciliation), covered by a result with nothing for it
    /// (unanswered), or settled by a human resolve action. Possible effects
    /// are never repeated automatically, and no review is certified
    /// (`SabioAstra` r4 #1797-5).
    Unreviewed,
    /// Its turn was interrupted (a human Stop or a hold) before any result
    /// covered it: the work was dropped. It may have done something before.
    Dropped,
    /// It ended without any turn having it: proven that nothing of it ran.
    NotRun,
}

impl JournalOutcome {
    /// The stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reviewed => "reviewed",
            Self::Unreviewed => "unreviewed",
            Self::Dropped => "dropped",
            Self::NotRun => "not_run",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "reviewed" => Some(Self::Reviewed),
            "unreviewed" => Some(Self::Unreviewed),
            "dropped" => Some(Self::Dropped),
            "not_run" => Some(Self::NotRun),
            _ => None,
        }
    }
}

/// One answer of a new-core conversation for a surface the Gateway serves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayDelivery {
    /// The core's delivery id: the one identity on both sides.
    pub id: String,
    /// The new-core conversation that answers.
    pub conversation: ConversationKey,
    /// The surface (`web`).
    pub surface: String,
    /// The surface's conversation key the answer is promised to (for the app,
    /// the Gateway conversation `CHAT:THREAD` where the human wrote).
    pub destination: String,
    /// The surface's original it answers (the app's input id), when known.
    pub message: Option<String>,
    /// The text.
    pub text: String,
    /// Part index, from 0.
    pub part: u32,
    /// Number of parts of this answer.
    pub parts: u32,
    /// The Gateway's receipt, once shown.
    pub receipt: Option<String>,
    /// Whose it is, when what it says was not said to the person, as the
    /// stream says it (`asked_by`). No part of what the delivery is.
    #[serde(default)]
    pub asked_by: Option<serde_json::Value>,
    /// The file it sends, staged beside the store.
    #[serde(default)]
    pub file: Option<GatewayFile>,
}

const COLUMNS: &str = "id, conversation, surface, destination, message, text, part, parts, receipt,
    file_name, file_type, file_sha256, file_bytes, asked_by";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<GatewayDelivery> {
    Ok(GatewayDelivery {
        id: r.get(0)?,
        conversation: ConversationKey::new(r.get::<_, String>(1)?),
        surface: r.get(2)?,
        destination: r.get(3)?,
        message: r.get(4)?,
        text: r.get(5)?,
        part: u32::try_from(u(r.get(6)?)).unwrap_or(0),
        parts: u32::try_from(u(r.get(7)?)).unwrap_or(1),
        receipt: r.get(8)?,
        asked_by: (r.get::<_, Option<String>>(13)?).and_then(|w| serde_json::from_str(&w).ok()),
        file: match (
            r.get::<_, Option<String>>(9)?,
            r.get::<_, Option<String>>(10)?,
            r.get::<_, Option<String>>(11)?,
        ) {
            (Some(name), Some(media_type), Some(sha256)) => Some(GatewayFile {
                name,
                media_type,
                sha256,
                bytes: u(r.get::<_, Option<i64>>(12)?.unwrap_or(0)),
            }),
            _ => None,
        },
    })
}

impl FlagStore {
    /// The entry hands one delivery to the Gateway, idempotent by its
    /// conversation and id. The same delivery handed again changes nothing;
    /// other content under the same identity is refused
    /// ([`FlagError::DeliveryConflict`]), never acknowledged. Returns this
    /// store's receipt for it.
    pub fn hand_to_gateway(&mut self, d: &GatewayDelivery, now: u64) -> Result<String, FlagError> {
        let receipt = format!("gateway:{}:{}", d.conversation.as_str(), d.id);
        if let Some(known) = self.gateway_delivery(&d.conversation, &d.id)? {
            let same = (
                &known.surface,
                &known.destination,
                &known.message,
                &known.text,
                known.part,
                known.parts,
                &known.file,
            ) == (
                &d.surface,
                &d.destination,
                &d.message,
                &d.text,
                d.part,
                d.parts,
                &d.file,
            );
            return if same {
                Ok(receipt)
            } else {
                Err(FlagError::DeliveryConflict(
                    d.conversation.clone(),
                    d.id.clone(),
                ))
            };
        }
        self.conn.execute(
            "INSERT INTO gateway_answers(id, conversation, surface, destination, message,
               text, part, parts, at, file_name, file_type, file_sha256, file_bytes,
               asked_by)
               VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                d.id,
                d.conversation.as_str(),
                d.surface,
                d.destination,
                d.message,
                d.text,
                i64::from(d.part),
                i64::from(d.parts),
                i(now),
                d.file.as_ref().map(|f| f.name.as_str()),
                d.file.as_ref().map(|f| f.media_type.as_str()),
                d.file.as_ref().map(|f| f.sha256.as_str()),
                d.file.as_ref().map(|f| i(f.bytes)),
                d.asked_by.as_ref().map(ToString::to_string),
            ],
        )?;
        Ok(receipt)
    }

    /// Bounds the files staged beside `store`: those older than 30 days go,
    /// and past 5 GB the oldest, never one that a delivery not shown yet or a
    /// message not taken yet still needs, nor one staged in the last hour. The 5 GB
    /// are what a sweep goes back to, not a ceiling at every moment. One that a row
    /// names ([`keep_gateway_file`]) takes nothing here: to remove this name of it
    /// would free no byte. Those are counted apart, before anything else, and where
    /// they are more than 5 GB it says so: none of them is ever removed here. One
    /// sweep at a time: another one meanwhile does nothing.
    pub fn bound_gateway_files(&self, store: &Path) -> Result<(), FlagError> {
        self.bound_files(store, MOST_BYTES)
    }

    fn bound_files(&self, store: &Path, most: u64) -> Result<(), FlagError> {
        let failed = |e| file_error("the staging directory", e);
        let dir = gateway_files(store);
        let all = all_kept(store)?;
        let named: u64 = all.iter().map(|(_, bytes, _)| bytes).sum();
        let told = if named > most {
            Err(FlagError::File(format!(
                "the files that rows name are {named} bytes, more than {most}: none of them was removed"
            )))
        } else {
            Ok(())
        };
        let _held = match hold(&dir, FlockOperation::NonBlockingLockExclusive) {
            Ok(held) => held,
            // Nothing was staged yet, or another sweep has it.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::WouldBlock) => {
                return told;
            }
            Err(e) => return Err(failed(e)),
        };
        let age = |m: &std::fs::Metadata| {
            let at = m.modified().unwrap_or(SystemTime::now());
            at.elapsed().unwrap_or_default()
        };
        let kept: BTreeSet<_> = all.into_iter().map(|(sha, ..)| sha).collect();
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            if let Ok(m) = entry.metadata()
                && m.is_file()
            {
                let named = kept.contains(&*entry.file_name().to_string_lossy());
                files.push((age(&m), if named { 0 } else { m.len() }, entry.path()));
            }
        }
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        let mut owed = self.conn.prepare(
            "SELECT EXISTS(SELECT 1 FROM gateway_answers WHERE receipt IS NULL AND file_sha256 = ?1)
                 OR EXISTS(SELECT 1 FROM outbox WHERE state <> 'settled' AND instr(document, ?1))
                 OR EXISTS(SELECT 1 FROM journal WHERE applied = 0 AND instr(payload, ?1))",
        )?;
        for (old, bytes, path) in files {
            if old < FRESH || (old < KEPT && total <= most) {
                break;
            }
            if old < KEPT && bytes == 0 {
                continue;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if !name.starts_with('.') && owed.query_row([&name], |r| r.get(0))? {
                continue;
            }
            std::fs::remove_file(&path).map_err(failed)?;
            total -= bytes;
        }
        told
    }

    /// Deliveries the Gateway has not shown yet, oldest first.
    pub fn gateway_pending(&self, limit: usize) -> Result<Vec<GatewayDelivery>, FlagError> {
        let mut q = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM gateway_answers WHERE receipt IS NULL ORDER BY at, rowid LIMIT ?1"
        ))?;
        let rows = q.query_map(params![i64::try_from(limit).unwrap_or(i64::MAX)], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Deliveries due to be shown at `now`: pending, and not waiting after a
    /// failed attempt. One that keeps failing goes behind the others, so it
    /// never holds back answers of this or any other conversation
    /// (`SabioAstra` r4 #1797-4).
    pub fn gateway_due(&self, limit: usize, now: u64) -> Result<Vec<GatewayDelivery>, FlagError> {
        let mut q = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM gateway_answers WHERE receipt IS NULL AND retry_at <= ?2
             ORDER BY retry_at, at, rowid LIMIT ?1"
        ))?;
        let rows = q.query_map(
            params![i64::try_from(limit).unwrap_or(i64::MAX), i(now)],
            row,
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The Gateway could not show the delivery: it is tried again after a
    /// growing wait. Returns how many attempts failed so far.
    pub fn gateway_failed(
        &mut self,
        conversation: &ConversationKey,
        id: &str,
        failure: &str,
        now: u64,
    ) -> Result<u32, FlagError> {
        let tries: Option<i64> = self
            .conn
            .query_row(
                "SELECT tries FROM gateway_answers WHERE conversation = ?1 AND id = ?2 AND receipt IS NULL",
                params![conversation.as_str(), id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(tries) = tries else { return Ok(0) };
        let tries = u32::try_from(tries).unwrap_or(u32::MAX).saturating_add(1);
        self.conn.execute(
            "UPDATE gateway_answers SET tries = ?3, retry_at = ?4, failure = ?5
             WHERE conversation = ?1 AND id = ?2 AND receipt IS NULL",
            params![
                conversation.as_str(),
                id,
                i64::from(tries),
                i(now.saturating_add(backoff(tries))),
                failure
            ],
        )?;
        Ok(tries)
    }

    /// One delivery, by its conversation and id.
    pub fn gateway_delivery(
        &self,
        conversation: &ConversationKey,
        id: &str,
    ) -> Result<Option<GatewayDelivery>, FlagError> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM gateway_answers WHERE conversation = ?1 AND id = ?2"
                ),
                params![conversation.as_str(), id],
                row,
            )
            .optional()?)
    }

    /// The Gateway showed the delivery: its receipt, written once.
    pub fn gateway_delivered(
        &mut self,
        conversation: &ConversationKey,
        id: &str,
        receipt: &str,
        now: u64,
    ) -> Result<(), FlagError> {
        self.conn.execute(
            "UPDATE gateway_answers SET receipt = ?3, delivered_at = ?4
             WHERE conversation = ?1 AND id = ?2 AND receipt IS NULL",
            params![conversation.as_str(), id, receipt, i(now)],
        )?;
        Ok(())
    }

    /// Whether the journal item of a conversation under `dedup` was applied
    /// by the engine that took it: `None` when there is no such item (never
    /// journaled, or compacted, which only happens once it was applied).
    pub fn journal_applied(
        &self,
        key: &ConversationKey,
        dedup: &str,
    ) -> Result<Option<bool>, FlagError> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT applied FROM journal WHERE conversation = ?1 AND dedup = ?2 AND NOT {}",
                    crate::heard::ROW
                ),
                params![key.as_str(), dedup],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|a| a != 0))
    }

    /// The entry records the terminal fate of the original it took from the
    /// conversation's journal item under `dedup`. The first one stays: an
    /// original is terminal once.
    pub fn record_outcome(
        &mut self,
        key: &ConversationKey,
        dedup: &str,
        outcome: JournalOutcome,
        now: u64,
    ) -> Result<(), FlagError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO journal_outcomes(conversation, dedup, outcome, at) VALUES(?1, ?2, ?3, ?4)",
            params![key.as_str(), dedup, outcome.as_str(), i(now)],
        )?;
        Ok(())
    }

    /// The terminal fate of the original taken from the item under `dedup`,
    /// once the entry recorded it (`None`: not yet terminal, or never taken).
    pub fn journal_outcome(
        &self,
        key: &ConversationKey,
        dedup: &str,
    ) -> Result<Option<JournalOutcome>, FlagError> {
        Ok(self
            .conn
            .query_row(
                "SELECT outcome FROM journal_outcomes WHERE conversation = ?1 AND dedup = ?2",
                params![key.as_str(), dedup],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .as_deref()
            .and_then(JournalOutcome::parse))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EntryPoint, IngressKind};
    use serde_json::json;

    fn answer(id: &str, text: &str) -> GatewayDelivery {
        GatewayDelivery {
            id: id.into(),
            conversation: ConversationKey::topic(100, 8),
            surface: "web".into(),
            destination: "100:1".into(),
            message: Some("input-1".into()),
            text: text.into(),
            part: 0,
            parts: 1,
            receipt: None,
            asked_by: None,
            file: None,
        }
    }

    /// `SabioAstra` r3 #1797-4: a file is transferred with its delivery: its
    /// bytes are staged privately, read back whole and checked by digest.
    #[test]
    fn a_file_is_staged_whole_and_read_back_by_its_digest() -> Result<(), FlagError> {
        let dir = std::env::temp_dir().join(format!("flag-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| file_error("test", e))?;
        let store = dir.join("flag.sqlite");
        let sha = stage_gateway_file(&store, b"%PDF bytes")?;
        assert_eq!(
            stage_gateway_file(&store, b"%PDF bytes")?,
            sha,
            "idempotent"
        );
        assert_eq!(read_gateway_file(&store, &sha, 1024)?, b"%PDF bytes");
        assert!(read_gateway_file(&store, &sha, 3).is_err(), "bounded");
        std::fs::write(gateway_files(&store).join(&sha), b"other")
            .map_err(|e| file_error("test", e))?;
        assert!(
            read_gateway_file(&store, &sha, 1024).is_err(),
            "checked by digest"
        );
        let mut s = FlagStore::memory()?;
        let mut d = answer("d-f", "here");
        d.file = Some(GatewayFile {
            name: "r.pdf".into(),
            media_type: "application/pdf".into(),
            sha256: sha.clone(),
            bytes: 10,
        });
        s.hand_to_gateway(&d, 1)?;
        let kept = s.gateway_delivery(&ConversationKey::topic(100, 8), "d-f")?;
        assert_eq!(kept.and_then(|d| d.file).map(|f| f.sha256), Some(sha));
        std::fs::remove_dir_all(&dir).map_err(|e| file_error("test", e))?;
        Ok(())
    }

    /// The oldest go, at 30 days or past the bound of the host, never one that
    /// a delivery or a message still needs, nor one just staged again.
    #[test]
    fn staged_files_are_bounded_and_never_one_that_is_owed() -> Result<(), FlagError> {
        let dir = std::env::temp_dir().join(format!("flag-bound-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| file_error("test", e))?;
        let store = dir.join("flag.sqlite");
        let mut s = FlagStore::memory()?;
        s.bound_gateway_files(&store)?; // Nothing was ever staged.
        let staged = |body: &[u8], days: u64| -> Result<String, FlagError> {
            let sha = stage_gateway_file(&store, body)?;
            let at = SystemTime::now() - Duration::from_secs(days * 24 * 3600);
            std::fs::File::open(gateway_files(&store).join(&sha))
                .and_then(|f| f.set_modified(at))
                .map_err(|e| file_error("test", e))?;
            Ok(sha)
        };
        let there = |sha: &str| read_gateway_file(&store, sha, 100).is_ok();
        let (shown, sent) = (staged(b"answer", 40)?, staged(b"message", 41)?);
        let (old, again) = (staged(b"old", 31)?, staged(b"again", 31)?);
        let (ten, five) = (staged(b"tenth day", 10)?, staged(b"fifth day", 5)?);
        let mut d = answer("d-f", "here");
        d.file = Some(GatewayFile {
            name: "r.pdf".into(),
            media_type: "application/pdf".into(),
            sha256: shown.clone(),
            bytes: 6,
        });
        s.hand_to_gateway(&d, 1)?;
        let k = ConversationKey::topic(100, 8);
        s.assign(&k, Engine::New, 1)?;
        let brought = json!({"files": [{"sha256": sent}]});
        let (door, kind) = (EntryPoint::Web, IngressKind::Human);
        s.admit(&k, Engine::Gateway, door, kind, "web:1", &brought, 2)?;
        stage_gateway_file(&store, b"again")?;
        s.bound_gateway_files(&store)?;
        assert!(!there(&old));
        assert!(
            [&shown, &sent, &again, &ten, &five]
                .iter()
                .all(|f| there(f))
        );
        // Past the bound the oldest that may go goes, and no more than needed.
        s.bound_files(&store, 30)?;
        assert!(!there(&ten));
        assert!([&shown, &sent, &again, &five].iter().all(|f| there(f)));
        s.gateway_delivered(&d.conversation, "d-f", "native:1", 3)?;
        s.bound_gateway_files(&store)?;
        assert!(!there(&shown) && there(&sent));
        std::fs::remove_dir_all(&dir).map_err(|e| file_error("test", e))?;
        Ok(())
    }

    /// How a release of before sweeps and stages (`915841633` and `312101510`): by
    /// the age of a name in the one folder, which each message that brings the
    /// same bytes sets again.
    fn as_before(store: &Path) -> std::io::Result<()> {
        for one in std::fs::read_dir(gateway_files(store))? {
            let one = one?;
            let at = one.metadata()?.modified()?;
            if one.metadata()?.is_file() && at.elapsed().unwrap_or_default() >= KEPT {
                std::fs::remove_file(one.path())?;
            }
        }
        Ok(())
    }

    fn test_store(name: &str) -> Result<(PathBuf, PathBuf), FlagError> {
        let dir = std::env::temp_dir().join(format!("flag-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| file_error("test", e))?;
        let store = dir.join("flag.sqlite");
        Ok((dir, store))
    }

    fn aged(store: &Path, sha: &str, by: Duration) -> Result<(), FlagError> {
        std::fs::File::open(gateway_files(store).join(sha))
            .and_then(|f| f.set_modified(SystemTime::now() - by))
            .map_err(|e| file_error("test", e))
    }

    /// A file that a row names stays, whoever stages it again and sweeps, and
    /// however old the staged one is; it is one file and not two.
    #[test]
    fn what_a_row_names_is_kept_whatever_becomes_of_the_staged_name() -> Result<(), FlagError> {
        let (dir, store) = test_store("named")?;
        let s = FlagStore::open(&store)?;
        assert!(
            !keep_gateway_file(&store, &"0".repeat(64))?,
            "nobody has it"
        );
        let named = stage_gateway_file(&store, b"named")?;
        let other = stage_gateway_file(&store, b"other")?;
        assert!(keep_gateway_file(&store, &named)? && keep_gateway_file(&store, &named)?);
        let inode = |dir: PathBuf| std::fs::metadata(dir.join(&named)).map(|m| m.ino());
        assert_eq!(
            inode(gateway_files(&store)).ok(),
            inode(kept_files(&store)).ok()
        );
        // Another message brings the same bytes, to this release or to one of before.
        for _ in 0..2 {
            assert_eq!(stage_gateway_file(&store, b"named")?, named);
            aged(&store, &named, KEPT * 2)?;
            as_before(&store).map_err(|e| file_error("test", e))?;
            assert!(read_gateway_file(&store, &named, 9).is_err(), "swept");
            assert_eq!(read_kept_file(&store, &named, 9)?, b"named");
            // And once more: who serves the web reads only what is staged.
            assert_eq!(stage_gateway_file(&store, b"named")?, named);
            s.bound_gateway_files(&store)?;
            assert_eq!(read_gateway_file(&store, &named, 9)?, b"named");
            assert_eq!(
                inode(gateway_files(&store)).ok(),
                inode(kept_files(&store)).ok(),
                "no copy"
            );
        }
        aged(&store, &other, KEPT * 2).ok();
        s.bound_gateway_files(&store)?;
        assert!(
            read_kept_file(&store, &other, 9).is_err(),
            "no row names it"
        );
        assert_eq!(read_kept_file(&store, &named, 9)?, b"named");
        let all = all_kept(&store)?;
        assert_eq!((all.len(), &all[0].0, all[0].1), (1, &named, 5));
        assert!(
            !let_go_gateway_file(&store, &named)?,
            "its row may be to come"
        );
        assert!(let_go_after(&store, &named, Duration::ZERO)?);
        assert!(all_kept(&store)?.is_empty(), "only the staged name is left");
        std::fs::remove_dir_all(&dir).map_err(|e| file_error("test", e))
    }

    /// Who stages a file writes it beside and renames it later: it may take the
    /// place of the staged one that a row named meanwhile.
    #[test]
    fn a_late_rename_takes_nothing_from_what_a_row_names() -> Result<(), FlagError> {
        let (dir, store) = test_store("late")?;
        let named = stage_gateway_file(&store, b"named")?;
        let late = gateway_files(&store).join(".late");
        std::fs::write(&late, b"named").map_err(|e| file_error("test", e))?;
        assert!(keep_gateway_file(&store, &named)?);
        std::fs::rename(&late, gateway_files(&store).join(&named))
            .map_err(|e| file_error("test", e))?;
        aged(&store, &named, KEPT * 2)?;
        as_before(&store).map_err(|e| file_error("test", e))?;
        assert_eq!(read_kept_file(&store, &named, 9)?, b"named");
        std::fs::remove_dir_all(&dir).map_err(|e| file_error("test", e))
    }

    /// One that cannot be kept is never said to be.
    #[test]
    fn what_cannot_be_kept_is_told() -> Result<(), FlagError> {
        let (dir, store) = test_store("cannot")?;
        let sha = stage_gateway_file(&store, b"named")?;
        std::fs::write(gateway_files(&store).join(&sha), b"other")
            .map_err(|e| file_error("test", e))?;
        assert!(keep_gateway_file(&store, &sha).is_err(), "not its bytes");
        assert!(all_kept(&store)?.is_empty());
        // Another file system, where the host of the test has one.
        let other = Path::new("/dev/shm");
        let here = std::fs::metadata(&dir).map_err(|e| file_error("test", e))?;
        if std::fs::metadata(other).is_ok_and(|m| m.dev() != here.dev()) {
            let there = other.join(format!("flag-cannot-{}", std::process::id()));
            private_dir(&there)?;
            let sha = stage_gateway_file(&store, b"far")?;
            std::fs::remove_dir(kept_files(&store)).map_err(|e| file_error("test", e))?;
            std::os::unix::fs::symlink(&there, kept_files(&store))
                .map_err(|e| file_error("test", e))?;
            assert!(keep_gateway_file(&store, &sha).is_err());
            std::fs::remove_dir_all(&there).map_err(|e| file_error("test", e))?;
        }
        std::fs::remove_dir_all(&dir).map_err(|e| file_error("test", e))
    }

    /// Those that rows name are counted whatever else is there, and take the
    /// place of no other.
    #[test]
    fn more_than_the_bound_of_what_rows_name_is_told() -> Result<(), FlagError> {
        let (dir, store) = test_store("more")?;
        let s = FlagStore::open(&store)?;
        let named = stage_gateway_file(&store, b"named")?;
        assert!(keep_gateway_file(&store, &named)?);
        let fresh = stage_gateway_file(&store, b"ten")?;
        aged(&store, &fresh, Duration::from_secs(600))?;
        let day = stage_gateway_file(&store, b"day")?;
        aged(&store, &day, Duration::from_secs(24 * 3600))?;
        s.bound_files(&store, 6)?;
        assert!(
            read_gateway_file(&store, &day, 9).is_ok(),
            "6 that nobody names"
        );
        let told = s.bound_files(&store, 4).map_err(|e| e.to_string());
        assert!(told.is_err_and(|e| e.contains("5 bytes, more than 4")));
        assert!(
            read_gateway_file(&store, &day, 9).is_err(),
            "the oldest that may go"
        );
        assert!(read_gateway_file(&store, &fresh, 9).is_ok());
        assert_eq!(read_kept_file(&store, &named, 9)?, b"named");
        std::fs::remove_dir_all(&dir).map_err(|e| file_error("test", e))
    }

    /// Every entry of the host sweeps: together they remove what one would.
    #[test]
    fn sweeps_at_once_remove_no_more_than_one() -> Result<(), FlagError> {
        let dir = std::env::temp_dir().join(format!("flag-sweeps-{}", std::process::id()));
        let store = dir.join("flag.sqlite");
        let files = gateway_files(&store);
        std::fs::create_dir_all(&dir).map_err(|e| file_error("test", e))?;
        private_dir(&files)?;
        let path = |n: u64| files.join(format!("{n:064}"));
        for _ in 0..20 {
            for n in 0..101 {
                let at = SystemTime::now() - Duration::from_secs(7200 + 60 * (101 - n));
                std::fs::write(path(n), b"0123456789")
                    .and_then(|()| std::fs::File::open(path(n))?.set_modified(at))
                    .map_err(|e| file_error("test", e))?;
            }
            // Opened before: one that failed here would leave the others waiting.
            let stores = [(); 4].map(|()| FlagStore::open(&store));
            let stores = stores.into_iter().collect::<Result<Vec<_>, _>>()?;
            let (at_once, store) = (&std::sync::Barrier::new(4), &store);
            std::thread::scope(|scope| {
                let sweep = |s: FlagStore| {
                    scope.spawn(move || {
                        at_once.wait();
                        s.bound_files(store, 1000)
                    })
                };
                let all: Vec<_> = stores.into_iter().map(sweep).collect();
                all.into_iter().try_for_each(|t| t.join().unwrap_or(Ok(())))
            })?;
            assert!(!path(0).exists() && (1..101).all(|n| path(n).exists()));
        }
        // While one is at work, another does nothing.
        let held =
            hold(&files, FlockOperation::LockExclusive).map_err(|e| file_error("test", e))?;
        FlagStore::open(&store)?.bound_files(&store, 0)?;
        assert!(path(1).exists());
        drop(held);
        // One that cannot be opened is told: only one that is held is skipped.
        std::fs::remove_dir_all(&files)
            .and_then(|()| std::os::unix::fs::symlink(&files, &files))
            .map_err(|e| file_error("test", e))?;
        assert!(FlagStore::open(&store)?.bound_files(&store, 0).is_err());
        std::fs::remove_dir_all(&dir).map_err(|e| file_error("test", e))?;
        Ok(())
    }

    /// `SabioAstra` r4 #1797-4: deliveries that keep failing never hold back
    /// the others, of this or another conversation: each failure sends one
    /// behind the due ones until its wait is over.
    #[test]
    fn failing_deliveries_never_block_the_rest() -> Result<(), FlagError> {
        let mut s = FlagStore::memory()?;
        let k = ConversationKey::topic(100, 8);
        for n in 0..20 {
            s.hand_to_gateway(&answer(&format!("bad-{n:02}"), "x"), 1)?;
        }
        let mut good = answer("good", "y");
        good.conversation = ConversationKey::topic(100, 9);
        s.hand_to_gateway(&good, 2)?;
        let due = s.gateway_due(16, 10)?;
        assert_eq!(due.len(), 16);
        for d in &due {
            assert_eq!(s.gateway_failed(&d.conversation, &d.id, "no", 10)?, 1);
        }
        let due = s.gateway_due(16, 11)?;
        assert!(due.iter().any(|d| d.id == "good"), "{due:?}");
        assert_eq!(due.len(), 5);
        // After the wait the failed ones are due again; a second failure
        // waits longer.
        assert_eq!(s.gateway_due(16, 1010)?.len(), 16);
        assert_eq!(s.gateway_failed(&k, "bad-00", "no", 1010)?, 2);
        assert!(!s.gateway_due(100, 2000)?.iter().any(|d| d.id == "bad-00"));
        assert!(s.gateway_due(100, 3010)?.iter().any(|d| d.id == "bad-00"));
        // A receipt ends it.
        s.gateway_delivered(&k, "bad-00", "unshown:x", 3011)?;
        assert_eq!(s.gateway_failed(&k, "bad-00", "no", 3012)?, 0);
        Ok(())
    }

    #[test]
    fn a_delivery_is_handed_and_shown_once() -> Result<(), FlagError> {
        let mut s = FlagStore::memory()?;
        let k = ConversationKey::topic(100, 8);
        let receipt = s.hand_to_gateway(&answer("d-1", "hello"), 1)?;
        assert_eq!(receipt, "gateway:100:8:d-1");
        // Handed again after a crash: the same receipt, nothing new.
        assert_eq!(s.hand_to_gateway(&answer("d-1", "hello"), 2)?, receipt);
        let pending = s.gateway_pending(10)?;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].text, "hello");
        s.gateway_delivered(&k, "d-1", "native:7", 3)?;
        s.gateway_delivered(&k, "d-1", "native:8", 4)?;
        assert!(s.gateway_pending(10)?.is_empty());
        let shown = s.gateway_delivery(&k, "d-1")?.map(|d| d.receipt);
        assert_eq!(
            shown,
            Some(Some("native:7".into())),
            "the first receipt stays"
        );
        Ok(())
    }

    /// `SabioAstra` r3 #1797-1: two entries number their deliveries alike; the
    /// same id from 100:8 and 100:9 are two deliveries, each shown and
    /// acknowledged on its own. Other content under the same conversation
    /// and id is a conflict, not a silent acknowledgement.
    #[test]
    fn a_delivery_is_named_by_its_conversation_and_a_mismatch_is_a_conflict()
    -> Result<(), FlagError> {
        let mut s = FlagStore::memory()?;
        let mut other = answer("d-e0000000007", "from nine");
        other.conversation = ConversationKey::topic(100, 9);
        let eight = s.hand_to_gateway(&answer("d-e0000000007", "from eight"), 1)?;
        let nine = s.hand_to_gateway(&other, 1)?;
        assert_ne!(eight, nine);
        let pending = s.gateway_pending(10)?;
        assert_eq!(pending.len(), 2, "{pending:?}");
        s.gateway_delivered(
            &ConversationKey::topic(100, 9),
            "d-e0000000007",
            "native:1",
            2,
        )?;
        let left = s.gateway_pending(10)?;
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].text, "from eight");
        let clash = s.hand_to_gateway(&answer("d-e0000000007", "changed"), 3);
        assert!(
            matches!(clash, Err(FlagError::DeliveryConflict(..))),
            "{clash:?}"
        );
        let kept = s.gateway_delivery(&ConversationKey::topic(100, 8), "d-e0000000007")?;
        assert_eq!(kept.map(|d| d.text).as_deref(), Some("from eight"));
        Ok(())
    }

    #[test]
    fn the_applied_state_of_a_journal_item_is_read_by_its_dedup() -> Result<(), FlagError> {
        let mut s = FlagStore::memory()?;
        let k = ConversationKey::topic(100, 1);
        s.assign(&k, Engine::New, 1)?;
        assert_eq!(s.journal_applied(&k, "heartbeat:b-1")?, None);
        s.admit(
            &k,
            Engine::Gateway,
            EntryPoint::Heartbeat,
            IngressKind::Return,
            "heartbeat:b-1",
            &json!({"text": "batch"}),
            2,
        )?;
        assert_eq!(s.journal_applied(&k, "heartbeat:b-1")?, Some(false));
        let taken = s.claim_conversation(Engine::New, &k, 3, 10)?;
        assert_eq!(s.journal_applied(&k, "heartbeat:b-1")?, Some(false));
        s.ack(Engine::New, taken[0].seq)?;
        assert_eq!(s.journal_applied(&k, "heartbeat:b-1")?, Some(true));
        Ok(())
    }

    #[test]
    fn an_outcome_is_recorded_once() -> Result<(), FlagError> {
        let mut s = FlagStore::memory()?;
        let k = ConversationKey::topic(100, 1);
        assert_eq!(s.journal_outcome(&k, "heartbeat:b-1")?, None);
        s.record_outcome(&k, "heartbeat:b-1", JournalOutcome::Dropped, 1)?;
        s.record_outcome(&k, "heartbeat:b-1", JournalOutcome::Reviewed, 2)?;
        assert_eq!(
            s.journal_outcome(&k, "heartbeat:b-1")?,
            Some(JournalOutcome::Dropped),
            "the first stays"
        );
        let other = ConversationKey::topic(100, 2);
        assert_eq!(s.journal_outcome(&other, "heartbeat:b-1")?, None);
        Ok(())
    }

    /// #1785: a heartbeat batch journaled twice under its key (a Gateway that
    /// crashed before it marked the batch) is one journal item: the repeated
    /// admission is reported as a duplicate and nothing new is journaled.
    #[test]
    fn a_repeated_heartbeat_key_is_one_journal_item() -> Result<(), FlagError> {
        let mut s = FlagStore::memory()?;
        let k = ConversationKey::topic(100, 1);
        s.assign(&k, Engine::New, 1)?;
        let first = s.admit(
            &k,
            Engine::Gateway,
            EntryPoint::Heartbeat,
            IngressKind::Return,
            "heartbeat:b-1:r",
            &json!({"text": "batch"}),
            2,
        )?;
        let again = s.admit(
            &k,
            Engine::Gateway,
            EntryPoint::Heartbeat,
            IngressKind::Return,
            "heartbeat:b-1:r",
            &json!({"text": "batch"}),
            3,
        )?;
        assert!(
            matches!(
                first,
                crate::Admission::Journaled {
                    duplicate: false,
                    ..
                }
            ),
            "{first:?}"
        );
        assert!(
            matches!(
                again,
                crate::Admission::Journaled {
                    duplicate: true,
                    ..
                }
            ),
            "{again:?}"
        );
        assert_eq!(s.journal(&k)?.len(), 1);
        Ok(())
    }
}
