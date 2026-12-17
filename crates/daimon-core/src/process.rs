//! One exact process, and its verified end. A number alone names nobody: it
//! is reused, so a process is its number, its start time and the boot it
//! started in. Used to fence a writer of a native session that can no longer
//! be asked to stop.

use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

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

fn boot() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(id.trim().to_string())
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

fn stat(pid: u32) -> Option<Stat> {
    let line = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = line.rsplit_once(')')?.1.split_whitespace().collect();
    Some(Stat {
        pid,
        parent: fields.get(1)?.parse().ok()?,
        start: fields.get(19)?.parse().ok()?,
        runs: !matches!(*fields.first()?, "Z" | "X"),
    })
}

/// Every process there is now.
fn all() -> Vec<Stat> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| stat(e.file_name().to_str()?.parse().ok()?))
        .collect()
}

impl ProcessId {
    /// The process with this number now.
    #[must_use]
    pub fn of(pid: u32) -> Option<Self> {
        Some(Self {
            pid,
            start: stat(pid).filter(|s| s.runs)?.start,
            boot: boot()?,
        })
    }

    /// True while this very process runs.
    #[must_use]
    pub fn runs(&self) -> bool {
        stat(self.pid).is_some_and(|s| s.runs && s.start == self.start)
            && boot().as_ref() == Some(&self.boot)
    }

    /// True while its number is its own: until it is reaped.
    fn there(&self) -> bool {
        stat(self.pid).is_some_and(|s| s.start == self.start)
    }

    /// A handle to this very process: the number is checked once it is held.
    fn hold(&self) -> Option<OwnedFd> {
        let pid = Pid::from_raw(i32::try_from(self.pid).ok()?)?;
        let fd = pidfd_open(pid, PidfdFlags::empty()).ok()?;
        self.runs().then_some(fd)
    }

    /// Those of `listed` that are children of these and not among them. A
    /// number proves nothing: each is held, and only then are its start and
    /// its parent read again.
    fn children(of: &[(Self, OwnedFd)], listed: &[Stat]) -> Vec<(Self, OwnedFd)> {
        let Some(boot) = boot() else {
            return Vec::new();
        };
        let child_of = |s: &Stat| of.iter().find(|(p, _)| p.pid == s.parent);
        listed
            .iter()
            .filter(|s| child_of(s).is_some() && of.iter().all(|(p, _)| p.pid != s.pid))
            .filter_map(|s| {
                let pid = Pid::from_raw(i32::try_from(s.pid).ok()?)?;
                let fd = pidfd_open(pid, PidfdFlags::empty()).ok()?;
                let now = stat(s.pid).filter(|now| now.start == s.start)?;
                child_of(&now).filter(|(parent, _)| parent.there())?;
                let child = Self {
                    pid: s.pid,
                    start: s.start,
                    boot: boot.clone(),
                };
                Some((child, fd))
            })
            .collect()
    }

    /// Kills, in one pass, everything below this process, and returns the
    /// numbers of what was there, also of what ended and waits to be reaped.
    #[must_use]
    pub fn kill_below(&self) -> Vec<u32> {
        self.kill_listed(&all())
    }

    fn kill_listed(&self, listed: &[Stat]) -> Vec<u32> {
        let mut tree: Vec<_> = self
            .hold()
            .map(|fd| (self.clone(), fd))
            .into_iter()
            .collect();
        loop {
            let found = Self::children(&tree, listed);
            if found.is_empty() {
                break;
            }
            tree.extend(found);
        }
        let below = tree.get(1..).unwrap_or_default();
        for (_, fd) in below {
            let _ = pidfd_send_signal(fd, Signal::KILL);
        }
        below.iter().map(|(p, _)| p.pid).collect()
    }

    /// Kills this process and everything below it, and waits until none of
    /// them runs: true only then. Each is stopped before its children are
    /// listed, so none starts another or leaves the tree meanwhile. One that
    /// had already left it (its parent ended before) is not found.
    #[must_use]
    pub fn terminate(&self, within: Duration) -> bool {
        self.end(within).is_empty()
    }

    /// The same: those that still run.
    #[must_use]
    pub fn end(&self, within: Duration) -> Vec<Self> {
        let deadline = Instant::now() + within;
        let mut tree: Vec<(Self, OwnedFd)> = Vec::new();
        let mut found: Vec<_> = self
            .hold()
            .map(|fd| (self.clone(), fd))
            .into_iter()
            .collect();
        while !found.is_empty() {
            for (_, fd) in &found {
                let _ = pidfd_send_signal(fd, Signal::STOP);
            }
            tree.extend(found);
            found = Self::children(&tree, &all());
            if Instant::now() > deadline {
                break;
            }
        }
        tree.extend(found);
        for (_, fd) in &tree {
            let _ = pidfd_send_signal(fd, Signal::KILL);
        }
        let mut left: Vec<Self> = tree.into_iter().map(|(p, _)| p).collect();
        if left.is_empty() {
            left.push(self.clone());
        }
        loop {
            left.retain(Self::runs);
            if left.is_empty() || Instant::now() > deadline {
                return left;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command};

    use super::*;

    fn sleeper() -> Child {
        let child = Command::new("sleep").arg("60").spawn();
        child.unwrap_or_else(|e| panic!("{e}"))
    }

    /// #1700: a number in the list may be another process by the time it is
    /// signalled.
    #[test]
    fn a_number_that_is_no_longer_the_listed_descendant_is_left_alone() {
        let (mut root, mut other, mut own) = (sleeper(), sleeper(), sleeper());
        let listed = |child: &Child| stat(child.id()).unwrap_or_else(|| panic!("not there"));
        let id = |pid| ProcessId::of(pid).unwrap_or_else(|| panic!("not there"));
        // Not below `root`, though the list says so.
        let parent = root.id();
        let moved = Stat {
            parent,
            ..listed(&other)
        };
        assert!(id(root.id()).kill_listed(&[moved]).is_empty());
        // Below this process, but started at another time than listed.
        let mut reused = listed(&other);
        reused.start -= 1;
        let me = id(std::process::id());
        assert_eq!(me.kill_listed(&[reused, listed(&own)]), [own.id()]);
        assert!(own.wait().is_ok_and(|s| !s.success()));
        assert!(id(root.id()).runs() && id(other.id()).runs());
        for child in [&mut root, &mut other] {
            assert!(child.kill().is_ok() && child.wait().is_ok());
        }
    }
}
