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
}
