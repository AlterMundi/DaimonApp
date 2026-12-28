//! One exact process, and its verified end. A number alone names nobody: it
//! is reused, so a process is its number, its start time and the boot it
//! started in. Used to fence a writer of a native session that can no longer
//! be asked to stop.

use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant, SystemTime};

use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use serde::{Deserialize, Serialize};

/// A process, exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessId {
    /// Its number.
    pub pid: u32,
    /// When it started, in clock ticks since the boot.
    pub start: u64,
    /// The boot.
    pub boot: String,
}

fn boot() -> io::Result<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok(id.trim().to_string())
}

/// When this boot began.
pub(crate) fn booted() -> Option<SystemTime> {
    let up = std::fs::read_to_string("/proc/uptime").ok()?;
    let up = up.split_whitespace().next()?.parse().ok()?;
    SystemTime::now().checked_sub(Duration::try_from_secs_f64(up).ok()?)
}

/// A process as the kernel shows it.
#[derive(Clone, Copy)]
struct Stat {
    pid: u32,
    parent: u32,
    start: u64,
    /// One that ended and waits to be reaped does not run.
    runs: bool,
}

/// None only when the kernel says that there is no such process: what could
/// not be read is an error, and nobody's end.
fn stat(pid: u32) -> io::Result<Option<Stat>> {
    let line = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(line) => String::from_utf8_lossy(&line).into_owned(),
        Err(e) => {
            let gone = [Errno::NOENT, Errno::SRCH].map(|e| Some(e.raw_os_error()));
            return if gone.contains(&e.raw_os_error()) {
                Ok(None)
            } else {
                Err(e)
            };
        }
    };
    let parse = || {
        let fields: Vec<&str> = line.rsplit_once(')')?.1.split_whitespace().collect();
        Some(Stat {
            pid,
            parent: fields.get(1)?.parse().ok()?,
            start: fields.get(19)?.parse().ok()?,
            runs: !matches!(*fields.first()?, "Z" | "X"),
        })
    };
    parse()
        .map(Some)
        .ok_or_else(|| io::Error::other("a process that cannot be read"))
}

/// Whether this process has `above` over it, by the parents it has now, which
/// a process that left its tree has not. None of one that ended.
pub fn is_below(pid: u32, above: Option<u32>) -> io::Result<Option<bool>> {
    let Some(mut at) = stat(pid)?.filter(|s| s.runs) else {
        return Ok(None);
    };
    while Some(at.parent) != above {
        match stat(at.parent)? {
            Some(next) => at = next,
            None => return Ok(Some(false)),
        }
    }
    Ok(Some(true))
}

/// Every process there is now, with one file open at a time.
fn all() -> io::Result<Vec<Stat>> {
    let numbers = std::fs::read_dir("/proc")?
        .map(|e| Ok(e?.file_name().to_str().and_then(|n| n.parse().ok())))
        .collect::<io::Result<Vec<Option<u32>>>>()?;
    let there = numbers.into_iter().flatten();
    there.filter_map(|pid| stat(pid).transpose()).collect()
}

impl ProcessId {
    /// This very process.
    pub fn own() -> io::Result<Option<Self>> {
        Self::now(std::process::id())
    }

    /// A child, right where it was started and before anything waits for it:
    /// until then its number cannot be another's. None when it already ended.
    /// There is no way from a number alone to an identity, as whoever has the
    /// number later may be somebody else.
    pub fn of_child(child: &Child) -> io::Result<Option<Self>> {
        Self::now(child.id())
    }

    fn now(pid: u32) -> io::Result<Option<Self>> {
        let boot = boot()?;
        let runs = stat(pid)?.filter(|s| s.runs);
        Ok(runs.map(|s| Self {
            pid,
            start: s.start,
            boot,
        }))
    }

    /// This very process, until it is reaped.
    fn seen(&self) -> io::Result<Option<Stat>> {
        if boot()? != self.boot {
            return Ok(None);
        }
        Ok(stat(self.pid)?.filter(|s| s.start == self.start))
    }

    /// False only when this very process is seen not to run.
    #[must_use]
    pub fn runs(&self) -> bool {
        self.seen().map_or(true, |s| s.is_some_and(|s| s.runs))
    }

