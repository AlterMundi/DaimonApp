//! Who may end or replace what a worker left (#1635).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{PoisonError, RwLock};
use std::time::Duration;

use daimon_core::ids::SessionId;
use daimon_core::lease::{
    Lease, Place, alive, ask, being_ended, connect, end, finish, holder, left, reap, say_unwritten,
    unwritten,
};
use daimon_core::process::ProcessId;

const WITHIN: Duration = Duration::from_secs(5);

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

/// A child has, from its fork to its exec, every file its parent had open: one
/// started by another test would hold for that moment the lock that a pass of
/// the reaper just let go, and the next pass would skip it, as it must. No
/// pass that a test judges runs while a child is being started.
static STARTING: RwLock<()> = RwLock::new(());

/// Returns once the child runs its own program.
fn spawned(command: &mut Command) -> Child {
    let _alone = STARTING.write().unwrap_or_else(PoisonError::into_inner);
    command.spawn().unwrap()
}

/// One pass of the reaper, which finds every lock that nobody holds free.
fn pass(dir: &Path) {
    let _none = STARTING.read().unwrap_or_else(PoisonError::into_inner);
    reap(dir);
}

fn started(dir: &Path) -> (Child, Lease) {
    let child = spawned(Command::new("sleep").arg("60"));
    let lease = Lease {
        natives: ProcessId::of_child(&child).unwrap().into_iter().collect(),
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
        pass(&dir.0);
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

/// The record as an earlier release wrote it.
fn earlier(lease: &Lease, at: &Path) {
    let mut said = serde_json::to_value(lease).unwrap();
    said.as_object_mut().unwrap().remove("place").unwrap();
    let _ = std::fs::remove_file(at);
    std::fs::write(at, said.to_string()).unwrap();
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
    pass(&copy);
    assert!(runs(&mut child), "ended from a copy");
    assert_eq!(shown(&copy), [(pid, true)]);

    std::fs::rename(&original, &moved).unwrap();
    pass(&moved);
    assert!(runs(&mut child), "ended from the moved directory");
    assert_eq!(shown(&moved), [(pid, true)]);

    // A copy where the original was.
    copied(&moved, &original);
    pass(&original);
    assert!(runs(&mut child), "ended from a copy in its place");
    assert_eq!(shown(&original), [(pid, true)]);

    // An earlier release did not write where it was.
    earlier(&lease, &original.join("adapter-x.owner"));
    pass(&original);
    assert!(runs(&mut child), "ended by a record that proves nothing");
    assert_eq!(shown(&original), [(pid, true)]);

    // Back in its place, it is its own again.
    std::fs::remove_dir_all(&original).unwrap();
    std::fs::rename(&moved, &original).unwrap();
    let reaper = std::thread::spawn(move || child.wait().unwrap());
    pass(&original);
    assert!(!reaper.join().unwrap().success());
    assert!(shown(&original).is_empty() && !original.join("adapter-x.owner").exists());
}

/// A record of an earlier release is proven by the file its process writes in
/// this directory, whatever name or link another directory has for it, and
/// never against a record that names another directory.
#[test]
fn a_process_that_writes_here_proves_the_record_of_an_earlier_release() {
    let root = Dir::new("earlier");
    let [original, copy, moved] = ["original", "copy", "moved"].map(|n| root.0.join(n));
    let files = ["adapter-x.lock", "adapter-x.owner", "native-stderr.log"];
    let linked = |from: &Path, to: &Path| {
        std::fs::create_dir_all(to).unwrap();
        for name in files {
            std::fs::hard_link(from.join(name), to.join(name)).unwrap();
        }
    };
    std::fs::create_dir_all(&original).unwrap();
    std::fs::write(original.join(files[0]), "").unwrap();
    let log = File::create(original.join(files[2])).unwrap();
    let mut child = spawned(Command::new("sleep").arg("60").stderr(log));
    let lease = Lease {
        natives: ProcessId::of_child(&child).unwrap().into_iter().collect(),
        place: Some(Place::of(&root.0).unwrap()),
        ..Lease::default()
    };
    let pid = u64::from(child.id());
    lease.write(&original.join(files[1])).unwrap();
    pass(&original);
    assert!(runs(&mut child), "ended against its record");
    assert_eq!(shown(&original), [(pid, true)]);

    earlier(&lease, &original.join(files[1]));
    assert_eq!(shown(&original), [(pid, false)]);
    linked(&original, &copy);
    std::fs::rename(&original, &moved).unwrap();
    linked(&moved, &original);
    for other in [&copy, &original] {
        pass(other);
        assert!(runs(&mut child), "ended from {}", other.display());
        assert_eq!(shown(other), [(pid, true)]);
    }

    let reaper = std::thread::spawn(move || child.wait().unwrap());
    pass(&moved);
    assert!(!reaper.join().unwrap().success());
    assert!(shown(&moved).is_empty());
}

/// The explicit way out names one process, and finds only that.
#[test]
fn a_leftover_is_found_by_its_name_only() {
    let dir = Dir::new("named");
    let (mut child, mut lease) = started(&dir.0);
    lease.place = None;
    dir.lock();
    lease.write(&dir.record()).unwrap();
    let native = lease.natives[0].clone();
    let found = |session, p: &ProcessId| left(&dir.0, session, p.pid, p.start);
    let other = ProcessId {
        start: native.start + 1,
        ..native.clone()
    };
    assert_eq!(found("other", &native), Ok(None));
    assert_eq!(found("gone", &other), Ok(None));
    assert_eq!(found("gone", &native), Ok(Some(native.clone())));
    assert_eq!(holder(&dir.0, "gone"), None);

    // Of the worker that has the session now it is the worker that is named.
    let mut worker = spawned(Command::new("sleep").arg("60").stdout(dir.lock()));
    lease.worker = ProcessId::of_child(&worker).unwrap();
    lease.place = Some(Place::of(&dir.0).unwrap());
    lease.write(&dir.record()).unwrap();
    let has = lease.worker.clone().unwrap();
    assert!(found("gone", &native).is_err());
    assert_eq!(found("gone", &has), Ok(Some(has.clone())));
    assert_eq!(holder(&dir.0, "gone"), Some(has.clone()));
    assert_eq!(holder(&dir.0, "other"), None);
    for c in [&mut child, &mut worker] {
        c.kill().unwrap();
        c.wait().unwrap();
    }
    assert_eq!(found("gone", &has), Ok(None));
}

/// A free lock does not say that the worker ended (its file may have been
/// replaced).
#[test]
fn what_a_running_worker_names_is_not_ended() {
    let dir = Dir::new("worker");
    dir.lock();
    let (mut child, mut lease) = started(&dir.0);
    let (mut worker, other) = started(&dir.0);
    lease.worker = other.natives.first().cloned();
    lease.write(&dir.record()).unwrap();
    pass(&dir.0);
    assert!(runs(&mut child) && runs(&mut worker) && dir.record().exists());
    worker.kill().unwrap();
    worker.wait().unwrap();
    let reaper = std::thread::spawn(move || child.wait().unwrap());
    pass(&dir.0);
    assert!(!reaper.join().unwrap().success() && !dir.record().exists());
}

fn state_of(pid: u32) -> Option<char> {
    let line = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    line.rsplit_once(')')?.1.trim_start().chars().next()
}

/// Whoever ends a worker may go away at any moment. It is written which one
/// is being ended before it is stopped, and until its end was seen.
#[test]
fn an_end_is_written_before_the_first_stop_and_until_it_was_seen() {
    let dir = Dir::new("ending");
    // Each level waits for the next one.
    let shells = (0..5).fold("sleep 60".to_owned(), |below, _| {
        format!("({below}) & wait")
    });
    let mut child = spawned(Command::new("sh").args(["-c", &shells]));
    let worker = ProcessId::of_child(&child).unwrap().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!being_ended(&dir.0, &worker));
    let over = AtomicBool::new(false);
    std::thread::scope(|s| {
        let watch = s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                if state_of(worker.pid) == Some('T') {
                    return being_ended(&dir.0, &worker);
                }
            }
            true
        });
        // No time at all: stopped, and not ended.
        let ended = end(Some(&dir.0), &worker, Duration::ZERO);
        over.store(true, Ordering::Relaxed);
        assert!(!ended);
        assert!(watch.join().unwrap(), "stopped before it was written");
    });
    assert_eq!(state_of(worker.pid), Some('T'));
    assert!(being_ended(&dir.0, &worker));
    // It names that process, and nobody who has its number later, or had it.
    for (pid, start, boot) in [(0, 1, ""), (1, 0, ""), (0, 0, "another")] {
        let other = ProcessId {
            pid: worker.pid + pid,
            start: worker.start + start,
            boot: format!("{}{boot}", worker.boot),
        };
        assert!(!being_ended(&dir.0, &other), "{other:?}");
    }
    // The entry forgets only what does not run.
    pass(&dir.0);
    assert!(being_ended(&dir.0, &worker));
    assert!(end(Some(&dir.0), &worker, Duration::from_secs(10)));
    assert!(!being_ended(&dir.0, &worker) && !child.wait().unwrap().success());
    // The one that ended it went away before it forgot it.
    let name = format!("ending-{}-{}-{}", worker.pid, worker.start, worker.boot);
    std::fs::write(dir.0.join(name), "").unwrap();
    pass(&dir.0);
    assert!(!being_ended(&dir.0, &worker));
}

