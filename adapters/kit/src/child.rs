//! A native harness process speaking one JSON object per line.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use daimon_core::process::ProcessId;
use rustix::io::Errno;
use rustix::process::{Pid, WaitId, WaitIdOptions, WaitOptions};
use serde_json::Value;

use crate::driver::Msg;

/// A running native process. Its output lines arrive as [`Msg::Native`]
/// tagged with its generation; its end as [`Msg::NativeExit`].
pub struct Proc {
    child: Child,
    /// Who it is, from its start on; none when it ended at once.
    process: Option<ProcessId>,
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
/// None: what may have come to this process from one that was killed.
static LEFT: Mutex<Vec<Option<Pid>>> = Mutex::new(Vec::new());

/// One pass over what is below `root`. What starts or changes parent
/// meanwhile is there in the next pass: it stays below the subreaper. An
/// error says that there may be more.
fn kill_below(root: Option<&ProcessId>) -> std::io::Result<Vec<u32>> {
    root.map_or_else(|| Ok(Vec::new()), ProcessId::kill_below)
}

/// The same, below this process.
fn kill_below_this() -> std::io::Result<Vec<u32>> {
    kill_below(ProcessId::own()?.as_ref())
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
        let _ = kill_below_this();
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
fn end_tree(supervisor: Pid, known: Option<&ProcessId>) -> bool {
    let deadline = Instant::now() + END;
    while runs(supervisor) {
        if Instant::now() > deadline {
            return false;
        }
        let _ = kill_below(known);
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// Ends what a supervisor that was itself killed left: it came to this
/// process, the subreaper above it. One harness runs at a time, and nothing
/// else is started while it does. True once nothing is seen to be left.
fn end_adopted(within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        let found = kill_below_this();
        if found.as_ref().is_ok_and(Vec::is_empty) {
            return true;
        }
        let numbers = found
            .into_iter()
            .flatten()
            .filter_map(|p| i32::try_from(p).ok());
        for pid in numbers.filter_map(Pid::from_raw) {
            let _ = rustix::process::waitpid(Some(pid), WaitOptions::NOHANG);
        }
        if Instant::now() >= deadline {
            return false;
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
            left.retain(|pid| pid.map_or_else(|| !end_adopted(Duration::ZERO), runs));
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
        let process = match ProcessId::of_child(&child) {
            Ok(process) => process,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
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
            process,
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

    /// Closes its input: a harness at rest then ends by itself.
    pub fn close_input(&mut self) {
        self.stdin = None;
    }

    /// Who it is, as seen when it started; none when it ended at once.
    pub fn process(&self) -> Option<&ProcessId> {
        self.process.as_ref()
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
            if !end_tree(pid, self.process.as_ref()) {
                eprintln!("the harness left a process that does not end");
                let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
                left.push(Some(pid));
            } else if !self.child.wait().is_ok_and(|s| s.success()) && !end_adopted(END) {
                let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
                left.push(None);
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
