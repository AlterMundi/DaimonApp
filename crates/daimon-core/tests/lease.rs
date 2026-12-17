//! Who may end or replace what a worker left (#1635).

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use daimon_core::ids::SessionId;
use daimon_core::lease::{Lease, alive, reap};
use daimon_core::process::ProcessId;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lease-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn lock(&self) -> File {
        File::create(self.0.join("adapter-x.lock")).unwrap()
    }

    fn record(&self) -> PathBuf {
        self.0.join("adapter-x.owner")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn started() -> (Child, Lease) {
    let child = Command::new("sleep").arg("60").spawn().unwrap();
    let lease = Lease {
        natives: ProcessId::of(child.id()).into_iter().collect(),
        session: Some(SessionId("gone".into())),
        ..Lease::default()
    };
    (child, lease)
}

#[test]
fn the_reaper_never_ends_what_a_takeover_just_started() {
    let dir = Dir::new("race");
    let over = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                reap(&dir.0, &[]);
            }
        });
        let mut ended = true;
        for _ in 0..50 {
            let lock = dir.lock();
            lock.lock().unwrap();
            let left = Lease::read(&dir.record()).unwrap().unwrap_or_default();
            for p in left.natives {
                ended &= p.terminate(Duration::from_secs(2));
            }
            let (mut child, lease) = started();
            lease.write(&dir.record()).unwrap();
            std::thread::sleep(Duration::from_millis(3));
            ended &= child.try_wait().unwrap().is_none();
            drop(lock);
            child.wait().unwrap();
        }
        over.store(true, Ordering::Relaxed);
        assert!(ended, "one ended under its lock, or outlived it");
    });
}

#[test]
fn a_record_that_cannot_be_read_names_somebody_unknown() {
    let dir = Dir::new("unknown");
    assert!(Lease::read(&dir.record()).unwrap().is_none());
    let (mut child, lease) = started();
    lease.write(&dir.record()).unwrap();
    let whole = std::fs::read(dir.record()).unwrap();
    dir.lock();
    for damaged in [&b""[..], b"{}", &whole[..whole.len() / 2]] {
        std::fs::write(dir.record(), damaged).unwrap();
        assert!(Lease::read(&dir.record()).is_err());
        reap(&dir.0, &[]);
        assert!(alive(&dir.0)[0]["unknown"].is_string());
        assert_eq!(std::fs::read(dir.record()).unwrap(), damaged);
        assert!(child.try_wait().unwrap().is_none());
    }
    // A boot ended all it could name.
    let file = File::options().write(true).open(dir.record()).unwrap();
    file.set_modified(std::time::UNIX_EPOCH).unwrap();
    assert!(Lease::read(&dir.record()).unwrap().is_none());
    child.kill().unwrap();
    child.wait().unwrap();
}