    /// The files directly in the directory at `dir` that this very process
    /// has open to write, where the kernel says they are now: it follows a
    /// directory that was moved, and a file that is only linked from here, or
    /// was replaced here, is not one. Empty where that cannot be seen.
    #[must_use]
    pub fn writes_in(&self, dir: &Path) -> Vec<PathBuf> {
        let Ok(dir) = std::fs::canonicalize(dir) else {
            return Vec::new();
        };
        let open = std::fs::read_dir(format!("/proc/{}/fd", self.pid));
        let found = open.into_iter().flatten().flatten().filter_map(|fd| {
            let fd = fd.path();
            // The link's own mode is how the file was opened.
            let writes = std::fs::symlink_metadata(&fd).ok()?.mode() & 0o200 != 0;
            let at = std::fs::read_link(&fd).ok()?;
            if !writes || at.parent() != Some(&dir) {
                return None;
            }
            let (open, there) = (std::fs::metadata(&fd).ok()?, std::fs::metadata(&at).ok()?);
            (open.dev() == there.dev() && open.ino() == there.ino()).then_some(at)
        });
        let found = found.collect();
        // The number is checked once all was read.
        match self.seen() {
            Ok(Some(_)) => found,
            _ => Vec::new(),
        }
    }

    /// Signals this very process, if it still is there: the number is checked
    /// once it is held.
    fn signal(&self, signal: Signal) -> io::Result<()> {
        let pid = i32::try_from(self.pid).ok().and_then(Pid::from_raw);
        let pid = pid.ok_or(ErrorKind::InvalidInput)?;
        let sent = pidfd_open(pid, PidfdFlags::empty()).map(|fd| {
            self.seen()?
                .map_or(Ok(()), |_| Ok(pidfd_send_signal(&fd, signal)?))
        });
        match sent {
            Err(Errno::SRCH) => Ok(()),
            sent => sent?,
        }
    }

    /// What `listed` has below this process, and an error when that is not
    /// all of it. A number proves nothing: each is read again, with the parent
    /// it has now.
    fn below(&self, listed: &[Stat]) -> (Vec<Stat>, io::Result<()>) {
        let mut whole = Ok(());
        let mut tree: Vec<Stat> = match self.seen() {
            Ok(own) => own.into_iter().collect(),
            Err(e) => return (Vec::new(), Err(e)),
        };
        let mut next = 0;
        while let Some(parent) = tree.get(next).copied() {
            next += 1;
            let child = |s: &Stat| {
                let Some(now) = stat(s.pid)?.filter(|now| now.start == s.start) else {
                    return Ok(None);
                };
                let still = stat(parent.pid)?.is_some_and(|p| p.start == parent.start);
                if still && now.parent == parent.pid {
                    Ok(Some(now))
                } else {
                    Err(io::Error::other("a process that changed its parent"))
                }
            };
            for s in listed.iter().filter(|s| s.parent == parent.pid) {
                match child(s) {
                    Ok(now) => tree.extend(now),
                    Err(e) => whole = Err(e),
                }
            }
        }
        (tree.split_off(tree.len().min(1)), whole)
    }

    /// Every process below this one, each with the number of its parent. An
    /// error where that may not be all.
    pub fn children_below(&self) -> io::Result<Vec<(Self, u32)>> {
        let (tree, whole) = self.below(&all()?);
        whole?;
        let runs = tree.iter().filter(|s| s.runs);
        Ok(runs.map(|s| (self.other(s), s.parent)).collect())
    }

    fn other(&self, s: &Stat) -> Self {
        Self {
            pid: s.pid,
            start: s.start,
            boot: self.boot.clone(),
        }
    }

    /// Kills this very process alone, if it still is there.
    pub fn kill(&self) -> io::Result<()> {
        self.signal(Signal::KILL)
    }

    /// Kills, in one pass, everything below this process, and returns the
    /// numbers of what was there, also of what ended and waits to be reaped.
    /// An error says that there may be more.
    pub fn kill_below(&self) -> io::Result<Vec<u32>> {
        self.kill_listed(&all()?)
    }

    fn kill_listed(&self, listed: &[Stat]) -> io::Result<Vec<u32>> {
        let (below, mut whole) = self.below(listed);
        for s in &below {
            whole = whole.and(self.other(s).signal(Signal::KILL));
        }
        whole.map(|()| below.iter().map(|s| s.pid).collect())
    }