/// A question has one time for all of it: where nobody takes the connection and
/// the queue is full, and where the answer comes a letter at a time.
#[test]
fn a_question_is_over_in_its_time() {
    use rustix::net::{self, AddressFamily, SocketType};
    use std::io::Write as _;
    let dir = Dir::new("asked");
    let own = ProcessId::own().unwrap().unwrap();
    let wait = Duration::from_millis(400);
    let asked = |socket: &Path| {
        let from = std::time::Instant::now();
        let said = ask(&own, socket, &serde_json::json!({}), wait);
        (said, from.elapsed())
    };
    let full = dir.0.join("full");
    let fd = net::socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
    net::bind(&fd, &net::SocketAddrUnix::new(&full).unwrap()).unwrap();
    net::listen(&fd, 0).unwrap();
    let mut queue = Vec::new();
    while let Ok(one) = connect(&full, Duration::from_millis(50)) {
        queue.push(one);
        assert!(queue.len() < 10);
    }
    let slow = dir.0.join("slow");
    let listener = std::os::unix::net::UnixListener::bind(&slow).unwrap();
    std::thread::spawn(move || {
        let (mut to, _) = listener.accept().unwrap();
        while to.write_all(b" ").is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    for socket in [&full, &slow] {
        let (said, took) = asked(socket);
        assert!(said.is_none() && took >= wait / 2, "{socket:?}: {took:?}");
        assert!(took < wait * 5, "{socket:?}: {took:?}");
    }
    let (said, took) = asked(&dir.0.join("nobody"));
    assert!(said.is_none() && took < wait);
}

/// What a process said that it could not write is known until it says that it
/// did, or is gone.
#[test]
fn an_answer_not_written_is_known_of_that_process_only() {
    let dir = Dir::new("unwritten-of");
    let mut child = spawned(Command::new("sleep").arg("60"));
    let worker = ProcessId::of_child(&child).unwrap().unwrap();
    let before = ProcessId {
        start: worker.start - 1,
        ..worker.clone()
    };
    for has in [true, true, false, false, true] {
        say_unwritten(&dir.0, &worker, has);
        assert_eq!(unwritten(&dir.0, &worker), has);
        assert!(!unwritten(&dir.0, &before) && !being_ended(&dir.0, &worker));
    }
    pass(&dir.0);
    assert!(unwritten(&dir.0, &worker));
    assert!(end(None, &worker, WITHIN) && !child.wait().unwrap().success());
    pass(&dir.0);
    assert!(!unwritten(&dir.0, &worker));
}

/// Without a place to write it, a Stop still ends the worker.
#[test]
fn an_end_that_cannot_be_written_is_carried_out() {
    let dir = Dir::new("ending-unwritten");
    std::fs::write(dir.0.join("file"), "").unwrap();
    for state in [None, Some(dir.0.join("none")), Some(dir.0.join("file"))] {
        let mut child = spawned(Command::new("sleep").arg("60"));
        let worker = ProcessId::of_child(&child).unwrap().unwrap();
        assert!(end(state.as_deref(), &worker, Duration::from_secs(5)));
        assert!(!child.wait().unwrap().success());
    }
}

/// Only an empty file says that an end was begun. What else has that name is
/// neither believed, followed, emptied nor removed, and the end goes on.
#[test]
fn what_is_not_a_mark_of_an_end_is_left_as_it_is() {
    let dir = Dir::new("ending-taken");
    let kept = dir.0.join("kept");
    std::fs::write(&kept, "kept").unwrap();
    std::fs::write(dir.0.join("empty"), "").unwrap();
    let take: [fn(&Path, &Path); 3] = [
        |dir, at| std::fs::hard_link(dir.join("kept"), at).unwrap(),
        |dir, at| std::os::unix::fs::symlink(dir.join("empty"), at).unwrap(),
        |_, at| std::fs::create_dir(at).unwrap(),
    ];
    let mark = |p: &ProcessId| {
        let name = format!("ending-{}-{}-{}", p.pid, p.start, p.boot);
        dir.0.join(name)
    };
    for take in take {
        let mut child = spawned(Command::new("sleep").arg("60").stdout(dir.lock()));
        let worker = ProcessId::of_child(&child).unwrap().unwrap();
        let at = mark(&worker);
        take(&dir.0, &at);
        assert!(!being_ended(&dir.0, &worker));
        finish(&dir.0, &dir.0.join("adapter-x.lock"), WITHIN);
        assert!(runs(&mut child));
        assert!(end(Some(&dir.0), &worker, WITHIN));
        assert!(!child.wait().unwrap().success());
        pass(&dir.0);
        assert!(std::fs::symlink_metadata(&at).is_ok());
        assert_eq!(std::fs::read(&kept).unwrap(), b"kept");
    }
    // One that a copy made of links has too is the original's all the same.
    let mut child = spawned(Command::new("sleep").arg("60").stdout(dir.lock()));
    let worker = ProcessId::of_child(&child).unwrap().unwrap();
    std::fs::write(mark(&worker), "").unwrap();
    let copy = Dir::new("ending-taken-copy");
    let copied = copy.0.join(mark(&worker).file_name().unwrap());
    std::fs::hard_link(mark(&worker), &copied).unwrap();
    std::fs::hard_link(dir.0.join("adapter-x.lock"), copy.0.join("adapter-x.lock")).unwrap();
    finish(&copy.0, &copy.0.join("adapter-x.lock"), WITHIN);
    finish(&dir.0, &dir.0.join("adapter-y.lock"), WITHIN);
    assert!(runs(&mut child) && being_ended(&dir.0, &worker));
    finish(&dir.0, &dir.0.join("adapter-x.lock"), WITHIN);
    assert!(!child.wait().unwrap().success() && !being_ended(&dir.0, &worker));
}

/// A worker lets its lock go before it is gone. The one that the record names
/// is ended with its harness once its end was begun, and waited for otherwise.
#[test]
fn a_worker_without_its_lock_is_ended_only_once_its_end_was_begun() {
    let dir = Dir::new("ending-unlocked");
    let copy = Dir::new("ending-unlocked-copy");
    let (mut native, mut lease) = started(&dir.0);
    let mut child = spawned(Command::new("sleep").arg("60"));
    let worker = ProcessId::of_child(&child).unwrap().unwrap();
    lease.worker = Some(worker.clone());
    let name = format!("ending-{}-{}-{}", worker.pid, worker.start, worker.boot);
    for d in [&dir, &copy] {
        d.lock();
        lease.write(&d.record()).unwrap();
        pass(&d.0);
        assert!(runs(&mut child) && runs(&mut native));
    }
    // What a copy has names a process of the original.
    std::fs::write(copy.0.join(&name), "").unwrap();
    pass(&copy.0);
    assert!(runs(&mut child) && runs(&mut native));
    std::fs::write(dir.0.join(&name), "").unwrap();
    let reapers = [child, native].map(|mut c| std::thread::spawn(move || c.wait().unwrap()));
    pass(&dir.0);
    for r in reapers {
        assert!(!r.join().unwrap().success());
    }
    assert!(!dir.record().exists() && !dir.0.join(&name).exists());
}
