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
//!
//! A record proves whose its processes are only in the state directory it was
//! written in, at the path it had then ([`Place`], #1893): in a copy, or once
//! the directory was moved, it names the processes of somebody else, or none
//! that can be told. Those are never signalled; the health shows them.

use std::fs::{File, Metadata};
use std::io::{Error, ErrorKind};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ids::{ConversationId, SessionId};
use crate::process::{self, ProcessId};

/// Why the health shows a process nobody here ends.
const UNPROVEN: &str = "not proven to be of this state directory: not ended";
const END: Duration = Duration::from_secs(2);

/// One state directory where it is: a copy is another directory, and a moved
/// one has another path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Place {
    /// The directory at `dir` now.
    ///
    /// # Errors
    /// It cannot be read.
    pub fn of(dir: &Path) -> std::io::Result<Self> {
        let path = std::fs::canonicalize(dir)?;
        let at = std::fs::metadata(&path)?;
        Ok(Self {
            path,
            device: at.dev(),
            inode: at.ino(),
        })
    }
}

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
    /// The state directory it was written in; none by an earlier release.
    pub place: Option<Place>,
    /// Processes an earlier record of this session named, not proven to be of
    /// this state directory: only shown.
    #[serde(default)]
    pub unproven: Vec<ProcessId>,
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

    /// Whether this was written in the state directory at `dir`, there.
    #[must_use]
    pub fn is_of(&self, dir: &Path) -> bool {
        self.place.is_some() && Place::of(dir).ok() == self.place
    }

    /// Whether its worker, by its own open files, is one that uses this very
    /// lock file (not the one it was copied from).
    #[must_use]
    pub fn worker_has(&self, lock: &Metadata) -> bool {
        self.worker.as_ref().is_some_and(|w| w.has_open(lock))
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
/// anything where that cannot be read, or where the record is not of this
/// directory or its worker still runs.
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
            Ok(Some(lease)) if !settled(&lease, dir) => {}
            Ok(_) => {
                let _ = std::fs::remove_file(&path);
            }
            Err(e) => eprintln!("{e}"),
        }
    }
}

/// Whether nothing a record names runs any more, once what is proven to be of
/// `dir` was ended.
fn settled(lease: &Lease, dir: &Path) -> bool {
    if lease.is_of(dir) && !lease.worker.as_ref().is_some_and(ProcessId::runs) {
        lease.natives.iter().all(|p| p.terminate(END))
            && !lease.unproven.iter().any(ProcessId::runs)
    } else {
        !lease
            .natives
            .iter()
            .chain(&lease.unproven)
            .any(ProcessId::runs)
    }
}

/// The processes of a state directory that run now, for a health report, and
/// the records that do not say which. One that is not proven to be of this
/// directory says so (`left`): nobody here ends it.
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
        let lock = std::fs::metadata(path.with_extension("lock"));
        let ours = lease.is_of(dir) || lock.is_ok_and(|lock| lease.worker_has(&lock));
        let worker = lease.worker.filter(ProcessId::runs).map(|p| p.pid);
        for p in lease.natives.iter().filter(|p| p.runs()) {
            let mut process =
                json!({ "conversation": lease.conversation, "pid": p.pid, "worker": worker });
            if !ours {
                process["left"] = json!(UNPROVEN);
            }
            found.push(process);
        }
        for p in lease.unproven.iter().filter(|p| p.runs()) {
            found.push(
                json!({ "conversation": lease.conversation, "pid": p.pid, "worker": null, "left": UNPROVEN }),
            );
        }
    }
    found
}