    /// Ends this process and everything below it: true only once all of it is
    /// seen to have ended. Whatever could not be seen or signalled, or the
    /// time, makes it false, and it can be asked again, by anyone: a process
    /// is killed only when all below it is known and has ended, so until then
    /// this one is there to find the rest by. All are stopped first, so none
    /// starts another meanwhile. One that had already left the tree (its
    /// parent ended before) is not found.
    #[must_use]
    pub fn terminate(&self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        let mut stopped = Vec::new();
        loop {
            match self.pass(&mut stopped) {
                Ok(Pass::Ended) => return true,
                Ok(Pass::Found) => {}
                _ if Instant::now() >= deadline => return false,
                _ => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    }

    fn pass(&self, stopped: &mut Vec<(u32, u64)>) -> io::Result<Pass> {
        if self.seen()?.is_none_or(|s| !s.runs) {
            return Ok(Pass::Ended);
        }
        self.signal(Signal::STOP)?;
        let (mut below, whole) = self.below(&all()?);
        below.retain(|s| s.runs);
        let known = stopped.len();
        for s in &below {
            if !stopped.contains(&(s.pid, s.start)) {
                self.other(s).signal(Signal::STOP)?;
                stopped.push((s.pid, s.start));
            }
        }
        whole?;
        if stopped.len() > known {
            return Ok(Pass::Found);
        }
        let last = |pid| below.iter().all(|s| s.parent != pid);
        for s in below.iter().filter(|s| last(s.pid)) {
            self.other(s).signal(Signal::KILL)?;
        }
        if below.is_empty() {
            self.signal(Signal::KILL)?;
        }
        Ok(Pass::Killed)
    }
}

/// What one pass of [`ProcessId::terminate`] did.
enum Pass {
    /// It stopped some that were not known: there may be more.
    Found,
    /// All were known and stopped: the last of each branch are killed.
    Killed,
    /// The process ended, after all below it.
    Ended,
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn sleeper() -> Child {
        let child = Command::new("sleep").arg("60").spawn();
        child.unwrap_or_else(|e| panic!("{e}"))
    }

    fn there<T>(seen: io::Result<Option<T>>) -> T {
        seen.ok().flatten().unwrap_or_else(|| panic!("not there"))
    }

    /// What was started is known by its start: once it was reaped, whoever has
    /// its number next is not it, and nothing reaches them.
    #[test]
    fn a_child_known_when_it_started_is_never_who_has_its_number_later() {
        let (mut first, mut next) = (sleeper(), sleeper());
        let mut known = there(ProcessId::of_child(&first));
        assert!(first.kill().is_ok() && first.wait().is_ok());
        assert!(!known.runs());
        // The number is given again, to a process that started another time.
        known.pid = next.id();
        known.start -= 1;
        assert!(!known.runs() && known.kill().is_ok());
        assert!(known.terminate(Duration::from_millis(50)));
        assert!(next.try_wait().is_ok_and(|s| s.is_none()));
        assert!(next.kill().is_ok() && next.wait().is_ok());
    }

    /// #1700: a number in the list may be another process by the time it is
    /// signalled.
    #[test]
    fn a_number_that_is_no_longer_the_listed_descendant_is_left_alone() {
        let (mut root, mut other, mut own) = (sleeper(), sleeper(), sleeper());
        let listed = |child: &Child| there(stat(child.id()));
        let id = |child: &Child| there(ProcessId::of_child(child));
        // Not below `root`, though the list says so.
        let parent = root.id();
        let moved = Stat {
            parent,
            ..listed(&other)
        };
        assert!(id(&root).kill_listed(&[moved]).is_err());
        // Below this process, but started at another time than listed.
        let mut reused = listed(&other);
        reused.start -= 1;
        let me = there(ProcessId::own());
        let killed = me.kill_listed(&[reused, listed(&own)]);
        assert!(killed.is_ok_and(|k| k == [own.id()]));
        assert!(own.wait().is_ok_and(|s| !s.success()));
        assert!(id(&root).runs() && id(&other).runs());
        for child in [&mut root, &mut other] {
            assert!(child.kill().is_ok() && child.wait().is_ok());
        }
    }
}
