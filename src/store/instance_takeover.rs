//! Safe, fast takeover of the journal from a departed Gateway instance.
//!
//! The heartbeat lease (120 s by default) used to be the only ownership proof
//! a holder left, so a Gateway restarted right after SIGKILL waited out that
//! lease ("database already owned"). Each instance now also records its
//! process identity: boot, PID namespace, PID and the kernel's start time for
//! that PID. On the same boot and PID namespace, a holder whose process no
//! longer exists, is a zombie, or whose PID now names another process cannot
//! write again, so the successor takes the lease at once. Every other case (a
//! live holder, another boot or namespace, a predecessor binary that left no
//! identity) keeps the lease rule.
//!
//! The same identity bounds the departed instance's pipe workers. Each worker
//! process group is registered beside the journal while it runs, and the next
//! owner stops a registered group that still exists before it recovers any
//! turn, so a recovery continuation never meets a second writer on the same
//! native session. Under systemd the control group already does this; the
//! registry keeps the guarantee for any other supervisor.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcessIdentity {
    pub pid: i64,
    pub start: u64,
    pub boot: String,
    pub pid_ns: String,
}

/// The state and kernel start time of one PID. `Ok(None)`: no such process.
#[cfg(target_os = "linux")]
fn stat(pid: i64) -> std::io::Result<Option<(char, u64)>> {
    let raw = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    // The command name may hold spaces or parentheses; fields follow the last ')'.
    let invalid =
        || std::io::Error::new(std::io::ErrorKind::InvalidData, "unreadable process stat");
    let rest = raw.rsplit_once(')').ok_or_else(invalid)?.1;
    let mut fields = rest.split_whitespace();
    let state = fields
        .next()
        .and_then(|s| s.chars().next())
        .ok_or_else(invalid)?;
    // Field 3 is the state; field 22 is the start time.
    let start = fields
        .nth(18)
        .and_then(|s| s.parse().ok())
        .ok_or_else(invalid)?;
    Ok(Some((state, start)))
}

#[cfg(target_os = "linux")]
fn boot_and_namespace() -> Option<(String, String)> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let namespace = std::fs::read_link("/proc/self/ns/pid").ok()?;
    Some((boot.trim().to_owned(), namespace.to_str()?.to_owned()))
}

