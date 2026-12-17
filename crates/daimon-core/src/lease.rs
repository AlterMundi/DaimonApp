//! Who owns the processes of a native session that can outlive the worker that
//! started them (#1635). The worker holds the session's lock
//! (`adapter-NAME.lock`) and writes beside it, in `adapter-NAME.owner`, which
//! processes these are, before it gives them any work. While the lock is held
//! they are the worker's. Once nobody holds it, the next worker of the session
//! takes them over or ends them, and where none will come the entry does
//! ([`reap`]).
//!
//! A process that is meant to outlive its worker has a term too: the time of
//! the last change of that file plus [`Kept::term_ms`]. The worker renews it, and
//! the entry for a session it still serves. A guard below the process ends it
//! when the term is over ([`guard`]), so also where no entry runs any more.
//!
//! Whoever ends or replaces what a record names holds the lock and has read
//! the record. One that is there and cannot be read ([`Lease::read`]) names
//! somebody unknown: the session is not taken over and nothing is ended.

use std::fs::File;
use std::io::{Error, ErrorKind};
use std::os::unix::process::parent_id;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ids::{ConversationId, SessionId};
use crate::process::{self, ProcessId};

/// The term of a process that outlives its worker.
pub const TERM: Duration = Duration::from_secs(24 * 3600);
const END: Duration = Duration::from_secs(2);

/// A process that is meant to outlive its worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// It.
    pub process: ProcessId,
    /// What it is for.
    pub purpose: String,
    /// How long it lives without its file being renewed.
    pub term_ms: u64,
}

/// What the holder of a session's lock says of itself.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Lease {
    /// The worker.
    pub worker: Option<ProcessId>,
    /// Where it can be asked.
    pub socket: PathBuf,
    /// The harness processes it started, which end with it.
    pub natives: Vec<ProcessId>,
    /// The session and the conversation it serves.
    pub session: Option<SessionId>,
    /// The conversation.
    pub conversation: Option<ConversationId>,
    /// The process that goes on without it.
    pub kept: Option<Kept>,
}

impl Lease {
    /// What a file says; none where there is no file, or where it was written
    /// before this boot, which ended all it could name.
    ///
    /// # Errors
    /// It is there and cannot be read: whom it names is not known.
    pub fn read(path: &Path) -> std::io::Result<Option<Self>> {
        let body = std::fs::read(path);
        let e = match body.and_then(|body| Ok(serde_json::from_slice(&body)?)) {
            Ok(lease) => return Ok(Some(lease)),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => e,
        };
        let written = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if written
            .zip(process::booted())
            .is_some_and(|(at, boot)| at < boot)
        {
            return Ok(None);
        }
        let path = path.display();
        Err(Error::new(
            e.kind(),
            format!("{path} does not say which processes may still run: {e}"),
        ))
    }

    /// Replaces the file whole: after a write that fails, even halfway, it
    /// still names its holder.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let body = serde_json::to_vec(self)?;
        let tmp = path.with_extension("owner-tmp");
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, path)
    }
}

/// Ends the parent of this process, number `server`, once nobody has held the
/// lock of its session, or renewed its record, for the term. Without a record
/// the term runs from now. Returns when the parent is gone.
pub fn guard(lock: &Path, term: Duration, server: u32) {
    let owned = ProcessId::of(server);
    let started = SystemTime::now();
    // Held open, so it says who holds it also once its directory is gone.
    let mut file = File::options().write(true).open(lock);
    let over = || {
        let at = match std::fs::metadata(lock.with_extension("owner")).and_then(|m| m.modified()) {
            Err(e) if e.kind() == ErrorKind::NotFound => started,
            at => at?,
        };
        Ok::<_, Error>(
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|age| age > term),
        )
    };
    let step = (term / 8).clamp(Duration::from_millis(50), Duration::from_secs(60));
    let mut seen = false;
    while parent_id() == server {
        std::thread::sleep(step);
        // Looked at twice, so a machine that slept does not end what its
        // owner is about to renew.
        let twice = std::mem::replace(&mut seen, over().unwrap_or(false)) && seen;
        match &file {
            Ok(lock) if twice && flock(lock, FlockOperation::NonBlockingLockExclusive).is_ok() => {
                if over().unwrap_or(false) && parent_id() == server {
                    let _ = owned.as_ref().is_some_and(|p| p.terminate(END));
                }
                let _ = flock(lock, FlockOperation::Unlock);
            }
            Ok(_) => {}
            Err(_) => file = File::options().write(true).open(lock),
        }
    }
}

fn all(dir: &Path) -> impl Iterator<Item = PathBuf> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<PathBuf> = files.map(|e| e.path()).collect();
    files.retain(|p| p.extension().is_some_and(|e| e == "owner"));
    files.sort();
    files.into_iter()
}

/// Ends what the workers of a state directory left and nobody will take over:
/// the harness processes of a worker that is gone, and what it kept for a
/// session that is not among `served`. A session whose lock is held is not
/// touched, nor a process that is not the one written down, nor anything
/// where that cannot be read.
pub fn reap(dir: &Path, served: &[SessionId]) {
    for path in all(dir) {
        let Ok(lock) = File::options()
            .write(true)
            .open(path.with_extension("lock"))
        else {
            continue;
        };
        if flock(&lock, FlockOperation::NonBlockingLockExclusive).is_err() {
            continue;
        }
        // The next worker waits for the lock meanwhile.
        let lease = match Lease::read(&path) {
            Ok(lease) => lease.unwrap_or_default(),
            Err(e) => {
                eprintln!("{e}");
                continue;
            }
        };
        let ended = lease.natives.iter().all(|p| p.terminate(END));
        let Some(session) = lease.session else {
            continue;
        };
        if served.contains(&session) {
            let _ = File::open(&path).and_then(|f| f.set_modified(SystemTime::now()));
        } else if ended && lease.kept.is_none_or(|k| k.process.terminate(END)) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The processes of a state directory that run now, for a health report, and
/// the records that do not say which.
#[must_use]
pub fn alive(dir: &Path) -> Vec<Value> {
    let mut found = Vec::new();
    for path in all(dir) {
        let lease = match Lease::read(&path) {
            Ok(lease) => lease.unwrap_or_default(),
            Err(e) => {
                found.push(json!({ "unknown": e.to_string() }));
                continue;
            }
        };
        let worker = lease.worker.filter(ProcessId::runs).map(|p| p.pid);
        let until = |k: &Kept| {
            let at = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
            let at = at.duration_since(SystemTime::UNIX_EPOCH).ok()?;
            Some(u64::try_from(at.as_millis()).ok()? + k.term_ms)
        };
        let natives = lease.natives.iter().map(|p| (p, "harness", None));
        let kept = lease.kept.iter();
        let kept = kept.map(|k| (&k.process, k.purpose.as_str(), until(k)));
        for (p, purpose, until) in natives.chain(kept).filter(|(p, ..)| p.runs()) {
            found.push(
                json!({ "conversation": lease.conversation, "purpose": purpose,
                "pid": p.pid, "worker": worker, "expires_at": until }),
            );
        }
    }
    found
}
