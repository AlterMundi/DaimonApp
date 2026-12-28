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
//! One rule for what a record names (#1893). Proven to be of this state
//! directory ([`Lease::proves`]): it is ended. Not proven, and it runs: it is
//! not signalled, the session does not open beside it, and the health shows
//! it. Gone: the session opens. A copy of a state directory, or one that was
//! moved, has records that name the processes of somebody else. What is not
//! proven ends by itself, or on an explicit request ([`left`]).
//!
//! A worker is stopped, with all below it, before it is killed. Whoever ends
//! one writes first, in the state directory, that this exact process is being
//! ended ([`end`]). If they go away before it ended, the next worker of its
//! session reads that and finishes the end ([`finish`]).

use std::fs::File;
use std::io::{Error, ErrorKind, Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ids::{ConversationId, SessionId};
use crate::process::{self, ProcessId};

/// Why the health shows a process nobody here ends.
const UNPROVEN: &str =
    "not proven to be of this state directory: not ended, and its session does not open beside it";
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

    /// Whether a process this names is proven to be of the state directory at
    /// `dir`: the record was written there. One of an earlier release does not
    /// say where; the process does, while it writes a file of that directory
    /// (its harness log, or the lock). Nothing it has open makes up for a
    /// record that names another directory.
    #[must_use]
    pub fn proves(&self, dir: &Path, process: &ProcessId) -> bool {
        match &self.place {
            Some(place) => Place::of(dir).is_ok_and(|at| at == *place),
            None => !process.writes_in(dir).is_empty(),
        }
    }

    /// Whether its worker is proven to be of `dir` and has this lock file of
    /// it open.
    #[must_use]
    pub fn holds(&self, dir: &Path, lock: &Path) -> bool {
        self.worker.as_ref().is_some_and(|w| {
            let has = |at: &PathBuf| at.file_name() == lock.file_name();
            self.proves(dir, w) && w.writes_in(dir).iter().any(has)
        })
    }

    /// What it names that runs, worker first; never this very process.
    pub fn running(&self) -> impl Iterator<Item = &ProcessId> {
        let named = self.worker.iter().chain(&self.natives);
        named.filter(|p| p.pid != std::process::id() && p.runs())
    }

    /// Ends the harness processes proven to be of `dir`, once the worker is
    /// gone, and returns what runs after that: while there is any, it may
    /// write the session. Its lock is held by the caller. The worker itself,
    /// which lets the lock go before it is gone, is waited for, unless its end
    /// was begun ([`end`]): that is finished first.
    pub fn settle(&self, dir: &Path) -> Vec<&ProcessId> {
        if let Some(worker) = &self.worker
            && self.proves(dir, worker)
            && being_ended(dir, worker)
        {
            finished(dir, worker, END);
        }
        let mut runs: Vec<&ProcessId> = self.running().collect();
        if runs.first().copied() != self.worker.as_ref() {
            runs.retain(|p| !(self.proves(dir, p) && p.terminate(END)));
        }
        runs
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

/// Connects to a socket of this host within that time. Where nobody takes
/// connections and the queue is full, connecting waits, and a timeout set on the
/// connected stream comes too late.
///
/// # Errors
/// Nobody listens there, or the time is over (`WouldBlock`).
pub fn connect(socket: &Path, within: Duration) -> std::io::Result<UnixStream> {
    use rustix::net::{self, AddressFamily, SocketFlags, SocketType, sockopt};
    let of = net::SocketAddrUnix::new(socket)?;
    let (unix, stream) = (AddressFamily::UNIX, SocketType::STREAM);
    let fd = net::socket_with(unix, stream, SocketFlags::CLOEXEC, None)?;
    sockopt::set_socket_timeout(&fd, sockopt::Timeout::Send, Some(within))?;
    net::connect(&fd, &of)?;
    Ok(fd.into())
}

/// A question to the worker that said it is asked at that socket, connected,
/// written and answered within `wait` in all, or not at all. One that is
/// stopped is not asked: it does not answer.
#[must_use]
pub fn ask(worker: &ProcessId, socket: &Path, request: &Value, wait: Duration) -> Option<Value> {
    if !worker.goes_on() {
        return None;
    }
    let started = Instant::now();
    let left = || (wait.checked_sub(started.elapsed())).filter(|left| !left.is_zero());
    let mut stream = connect(socket, left()?).ok()?;
    stream.set_write_timeout(left()).ok()?;
    stream.write_all(format!("{request}\n").as_bytes()).ok()?;
    let (mut said, mut part) = (Vec::new(), [0; 4096]);
    while said.last() != Some(&b'\n') {
        stream.set_read_timeout(Some(left()?)).ok()?;
        let read = stream.read(&mut part).ok().filter(|read| *read > 0)?;
        said.extend_from_slice(part.get(..read)?);
    }
    serde_json::from_slice(&said).ok()
}

/// What a worker's answer says of an answer that it could not write: that it
/// has one; or that it has none, only if it runs no turn either, as that may
/// come to it. None where it does not say.
#[must_use]
pub fn unwritten_now(said: &Value) -> Option<bool> {
    let has = said["unsaved"].as_bool()?;
    (has || said["rests"] == true).then_some(has)
}

/// What is known of an answer that a process could not write, for whoever tells
/// it or decides on it: what it says now; else that it was known `before`, by
/// the file beside its record ([`unwritten`]) or by what the core keeps of it
/// (`Conversation::unwritten`). Only its own answer takes that back: silence is
/// not known, never no.
#[must_use]
pub fn known_unwritten(now: Option<bool>, before: bool) -> Option<bool> {
    now.or(before.then_some(true))
}

/// [`unwritten_now`] of the worker that has that session in `dir`, asked for it.
#[must_use]
pub fn says_unwritten(dir: &Path, session: &str, p: &ProcessId, wait: Duration) -> Option<bool> {
    let lease = all(dir).find_map(|path| {
        let lease = of_session(&path, session)?;
        let has = lease.worker.as_ref() == Some(p);
        (has && lease.holds(dir, &path.with_extension("lock"))).then_some(lease)
    })?;
    let request = json!({ "kind": "writer", "stop": false });
    unwritten_now(&ask(p, &lease.socket, &request, wait)?)
}

const ENDING: &str = "ending-";
const UNWRITTEN: &str = "unwritten-";

/// Where it is said that this exact process is being ended. The name says all
/// of it, so there is no half-written one, and none for whoever has the number
/// next. It need not reach the disk: a boot ends the process too.
fn ending(dir: &Path, p: &ProcessId) -> PathBuf {
    named(dir, ENDING, p)
}

fn named(dir: &Path, what: &str, p: &ProcessId) -> PathBuf {
    dir.join(format!("{what}{}-{}-{}", p.pid, p.start, p.boot))
}

/// Whether this very process said that it has an answer it could not write, and
/// not since that it has none. No is not known, not that nothing would be lost.
#[must_use]
pub fn unwritten(dir: &Path, p: &ProcessId) -> bool {
    says(&named(dir, UNWRITTEN, p))
}

/// Keeps what that process said of it ([`unwritten`]) for whoever comes when it
/// answers no more.
pub fn say_unwritten(dir: &Path, p: &ProcessId, has: bool) {
    let file = named(dir, UNWRITTEN, p);
    if !has {
        unsaid(&file);
    } else if !says(&file)
        && let Err(e) = File::options().write(true).create_new(true).open(&file)
    {
        eprintln!("{}: {e}", file.display());
    }
}

/// Only an empty file of its own says so: anything else that has the name was
/// not made here, and is neither followed, emptied nor removed. Another
/// directory may have the same file, as a copy made of links does.
fn says(file: &Path) -> bool {
    std::fs::symlink_metadata(file).is_ok_and(|m| m.is_file() && m.len() == 0)
}

fn unsaid(file: &Path) {
    if says(file) {
        let _ = std::fs::remove_file(file);
    }
}

/// Ends a worker with all below it ([`ProcessId::terminate`]), and says so in
/// its state directory before it touches it, until the end was seen. One not
/// seen to end stays stopped and does nothing more; it is never let go on.
#[must_use]
pub fn end(dir: Option<&Path>, worker: &ProcessId, within: Duration) -> bool {
    let said = dir.map(|dir| ending(dir, worker));
    if let Some(said) = said.as_ref().filter(|_| worker.runs())
        && let Err(e) = File::options().write(true).create_new(true).open(said)
        // Without the directory it holds no session there.
        && e.kind() != ErrorKind::NotFound
        && !says(said)
    {
        // A full disk does not keep a person's Stop from ending it.
        eprintln!("{}: {e}; process {} is ended", said.display(), worker.pid);
    }
    let ended = worker.terminate(within);
    if let Some(said) = said.filter(|_| ended) {
        unsaid(&said);
    }
    ended
}

/// The ends begun in `dir`: where each is said, and of whom.
fn ends(dir: &Path) -> Vec<(PathBuf, ProcessId)> {
    all_named(dir, ENDING)
}

fn all_named(dir: &Path, what: &str) -> Vec<(PathBuf, ProcessId)> {
    let of = |file: PathBuf| {
        let name = file.file_name()?.to_str()?.strip_prefix(what)?;
        let mut parts = name.splitn(3, '-');
        let p = ProcessId {
            pid: parts.next()?.parse().ok()?,
            start: parts.next()?.parse().ok()?,
            boot: parts.next()?.to_owned(),
        };
        (named(dir, what, &p) == file && says(&file)).then_some((file, p))
    };
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    files.filter_map(|f| of(f.path())).collect()
}

/// Whether somebody began to end this very process ([`end`]).
#[must_use]
pub fn being_ended(dir: &Path, worker: &ProcessId) -> bool {
    says(&ending(dir, worker))
}

/// Finishes the ends begun in `dir` of whoever has this very lock file of it
/// open: the one that holds it, also before it says so in the record, or one
/// that waits for it. That each is to end was decided, so which of the two it
/// is does not matter. One that let the lock go is found by the record
/// ([`Lease::settle`]).
pub fn finish(dir: &Path, lock: &Path, within: Duration) {
    let has = |p: &ProcessId| {
        let mut open = p.writes_in(dir).into_iter();
        open.any(|at| at.file_name() == lock.file_name())
    };
    for (_, p) in ends(dir) {
        if p.runs() && has(&p) {
            finished(dir, &p, within);
        }
    }
}

fn finished(dir: &Path, p: &ProcessId, within: Duration) {
    if p.pid != std::process::id() && !end(Some(dir), p, within) {
        eprintln!("process {} does not end", p.pid);
    }
}

/// Forgets what was said of processes that do not run: the ends that nobody was
/// there to see, and what they had not written.
fn forget_ended(dir: &Path) {
    let all = [ENDING, UNWRITTEN].map(|what| all_named(dir, what));
    for (file, p) in all.into_iter().flatten() {
        if !p.runs() {
            unsaid(&file);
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

/// Ends what the workers of a state directory left. A session whose lock is
/// held is not touched, nor a process that is not the one written down, nor
/// anything where that cannot be read or is not proven ([`Lease::proves`]).
pub fn reap(dir: &Path) {
    forget_ended(dir);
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
            Ok(Some(lease)) if !lease.settle(dir).is_empty() => {}
            Ok(_) => {
                let _ = std::fs::remove_file(&path);
            }
            Err(e) => eprintln!("{e}"),
        }
    }
}

/// The one process with this number and start that a record in `dir` names for
/// that session, for an explicit request to end it (`daimon-entry
/// end-leftover`): what nothing proves to be of `dir`, or the worker itself,
/// with the lock or without it. None when no record names it, or it does not
/// run.
///
/// # Errors
/// It is of the worker that has the session, whose end ends it too.
pub fn left(dir: &Path, session: &str, pid: u32, start: u64) -> Result<Option<ProcessId>, String> {
    for path in all(dir) {
        let Some(lease) = of_session(&path, session) else {
            continue;
        };
        let Some(process) = lease.running().find(|p| p.pid == pid && p.start == start) else {
            continue;
        };
        if let Some(worker) = &lease.worker
            && worker != process
            && lease.holds(dir, &path.with_extension("lock"))
        {
            return Err(format!(
                "process {pid} is of the worker that has this session now: stop its turn, or name the worker, process {} (start {})",
                worker.pid, worker.start
            ));
        }
        return Ok(Some(process.clone()));
    }
    Ok(None)
}

/// The worker that has that session in `dir` now.
#[must_use]
pub fn holder(dir: &Path, session: &str) -> Option<ProcessId> {
    all(dir).find_map(|path| {
        let lease = of_session(&path, session)?;
        let holds = lease.holds(dir, &path.with_extension("lock"));
        lease.worker.filter(|w| holds && w.runs())
    })
}

fn of_session(path: &Path, session: &str) -> Option<Lease> {
    let lease = Lease::read(path).ok().flatten()?;
    let of = lease.session.as_ref().is_some_and(|s| s.0 == session);
    of.then_some(lease)
}

/// The processes of a state directory that run now, for a health report, and
/// the records that do not say which. One that is not proven to be of this
/// directory says so (`left`): nobody here ends it unasked.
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
        let is_worker = |p: &ProcessId| Some(p) == lease.worker.as_ref();
        let worker = lease.running().find(|p| is_worker(p)).map(|p| p.pid);
        for p in lease.running() {
            let proven = lease.proves(dir, p);
            if is_worker(p) && proven {
                continue;
            }
            let mut process = json!({ "conversation": lease.conversation, "session": lease.session,
                "pid": p.pid, "start": p.start, "worker": worker });
            if !proven {
                process["left"] = json!(UNPROVEN);
            }
            found.push(process);
        }
    }
    found
}