/// This process, or `None` where the kernel cannot prove process identity.
pub(crate) fn current() -> Option<ProcessIdentity> {
    #[cfg(target_os = "linux")]
    {
        let pid = i64::from(std::process::id());
        let (_, start) = stat(pid).ok()??;
        let (boot, pid_ns) = boot_and_namespace()?;
        Some(ProcessIdentity {
            pid,
            start,
            boot,
            pid_ns,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// True only when the recorded process provably cannot run again: same boot
/// and PID namespace as this process, and its PID is gone, a zombie, or now
/// names a process that started at another time. Anything unreadable is live.
pub(crate) fn departed(record: &ProcessIdentity) -> bool {
    #[cfg(target_os = "linux")]
    {
        let Some(me) = current() else {
            return false;
        };
        if record.boot != me.boot || record.pid_ns != me.pid_ns {
            return false;
        }
        if record.pid == me.pid {
            // Another Store in this very process holds the journal.
            return record.start != me.start;
        }
        match stat(record.pid) {
            Ok(None) => true,
            Ok(Some((state, start))) => matches!(state, 'Z' | 'X') || start != record.start,
            Err(_) => false,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = record;
        false
    }
}

static WORKER_REGISTRY: OnceLock<(PathBuf, String)> = OnceLock::new();

#[cfg_attr(test, allow(dead_code))]
pub(crate) fn worker_registry_dir(journal: &Path) -> PathBuf {
    let mut path = journal.as_os_str().to_owned();
    path.push(".worker-groups");
    PathBuf::from(path)
}

/// Register this process's pipe workers beside its journal. The first owner
/// of the process wins; a test that opens many stores registers nothing.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn set_worker_registry(journal: &Path, instance: &str) {
    let dir = worker_registry_dir(journal);
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = WORKER_REGISTRY.set((dir, instance.to_owned()));
    }
}

/// A running pipe worker's process group, recorded until it is reaped.
pub(crate) struct WorkerRegistration(Option<PathBuf>);

impl Drop for WorkerRegistration {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Record a worker process group led by `pgid`. Best effort: without a
/// registry the supervisor's control group is the only bound, as before.
pub(crate) fn register_worker_group(pgid: u32) -> WorkerRegistration {
    WorkerRegistration(
        WORKER_REGISTRY
            .get()
            .and_then(|(dir, instance)| record_worker_group(dir, instance, i64::from(pgid))),
    )
}

fn record_worker_group(dir: &Path, instance: &str, pgid: i64) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let (_, start) = stat(pgid).ok()??;
        let (boot, pid_ns) = boot_and_namespace()?;
        let path = dir.join(format!("{pgid}.json"));
        let record = serde_json::json!({"instance": instance, "pgid": pgid, "start": start,
            "boot": boot, "pid_ns": pid_ns});
        std::fs::write(&path, record.to_string()).ok()?;
        Some(path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (dir, instance, pgid);
        None
    }
}

/// Stop the worker process groups a departed owner left running. Called by
/// the exclusive owner before it recovers interrupted turns. Returns the
/// number of groups that were signalled.
pub(crate) fn reap_departed_workers(dir: &Path, instance: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut stopped = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(record) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        else {
            let _ = std::fs::remove_file(&path);
            continue;
        };
        if record["instance"].as_str() == Some(instance) {
            continue;
        }
        if reap_group(&record) {
            stopped += 1;
        }
        let _ = std::fs::remove_file(&path);
    }
    stopped
}

fn reap_group(record: &serde_json::Value) -> bool {
    #[cfg(target_os = "linux")]
    {
        let (Some(pgid), Some(start), Some(boot), Some(pid_ns)) = (
            record["pgid"]
                .as_i64()
                .filter(|pgid| *pgid > 1 && *pgid <= i64::from(i32::MAX)),
            record["start"].as_u64(),
            record["boot"].as_str(),
            record["pid_ns"].as_str(),
        ) else {
            return false;
        };
        if boot_and_namespace().is_none_or(|(b, n)| b != boot || n != pid_ns) {
            return false;
        }
        match stat(pgid) {
            // The leader still runs: signal only the exact process recorded.
            Ok(Some((_, observed))) if observed != start => return false,
            Ok(Some(_)) => {}
            // The leader is gone. While any member remains, the kernel keeps
            // the number reserved as their group ID, so it names no other group.
            Ok(None) => {}
            Err(_) => return false,
        }
        unsafe { libc::kill(-(pgid as i32), libc::SIGKILL) == 0 }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = record;
        false
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_reaped_holder_is_departed_and_a_live_one_is_not() {
        let me = current().expect("process identity");
        assert!(!departed(&me));
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = i64::from(child.id());
        let (_, start) = stat(pid).unwrap().unwrap();
        let record = ProcessIdentity {
            pid,
            start,
            ..me.clone()
        };
        assert!(!departed(&record));
        // The same PID with another start time names another process.
        assert!(departed(&ProcessIdentity {
            start: start + 1,
            ..record.clone()
        }));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(departed(&record));
        // Another boot proves nothing here.
        assert!(!departed(&ProcessIdentity {
            boot: "other".into(),
            ..record
        }));
    }

    #[test]
    fn the_next_owner_stops_a_departed_owners_worker_group() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep");
        child.arg("30").process_group(0);
        let mut child = child.spawn().unwrap();
        let pgid = i64::from(child.id());
        let path = record_worker_group(dir.path(), "departed", pgid).unwrap();
        // The owner that registered it leaves its own groups alone.
        assert_eq!(reap_departed_workers(dir.path(), "departed"), 0);
        assert!(path.exists());
        assert_eq!(reap_departed_workers(dir.path(), "successor"), 1);
        assert!(!path.exists());
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    }
}
