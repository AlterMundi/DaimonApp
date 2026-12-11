//! A native harness process speaking one JSON object per line.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;

use serde_json::Value;

use crate::driver::Msg;

/// A running native process. Its output lines arrive as [`Msg::Native`]
/// tagged with its generation; its end as [`Msg::NativeExit`].
pub struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Generation: frames of an older process are ignored.
    pub generation: u64,
}

impl Proc {
    /// Starts `program args` in `cwd` with exactly `env` (F16). Standard
    /// error goes to `log`.
    pub fn spawn(
        program: &str,
        args: &[String],
        env: &[(String, String)],
        cwd: &Path,
        log: &Path,
        tx: Sender<Msg>,
        generation: u64,
    ) -> std::io::Result<Self> {
        let stderr = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_or_else(|_| Stdio::null(), Stdio::from);
        let mut child = Command::new(program)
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

    /// True while the process runs.
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Kills the process and reaps it.
    pub fn kill(&mut self) {
        self.stdin = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Waits up to `ms` for the process to exit by itself, then kills it.
    pub fn finish(&mut self, ms: u64) {
        self.stdin = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < deadline {
            if !self.alive() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        self.kill();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        if self.alive() {
            self.kill();
        }
    }
}
