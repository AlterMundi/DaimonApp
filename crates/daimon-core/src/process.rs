//! One exact process, and its verified end. A number alone names nobody: it
//! is reused, so a process is its number, its start time and the boot it
//! started in. Used to fence a writer of a native session that can no longer
//! be asked to stop.

use std::os::fd::OwnedFd;
use std::time::{Duration, Instant, SystemTime};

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

/// When this boot began.
pub(crate) fn booted() -> Option<SystemTime> {
    let up = std::fs::read_to_string("/proc/uptime").ok()?;
    let up = up.split_whitespace().next()?.parse().ok()?;
    SystemTime::now().checked_sub(Duration::try_from_secs_f64(up).ok()?)
}

/// Parent and start time of a running process; one that ended and waits to
/// be reaped is not running.
fn stat(pid: u32) -> Option<(u32, u64)> {
    let line = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = line.rsplit_once(')')?.1.split_whitespace().collect();
    if matches!(*fields.first()?, "Z" | "X") {
        return None;
    }
    Some((fields.get(1)?.parse().ok()?, fields.get(19)?.parse().ok()?))
}

impl ProcessId {
    /// The process with this number now.
    #[must_use]
    pub fn of(pid: u32) -> Option<Self> {
        Some(Self {
            pid,
            start: stat(pid)?.1,
            boot: boot()?,
        })
    }

    /// True while this very process runs.
    #[must_use]
    pub fn runs(&self) -> bool {
        stat(self.pid).is_some_and(|(_, start)| start == self.start)
            && boot().as_ref() == Some(&self.boot)
    }

    /// A handle to this very process: the number is checked once it is held.
    fn hold(&self) -> Option<OwnedFd> {
        let pid = Pid::from_raw(i32::try_from(self.pid).ok()?)?;
        let fd = pidfd_open(pid, PidfdFlags::empty()).ok()?;
        self.runs().then_some(fd)
    }

    /// The running processes whose parent is one of these, but this one.
    fn children(of: &[(Self, OwnedFd)]) -> Vec<Self> {
        let Some(boot) = boot() else {
            return Vec::new();
        };
        std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .filter_map(|pid| stat(pid).map(|(parent, start)| (pid, parent, start)))
            .filter(|(pid, parent, _)| {
                of.iter().any(|(p, _)| p.pid == *parent)
                    && of.iter().all(|(p, _)| p.pid != *pid)
                    && *pid != std::process::id()
            })
            .map(|(pid, _, start)| Self {
                pid,
                start,
                boot: boot.clone(),
            })
            .collect()
    }

    /// Kills this process and everything below it (but the caller, where it is
    /// one of those), and waits until none of them runs: true only then. Each is stopped before its children are
    /// listed, so none starts another or leaves the tree meanwhile. One that
    /// had already left it (its parent ended before) is not found.
    #[must_use]
    pub fn terminate(&self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        let mut tree: Vec<(Self, OwnedFd)> = Vec::new();
        let mut found = vec![self.clone()];
        while !found.is_empty() {
            for p in found {
                if let Some(fd) = p.hold() {
                    let _ = pidfd_send_signal(&fd, Signal::STOP);
                    tree.push((p, fd));
                }
            }
            found = Self::children(&tree);
            if Instant::now() > deadline {
                break;
            }
        }
        for (_, fd) in &tree {
            let _ = pidfd_send_signal(fd, Signal::KILL);
        }
        while self.runs() || tree.iter().any(|(p, _)| p.runs()) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
}
