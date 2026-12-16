//! A native harness process speaking one JSON object per line.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};
use serde_json::Value;

use crate::driver::Msg;

/// A running native process. Its output lines arrive as [`Msg::Native`]
/// tagged with its generation; its end as [`Msg::NativeExit`].
pub struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Generation: frames of an older process are ignored.
    pub generation: u64,
    /// The process leads a group of its own, and its end takes everything
    /// it started with it.
    tree: bool,
    reaped: bool,
}

/// A process: its id, parent, group and session.
type Entry = (i32, [i32; 3]);

/// The running processes (empty where there is no `/proc`).
fn processes() -> Vec<Entry> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let pid: i32 = e.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
            let (_, rest) = stat.rsplit_once(')')?;
            let mut f = rest.split_whitespace().skip(1).map(str::parse::<i32>);
            let mut next = || f.next()?.ok();
            Some((pid, [next()?, next()?, next()?]))
        })
        .collect()
}

/// Adds to `found` what its processes started: their children, and the
/// members of the groups and sessions they lead (a harness runs its tools in
/// sessions of their own). True when there was anything new.
fn spread(found: &mut HashSet<i32>) -> bool {
    let own = i32::try_from(std::process::id()).unwrap_or(0);
    let all = processes();
    let before = found.len();
    loop {
        let size = found.len();
        for (pid, of) in &all {
            if *pid != own && of.iter().any(|x| found.contains(x)) {
                found.insert(*pid);
            }
        }
        if found.len() == size {
            return size > before;
        }
    }
}

/// Kills `root` and everything it started. `root` may have died already but
/// must not be reaped yet, so its number still means its group.
///
/// The order matters. Everything is listed first, while the parents that
/// lead to it are there. Then `root` goes, and only once it is gone are the
/// others stopped (so none starts another while they are listed again): a
/// group stopped while its leader exits gets a hangup from the kernel, and
/// the harness would die before its tools are found.
fn kill_tree(root: Pid) {
    let signal = |pid: i32, s: Signal| {
        if let Some(p) = Pid::from_raw(pid) {
            let _ = rustix::process::kill_process(p, s);
        }
    };
    let root_id = root.as_raw_nonzero().get();
    let mut found = HashSet::from([root_id]);
    spread(&mut found);
    let _ = rustix::process::kill_process(root, Signal::KILL);
    let ended = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
    let _ = rustix::process::waitid(WaitId::Pid(root), ended);
    loop {
        for pid in found.iter().filter(|p| **p != root_id) {
            signal(*pid, Signal::STOP);
        }
        if !spread(&mut found) {
            break;
        }
    }
    for pid in found.into_iter().filter(|p| *p != root_id) {
        signal(pid, Signal::KILL);
    }
    // Where there is no `/proc`, at least the group.
    let _ = rustix::process::kill_process_group(root, Signal::KILL);
}

impl Proc {
    /// Starts `program args` in `cwd` with exactly `env` (F16). Standard
    /// error goes to `log`. With `tree`, whatever it started ends with it,
    /// also when it was killed or crashed.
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
        let mut command = Command::new(program);
        if tree {
            command.process_group(0);
        }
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
    /// [`Self::kill`], its number still names its group.
    pub fn alive(&mut self) -> bool {
        let Some(pid) = self.pid() else {
            return false;
        };
        let ended = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        matches!(rustix::process::waitid(WaitId::Pid(pid), ended), Ok(None))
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
            kill_tree(pid);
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
