//! A native harness process speaking one JSON object per line.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, WaitOptions};
use serde_json::Value;

use crate::driver::Msg;

/// A running native process. Its output lines arrive as [`Msg::Native`]
/// tagged with its generation; its end as [`Msg::NativeExit`].
pub struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Generation: frames of an older process are ignored.
    pub generation: u64,
    /// The process is a supervisor: the end of its program takes everything
    /// that one started with it.
    tree: bool,
    reaped: bool,
}

/// How long a killed tree may take to end.
const END: Duration = Duration::from_secs(10);

/// Supervisors whose tree did not end in time (a tool this user may not
/// kill, for example). They keep at it; no other tree starts meanwhile.
static LEFT: Mutex<Vec<Pid>> = Mutex::new(Vec::new());

/// Everything below `root`: its children, theirs, and so on.
fn below(root: Pid) -> HashSet<i32> {
    let root = root.as_raw_nonzero().get();
    let all: Vec<(i32, i32)> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let pid = e.file_name().to_str()?.parse().ok()?;
            let line = std::fs::read_to_string(e.path().join("stat")).ok()?;
            let of = line.rsplit_once(')')?.1.split_whitespace().nth(1)?;
            Some((pid, of.parse().ok()?))
        })
        .collect();
    let mut found = HashSet::new();
    loop {
        let size = found.len();
        for (pid, parent) in &all {
            if *parent == root || found.contains(parent) {
                found.insert(*pid);
            }
        }
        if found.len() == size {
            return found;
        }
    }
}

/// One pass over what is below `root`. What starts or changes parent
/// meanwhile is there in the next pass: it stays below the subreaper.
fn kill_below(root: Pid) -> HashSet<i32> {
    let found = below(root);
    for pid in found.iter().filter_map(|p| Pid::from_raw(*p)) {
        let _ = rustix::process::kill_process(pid, Signal::KILL);
    }
    found
}

/// True while this child runs. It is not reaped: its number stays its own.
fn runs(pid: Pid) -> bool {
    let ended = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    matches!(rustix::process::waitid(WaitId::Pid(pid), ended), Ok(None))
}

