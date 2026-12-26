//! The bridge between the adapter and the helpers the harness launches (the
//! MCP helper and hook helpers): a Unix socket, one JSON request and one
//! JSON reply per connection. A helper finds the adapter only through the
//! socket path in its own arguments (F16).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::driver::Msg;

/// A socket path for a native session under the state directory, or under
/// the temporary directory when that path would be too long for a socket.
pub fn socket_path(state_dir: &Path, key: &str) -> PathBuf {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes().chain(state_dir.display().to_string().bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let name = format!("b-{h:016x}.sock");
    let local = state_dir.join(&name);
    if local.as_os_str().len() < 100 {
        local
    } else {
        std::env::temp_dir().join(format!("daimon-adapter-{name}"))
    }
}

/// Binds the socket (replacing a stale one) and forwards each request to
/// the adapter loop as [`Msg::Bridge`].
pub fn serve(path: &Path, tx: Sender<Msg>) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || handle(stream, &tx));
        }
    });
    Ok(())
}

/// A socket this process bound, known by its file and not only by its path:
/// another adapter may have bound the same path since.
pub struct Bound {
    path: PathBuf,
    file: (u64, u64),
}

impl Bound {
    /// The socket at `path` as it is now.
    pub fn at(path: &Path) -> Option<Self> {
        let file = same_file(path)?;
        Some(Self {
            path: path.into(),
            file,
        })
    }

    /// Removes it, unless the path has somebody else's by now.
    pub fn remove(self) {
        if same_file(&self.path) == Some(self.file) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn same_file(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    let m = std::fs::symlink_metadata(path).ok()?;
    Some((m.dev(), m.ino()))
}

fn handle(stream: UnixStream, tx: &Sender<Msg>) {
    let mut line = String::new();
    let Ok(read) = stream.try_clone() else { return };
    if BufReader::new(read).read_line(&mut line).is_err() {
        return;
    }
    let Ok(request) = serde_json::from_str::<Value>(&line) else {
        return;
    };
    let (rtx, rrx) = mpsc::channel();
    if tx
        .send(Msg::Bridge {
            request,
            reply: rtx,
        })
        .is_err()
    {
        return;
    }
    let reply = rrx
        .recv_timeout(Duration::from_secs(3_600))
        .unwrap_or_else(|_| json!({ "ok": false, "text": "the adapter did not answer" }));
    let mut out = stream;
    let written = writeln!(out, "{reply}").and_then(|()| out.flush());
    let mut passed_on = String::new();
    // What a compaction lost counts as given once the helper passed it on.
    if written.is_ok()
        && let Some(token) = reply["receipt"].as_str()
        && out.set_read_timeout(Some(PASSED_ON)).is_ok()
        && BufReader::new(out)
            .read_line(&mut passed_on)
            .is_ok_and(|n| n > 0)
    {
        let _ = tx.send(Msg::Taken(token.to_string()));
    }
}

/// How long a hook helper has to pass on what it was answered.
const PASSED_ON: Duration = Duration::from_secs(30);

/// A helper's call: connects (retrying for `connect_ms`, so a restarting
/// adapter can take the socket over), sends `request` and waits for the reply.
pub fn call(path: &Path, request: &Value, connect_ms: u64) -> Result<Value, String> {
    asked(path, request, connect_ms).map(|(reply, _)| reply)
}

fn asked(path: &Path, request: &Value, connect_ms: u64) -> Result<(Value, UnixStream), String> {
    let deadline = Instant::now() + Duration::from_millis(connect_ms);
    let stream = loop {
        match UnixStream::connect(path) {
            Ok(s) => break s,
            Err(e) if Instant::now() >= deadline => return Err(e.to_string()),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let mut out = stream.try_clone().map_err(|e| e.to_string())?;
    writeln!(out, "{request}").map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let reply = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    Ok((reply, out))
}

/// Another worker's question, answered within `wait` or not at all.
pub fn ask(path: &Path, request: &Value, wait: Duration) -> std::io::Result<Value> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(wait))?;
    stream.set_write_timeout(Some(wait))?;
    writeln!(stream, "{request}")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    serde_json::from_str(&line).map_err(std::io::Error::other)
}

/// The command line that runs the hook helper for an event.
pub fn hook_command(helper: &str, socket: &Path, event: &str) -> String {
    [helper, "--hook", &socket.display().to_string(), event]
        .map(|a| format!("'{}'", a.replace('\'', "'\\''")))
        .join(" ")
}

/// A `PreToolUse` hook's answer, the same for Claude Code and Codex: refuse
/// the tool call with this reason, or say nothing about it.
pub fn tool_answer(refuse: Option<&str>) -> Value {
    refuse.map_or(Value::Null, |reason| {
        json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse",
            "permissionDecision": "deny", "permissionDecisionReason": reason } })
    })
}

/// The answer of the `SessionStart` hook that runs after a compaction, the
/// same for Claude Code and Codex: what the model reads before it goes on, or
/// nothing.
#[must_use]
pub fn restore_answer(context: Option<&str>) -> Value {
    context.map_or(json!({}), |text| {
        json!({ "hookSpecificOutput": { "hookEventName": "SessionStart",
            "additionalContext": text } })
    })
}

/// A `SubagentStart` hook's answer, the same for Claude Code and Codex: what
/// the subagent is given beside its brief, or nothing.
#[must_use]
pub fn subagent_answer(context: Option<&str>) -> Value {
    context.map_or(json!({}), |text| {
        json!({ "hookSpecificOutput": { "hookEventName": "SubagentStart",
            "additionalContext": text } })
    })
}

/// The hook helper: reads the hook input on standard input, asks the
/// adapter and prints its answer for the harness. A hook that cannot reach
/// the adapter prints nothing: the harness goes on as if no hook ran.
pub fn hook_main(socket: &Path, event: &str) -> i32 {
    let mut input = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
    let input: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let request = json!({ "kind": "hook", "event": event, "input": input });
    if let Ok((reply, mut adapter)) = asked(socket, &request, 20_000)
        && let Some(out) = reply.get("output").filter(|o| !o.is_null())
    {
        let mut to = std::io::stdout();
        let passed_on = writeln!(to, "{out}").and_then(|()| to.flush());
        if passed_on.is_ok() && !reply["receipt"].is_null() {
            let _ = writeln!(adapter, "{{}}");
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closing_adapter_removes_its_own_socket_and_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.sock");
        let first = UnixListener::bind(&path).unwrap();
        Bound::at(&path).unwrap().remove();
        assert!(!path.exists());

        let mine = Bound {
            path: path.clone(),
            file: (0, 0),
        };
        let _other = UnixListener::bind(&path).unwrap();
        mine.remove();
        assert!(path.exists(), "the one that another adapter bound stays");
        drop(first);
    }

    #[test]
    fn only_a_long_state_path_puts_the_socket_outside_it() {
        let long = PathBuf::from(format!("/{}", "x".repeat(120)));
        assert!(!socket_path(&long, "k").starts_with(&long));
        assert!(socket_path(Path::new("/s"), "k").starts_with("/s"));
    }
}
