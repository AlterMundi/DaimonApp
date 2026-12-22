//! Who may end or replace what a worker left (#1635).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use daimon_core::ids::SessionId;
use daimon_core::lease::{Lease, Place, alive, reap};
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

fn started(dir: &Path) -> (Child, Lease) {
    let child = Command::new("sleep").arg("60").spawn().unwrap();
    let lease = Lease {
        natives: ProcessId::of(child.id()).unwrap().into_iter().collect(),
        session: Some(SessionId("gone".into())),
        place: Some(Place::of(dir).unwrap()),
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
                reap(&dir.0);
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
            let (mut child, lease) = started(&dir.0);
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
    let (mut child, lease) = started(&dir.0);
    lease.write(&dir.record()).unwrap();
    let whole = std::fs::read(dir.record()).unwrap();
    dir.lock();
    for damaged in [&b""[..], b"{}", &whole[..whole.len() / 2]] {
        std::fs::write(dir.record(), damaged).unwrap();
        assert!(Lease::read(&dir.record()).is_err());
        reap(&dir.0);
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

fn runs(child: &mut Child) -> bool {
    child.try_wait().unwrap().is_none()
}

/// The processes a health shows, and whether it says they are left alone.
fn shown(dir: &Path) -> Vec<(u64, bool)> {
    let all = alive(dir).into_iter();
    all.map(|p| (p["pid"].as_u64().unwrap(), p["left"].is_string()))
        .collect()
}

fn copied(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for name in ["adapter-x.lock", "adapter-x.owner"] {
        std::fs::copy(from.join(name), to.join(name)).unwrap();
    }
}

/// #1893: a record proves nothing in a copy of its directory, wherever the
/// copy is, nor once the directory was moved.
#[test]
fn only_the_directory_a_record_was_written_in_ends_what_it_names() {
    let root = Dir::new("copy");
    let [original, copy, moved] = ["original", "copy", "moved"].map(|n| root.0.join(n));
    std::fs::create_dir_all(&original).unwrap();
    std::fs::write(original.join("adapter-x.lock"), "").unwrap();
    let (mut child, lease) = started(&original);
    let pid = u64::from(child.id());
    lease.write(&original.join("adapter-x.owner")).unwrap();
    assert_eq!(shown(&original), [(pid, false)]);

    copied(&original, &copy);
    reap(&copy);
    assert!(runs(&mut child), "ended from a copy");
    assert_eq!(shown(&copy), [(pid, true)]);

    std::fs::rename(&original, &moved).unwrap();
    reap(&moved);
    assert!(runs(&mut child), "ended from the moved directory");
    assert_eq!(shown(&moved), [(pid, true)]);

    // A copy where the original was.
    copied(&moved, &original);
    reap(&original);
    assert!(runs(&mut child), "ended from a copy in its place");
    assert_eq!(shown(&original), [(pid, true)]);

    // An earlier release did not write where it was.
    let mut said = serde_json::to_value(&lease).unwrap();
    for new in ["place", "unproven"] {
        said.as_object_mut().unwrap().remove(new);
    }
    std::fs::write(original.join("adapter-x.owner"), said.to_string()).unwrap();
    reap(&original);
    assert!(runs(&mut child), "ended by a record that proves nothing");
    assert_eq!(shown(&original), [(pid, true)]);

    // Back in its place, it is its own again.
    std::fs::remove_dir_all(&original).unwrap();
    std::fs::rename(&moved, &original).unwrap();
    let reaper = std::thread::spawn(move || child.wait().unwrap());
    reap(&original);
    assert!(!reaper.join().unwrap().success());
    assert!(shown(&original).is_empty() && !original.join("adapter-x.owner").exists());
}

/// A free lock does not say that the worker ended (its file may have been
/// replaced); what an earlier record left unproven keeps the record there.
#[test]
fn what_a_running_worker_or_an_unproven_record_names_is_not_ended() {
    let dir = Dir::new("worker");
    dir.lock();
    let (mut child, mut lease) = started(&dir.0);
    let (mut worker, other) = started(&dir.0);
    lease.worker = other.natives.first().cloned();
    lease.write(&dir.record()).unwrap();
    reap(&dir.0);
    assert!(runs(&mut child) && runs(&mut worker) && dir.record().exists());

    (lease.worker, lease.unproven) = (None, lease.natives.split_off(0));
    lease.write(&dir.record()).unwrap();
    reap(&dir.0);
    assert!(runs(&mut child) && dir.record().exists());
    assert_eq!(shown(&dir.0), [(u64::from(child.id()), true)]);
    for c in [&mut child, &mut worker] {
        c.kill().unwrap();
        c.wait().unwrap();
    }
    reap(&dir.0);
    assert!(!dir.record().exists());
}
