//! Starts an owner-selected MCP server for a harness (`ADAPTER --mcp-exec`):
//! it reads the secrets from their files into the server's environment, so
//! the harness, its configuration and every command line hold only paths, and
//! it enforces the server's tool allow-list the same way for every harness.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt as _;
use std::process::{ChildStdin, Command, Stdio};

use serde_json::{Value, json};

/// Runs the server. Without an allow-list this process becomes the server.
pub fn main(command: &[String], env: &[(String, String)], tools: &[String]) -> i32 {
    let Some((program, args)) = command.split_first() else {
        eprintln!("--mcp-exec needs a command");
        return 2;
    };
    let mut server = Command::new(program);
    server.args(args).envs(env.iter().map(|(k, v)| (k, v)));
    let error = if tools.is_empty() {
        server.exec()
    } else {
        match filtered(&mut server, tools) {
            Ok(code) => return code,
            Err(e) => e,
        }
    };
    eprintln!("cannot run {program}: {error}");
    127
}

fn say(line: &Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn filtered(server: &mut Command, tools: &[String]) -> std::io::Result<i32> {
    let mut child = server
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(std::io::Error::other("no pipes"));
    };
    let allowed = tools.to_vec();
    std::thread::spawn(move || requests(stdin, &allowed));
    for line in BufReader::new(stdout).lines() {
        let Ok(mut message) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        only_listed(&mut message, tools);
        if say(&message).is_err() {
            child.kill()?;
            break;
        }
    }
    Ok(child.wait()?.code().unwrap_or(1))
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
/// checked), or the answer that refuses it.
fn admit(line: &str, tools: &[String]) -> Result<Value, Value> {
    let refuse = |id: &Value, code: i32, message: &str| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } });
    let message: Value = serde_json::from_str(line).unwrap_or_default();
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
}