/// Makes this process the parent of every orphan below it.
#[cfg(target_os = "linux")]
fn own_orphans() -> std::io::Result<()> {
    rustix::process::set_child_subreaper(Some(rustix::process::getpid()))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn own_orphans() -> std::io::Result<()> {
    Err(std::io::Error::other(
        "a harness behind a bridge needs Linux (child subreaper)",
    ))
}

/// The supervisor of one tree (`--supervise PROGRAM ARGS...`), between the
/// adapter and `program`. It owns the tree before there is one: as the
/// subreaper, it becomes the parent of every process whose own parent ends,
/// in whatever order they end and whatever group or session they are in.
/// Once `program` ended it kills the rest, and it exits, which ends its
/// standard output for the adapter, when the kernel says that no child is
/// left.
pub fn supervise(command: &[String]) -> i32 {
    let started = own_orphans().and_then(|()| {
        let (program, args) = command
            .split_first()
            .ok_or_else(|| std::io::Error::other("nothing to supervise"))?;
        let child = Command::new(program).args(args).process_group(0).spawn()?;
        i32::try_from(child.id()).map_err(std::io::Error::other)
    });
    let child = match started {
        Ok(pid) => Pid::from_raw(pid),
        Err(e) => {
            eprintln!("cannot supervise: {e}");
            return 1;
        }
    };
    let null = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null");
    // Only the program reads the input: without it, writing fails.
    if let Ok(null) = &null {
        let _ = rustix::stdio::dup2_stdin(null);
    }
    loop {
        match rustix::process::wait(WaitOptions::empty()) {
            Ok(Some((pid, _))) if Some(pid) == child => break,
            Err(Errno::CHILD) => return 0,
            _ => {} // an orphan ended, or a signal came
        }
    }
    let started = Instant::now();
    let mut pause = Duration::from_millis(2);
    loop {
        kill_below(rustix::process::getpid());
        loop {
            match rustix::process::wait(WaitOptions::NOHANG) {
                Ok(Some(_)) => {}
                Err(Errno::CHILD) => return 0,
                _ => break,
            }
        }
        if started.elapsed() > END {
            // It will not end soon: the adapter learns of the program's end.
            if let Ok(null) = &null {
                let _ = rustix::stdio::dup2_stdout(null);
            }
            pause = Duration::from_secs(1);
        }
        std::thread::sleep(pause);
    }
}

/// Ends the tree of a supervisor: it exits by itself once nothing is below
/// it. False when something would not end in time.
fn end_tree(supervisor: Pid) -> bool {
    let deadline = Instant::now() + END;
    while runs(supervisor) {
        if Instant::now() > deadline {
            return false;
        }
        kill_below(supervisor);
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// Ends what a supervisor that was itself killed left: it came to this
/// process, the subreaper above it. One harness runs at a time, and nothing
/// else is started while it does.
fn end_adopted() {
    let deadline = Instant::now() + END;
    while Instant::now() < deadline {
        let found = kill_below(rustix::process::getpid());
        if found.is_empty() {
            return;
        }
        for pid in found.into_iter().filter_map(Pid::from_raw) {
            let _ = rustix::process::waitpid(Some(pid), WaitOptions::NOHANG);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Proc {
    /// Starts `program args` in `cwd` with exactly `env` (F16). Standard
    /// error goes to `log`. With `tree` it runs under [`supervise`]:
    /// whatever it started ends with it, also when it was killed or crashed,
    /// and its end is seen only once nothing of it is left.
    #[expect(clippy::too_many_arguments)]
    pub fn spawn(
        program: &str,
        args: &[String],
        env: &[(String, String)],
        cwd: &Path,
        log: &Path,
        tx: Sender<Msg>,
        generation: u64,
        tree: bool,
    ) -> std::io::Result<Self> {
        let stderr = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_or_else(|_| Stdio::null(), Stdio::from);
        let mut command = if tree {
            let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
            left.retain(|pid| runs(*pid));
            if !left.is_empty() {
                return Err(std::io::Error::other(
                    "a process of the harness before it has not ended",
                ));
            }
            own_orphans()?;
            // This same executable, also when its file was replaced.
            let mut command = Command::new("/proc/self/exe");
            command.process_group(0).arg("--supervise").arg(program);
            command
        } else {
            Command::new(program)
        };
        let mut child = command
            .args(args)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()?;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout"))?;
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    // Not a frame (a notice, or one cut short by a crash).
                    eprintln!("not a frame: {} bytes from the harness", line.len());
                    continue;
                };
                if tx.send(Msg::Native { generation, value }).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::NativeExit { generation });
        });
        Ok(Self {
            child,
            stdin,
            generation,
            tree,
            reaped: false,
        })
    }

    /// Writes one frame; false when the process no longer reads.
    pub fn send(&mut self, value: &Value) -> bool {
        let Some(stdin) = self.stdin.as_mut() else {
            return false;
        };
        let Ok(line) = serde_json::to_string(value) else {
            return false;
        };
        writeln!(stdin, "{line}")
            .and_then(|()| stdin.flush())
            .is_ok()
    }

    /// Closes the process's input (end of the client).
    pub fn close_input(&mut self) {
        self.stdin = None;
    }

    /// Its number, while it is not reaped.
    fn pid(&self) -> Option<Pid> {
        if self.reaped {
            return None;
        }
        Pid::from_raw(i32::try_from(self.child.id()).ok()?)
    }

    /// True while the process runs. It is not reaped here: until
    /// [`Self::kill`], its number is still its own.
    pub fn alive(&mut self) -> bool {
        self.pid().is_some_and(runs)
    }

    /// Kills the process (and what it started, for a `tree`) and reaps it.
    pub fn kill(&mut self) {
        self.stdin = None;
        if self.reaped {
            return;
        }
        if self.tree
            && let Some(pid) = self.pid()
        {
            self.reaped = true;
            if !end_tree(pid) {
                eprintln!("the harness left a process that does not end");
                let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
                left.push(pid);
            } else if !self.child.wait().is_ok_and(|s| s.success()) {
                end_adopted();
            }
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
    }

    /// Waits up to `ms` for the process to exit by itself, then kills it
    /// (or, for a `tree`, what it left behind).
    pub fn finish(&mut self, ms: u64) {
        self.stdin = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < deadline {
            if !self.alive() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.kill();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.kill();
    }
}
