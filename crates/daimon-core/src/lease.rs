//! Who owns the processes of a native session that can outlive the worker that
//! started them (#1635). The worker holds the session's lock
//! (`adapter-NAME.lock`) and writes beside it, in `adapter-NAME.owner`, which
//! processes these are, before it gives them any work. While the lock is held
//! they are the worker's. Once nobody holds it, the next worker of the session
//! ends them, or the entry does ([`reap`]), whoever comes first.
//!
//! Whoever ends or replaces what a record names holds the lock and has read
//! the record. One that is there and cannot be read ([`Lease::read`]) names
//! somebody unknown: the session is not taken over and nothing is ended.

use std::fs::File;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ids::{ConversationId, SessionId};
use crate::process::{self, ProcessId};

const END: Duration = Duration::from_secs(2);

/// What the holder of a session's lock says of itself.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Lease {
    /// The worker.
    pub worker: Option<ProcessId>,
    /// Where it can be asked.
    pub socket: PathBuf,
    /// The harness processes it started.
    pub natives: Vec<ProcessId>,
    /// The session and the conversation it serves.
    pub session: Option<SessionId>,
    /// The conversation.
    pub conversation: Option<ConversationId>,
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

fn all(dir: &Path) -> impl Iterator<Item = PathBuf> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<PathBuf> = files.map(|e| e.path()).collect();
    files.retain(|p| p.extension().is_some_and(|e| e == "owner"));
    files.sort();
    files.into_iter()
}

/// Ends what the workers of a state directory left. A session whose lock is
/// held is not touched, nor a process that is not the one written down, nor
/// anything where that cannot be read.
pub fn reap(dir: &Path) {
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
        match Lease::read(&path) {
            Ok(Some(lease)) if !lease.natives.iter().all(|p| p.terminate(END)) => {}
            Ok(_) => {
                let _ = std::fs::remove_file(&path);
            }
            Err(e) => eprintln!("{e}"),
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
        for p in lease.natives.iter().filter(|p| p.runs()) {
            found.push(
                json!({ "conversation": lease.conversation, "pid": p.pid, "worker": worker }),
            );
        }
    }
    found
}
