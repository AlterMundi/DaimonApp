//! Starts an owner-selected MCP server for a harness (`ADAPTER --mcp-exec`).
//! The server gets a fixed environment and the secrets read from their files
//! here, so the harness, its configuration and every command line hold only
//! paths. Its messages pass through this process, which keeps the tool
//! allow-list the same for every harness and takes the secrets out of what the
//! server says; its diagnostics go nowhere.

use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};

/// How long a server may outlive its harness's side.
const GRACE: Duration = Duration::from_secs(2);

/// Runs the server. `secrets`: the values it must not repeat.
pub fn main(
    command: &[String],
    env: &[(String, String)],
    secrets: &[String],
    tools: &[String],
) -> i32 {
    let Some((program, args)) = command.split_first() else {
        eprintln!("--mcp-exec needs a command");
        return 2;
    };
    let mut server = Command::new(program);
    server
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .envs(env.iter().map(|(k, v)| (k, v)));
    // A value of several lines is also repeated line by line.
    let mut hidden: Vec<&str> = secrets
        .iter()
        .filter(|s| !s.is_empty())
        .flat_map(|s| {
            let lines = s.lines().filter(|l| l.len() >= 8);
            lines.chain([s.as_str()])
        })
        .collect();
    hidden.sort_by_key(|s| std::cmp::Reverse(s.len()));
    match serve(&mut server, tools, &hidden) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("the MCP server cannot run: {e}");
            127
        }
    }
}

/// Takes every secret out of the message's texts.
fn redact(message: &mut Value, hidden: &[&str]) {
    match message {
        Value::String(s) => {
            for secret in hidden
                .iter()
                .filter(|h| s.contains(**h))
                .collect::<Vec<_>>()
            {
                *s = s.replace(*secret, "[redacted]");
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| redact(v, hidden)),
        Value::Object(o) => o.values_mut().for_each(|v| redact(v, hidden)),
        _ => {}
    }
}

fn say(line: &Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn serve(server: &mut Command, tools: &[String], hidden: &[&str]) -> std::io::Result<i32> {
    let mut child = server
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let pid = Pid::from_child(&child);
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(std::io::Error::other("no pipes"));
    };
    let allowed = tools.to_vec();
    std::thread::spawn(move || {
        requests(stdin, &allowed);
        // This process ends with the server: still here, it did not stop.
        std::thread::sleep(GRACE);
        let _ = kill_process(pid, Signal::KILL);
    });
    for line in BufReader::new(stdout).split(b'\n') {
        let Ok(mut message) = serde_json::from_slice::<Value>(&line?) else {
            continue;
        };
        if !tools.is_empty() {
            only_listed(&mut message, tools);
        }
        redact(&mut message, hidden);
        if say(&message).is_err() {
            child.kill()?;
            break;
        }
    }
    let status = child.wait()?;
    if !status.success() {
        eprintln!("the MCP server failed: {status}");
    }
    Ok(status.code().unwrap_or(1))
}

/// Forwards the harness's messages until it closes its side, which then
/// closes the server's.
fn requests(mut server: ChildStdin, tools: &[String]) {
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let sent = match admit(&line, tools) {
            Ok(message) => writeln!(server, "{message}").and_then(|()| server.flush()),
            Err(refusal) => say(&refusal),
        };
        if sent.is_err() {
            break;
        }
    }
}

/// The message to forward (as parsed here, so the server reads what was
/// checked), or the answer that refuses it. No tools: all are allowed.
fn admit(line: &str, tools: &[String]) -> Result<Value, Value> {
    let refuse = |id: &Value, code: i32, message: &str| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } });
    let message: Value = serde_json::from_str(line).unwrap_or_default();
    if tools.is_empty() && !message.is_null() {
        return Ok(message);
    }
    if !message.is_object() {
        return Err(refuse(
            &Value::Null,
            -32600,
            "one JSON-RPC message per line",
        ));
    }
    let listed = |name: &Value| tools.iter().any(|t| name == t);
    if message["method"] == "tools/call" && !listed(&message["params"]["name"]) {
        return Err(refuse(
            &message["id"],
            -32602,
            "this tool is not in the owner's list for this server",
        ));
    }
    Ok(message)
}

/// Leaves only the allowed tools in a `tools/list` answer.
fn only_listed(message: &mut Value, tools: &[String]) {
    if let Value::Array(batch) = message {
        for m in batch {
            only_listed(m, tools);
        }
    } else if let Some(list) = message
        .pointer_mut("/result/tools")
        .and_then(Value::as_array_mut)
    {
        list.retain(|t| tools.iter().any(|name| t["name"] == *name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_allowed_tools_are_listed_and_called() {
        let tools = ["read".to_string()];
        let call = |name: &str| {
            json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": name } })
                .to_string()
        };
        assert!(admit(&call("read"), &tools).is_ok());
        assert_eq!(admit(&call("write"), &tools).unwrap_err()["id"], 7);
        // A batch could carry a call past the check.
        assert!(admit(&format!("[{}]", call("write")), &tools).is_err());

        let mut answer =
            json!({ "id": 1, "result": { "tools": [{ "name": "read" }, { "name": "write" }] } });
        only_listed(&mut answer, &tools);
        assert_eq!(answer["result"]["tools"], json!([{ "name": "read" }]));
    }

    #[test]
    fn a_secret_is_taken_out_of_every_text() {
        let mut answer = json!({ "id": 1, "error": { "code": -1, "message": "bad key hunter2-long",
                                                      "data": ["hunter2", 7] } });
        redact(&mut answer, &["hunter2-long", "hunter2"]);
        assert_eq!(
            answer["error"],
            json!({ "code": -1, "message": "bad key [redacted]", "data": ["[redacted]", 7] })
        );
    }
}
