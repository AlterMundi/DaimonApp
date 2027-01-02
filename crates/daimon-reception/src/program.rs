//! Runs a program of ours that does one thing: it is told on its input, and
//! answers on its output.
//!
//! Nothing that it started outlives it, nor who asked: if the app goes away,
//! what is dropped here ends the whole group.

use std::ffi::OsStr;
use std::process::Stdio;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process_group};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// The group of a program, until it is let go.
struct Group(Option<Pid>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

/// What it writes, if it ends well, in time and with no more than `most` bytes.
/// Otherwise why not, for the record: what it said goes with it, since these
/// programs say why on their output.
pub(crate) async fn run(
    command: &[String],
    args: &[&OsStr],
    says: &[u8],
    most: u64,
    wait: Duration,
) -> Result<Vec<u8>, String> {
    let (program, first) = command.split_first().ok_or("no program is said")?;
    let named = |why: &dyn std::fmt::Display| format!("{program}: {why}");
    let mut child = tokio::process::Command::new(program)
        .args(first)
        .args(args)
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| named(&e))?;
    let pid = child.id().and_then(|id| i32::try_from(id).ok());
    let _group = Group(pid.and_then(Pid::from_raw));
    let (input, output) = (child.stdin.take(), child.stdout.take());
    let all = async {
        let mut out = Vec::new();
        let tells = async {
            if let Some(mut input) = input {
                // One that needs no more of it may close it before its end.
                let _ = input.write_all(says).await;
            }
        };
        let reads = async {
            match output {
                Some(output) => output.take(most + 1).read_to_end(&mut out).await,
                None => Ok(0),
            }
        };
        let ((), read) = tokio::join!(tells, reads);
        read.map_err(|e| named(&e))?;
        if out.len() as u64 > most {
            return Err(named(&"it says too much"));
        }
        let ended = child.wait().await.map_err(|e| named(&e))?;
        if ended.success() {
            return Ok(out);
        }
        let said: String = String::from_utf8_lossy(&out).chars().take(300).collect();
        Err(named(&format!("{ended}: {said}")))
    };
    (tokio::time::timeout(wait, all).await).map_err(|_| named(&"it did not end in time"))?
}

#[cfg(test)]
#[path = "../tests/unit/program.rs"]
mod tests;
