//! Starts an owner-selected MCP server for a harness (`ADAPTER --mcp-exec`).
//! The server gets a fixed environment and the secrets read from their files
//! here, so the harness, its configuration and every command line hold only
//! paths. Its messages pass through this process, which keeps the tool
//! allow-list the same for every harness and takes the secrets out of what the
//! server says; its diagnostics go nowhere.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use daimon_core::process::ProcessId;
use serde_json::{Value, json};

/// How long a server may outlive its harness's side.
const GRACE: Duration = Duration::from_secs(2);
/// The protocol's own fields, never rewritten: the harness could not match or
/// call what they name.
const PROTOCOL: [&str; 10] = [
    "id",
    "method",
    "type",
    "name",
    "uri",
    "mimeType",
    "nextCursor",
    "progressToken",
    "requestId",
    "protocolVersion",
];

/// The harness's requests the server has not answered, by id.
type Asked = Arc<Mutex<Vec<Value>>>;

/// Whose signature the server's calls carry: the harness and the owner's list
/// that select its Matrix body. Checked before each call, also in a session
/// that started while it was verified.
type SignsAs = Option<(String, PathBuf)>;

/// Runs the server. `secrets`: the values it must not repeat.
pub fn main(
    command: &[String],
    env: &[(String, String)],
    secrets: &[String],
    tools: &[String],
    signs_as: SignsAs,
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
    match serve(&mut server, tools, &hidden, signs_as) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("the MCP server cannot run: {e}");
            127
        }
    }
}

/// Takes the secrets out of the texts. False when one is where it cannot be
/// taken out: an object's key or a protocol field.
fn redact(value: &mut Value, hidden: &[&str]) -> bool {
    let held = |s: &str| hidden.iter().any(|h| s.contains(h));
    match value {
        Value::String(s) => {
            for secret in hidden {
                *s = s.replace(secret, "[redacted]");
            }
            true
        }
        Value::Array(a) => a.iter_mut().all(|v| redact(v, hidden)),
        Value::Object(o) => o.iter_mut().all(|(k, v)| {
            let fixed = PROTOCOL.contains(&k.as_str()) && v.as_str().is_some_and(held);
            !held(k) && !fixed && redact(v, hidden)
        }),
        _ => true,
    }
}

/// What the harness reads of the server's message: an answer keeps the id the
/// harness gave its request, and one that cannot be made safe becomes a fixed
/// error. Nothing for an answer nobody asked for, or for a message of the
/// server's own that cannot be made safe.
fn safe(mut message: Value, hidden: &[&str], asked: &Asked) -> Option<Value> {
    let mut said = json!({});
    for field in ["method", "params", "result", "error"] {
        if let Some(v) = message.get_mut(field) {
            said[field] = v.take();
        }
    }
    let own = said.get("method").is_some();
    if own && let Some(id) = message.get_mut("id") {
        said["id"] = id.take();
    }
    let clean = redact(&mut said, hidden);
    if own {
        said["jsonrpc"] = json!("2.0");
        return clean.then_some(said);
    }
    let mut asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
    let at = asked.iter().position(|id| *id == message["id"])?;
    if !clean {
        said = json!({ "error": { "code": -32603, "message": "the server's answer was withheld: it repeats a secret" } });
    }
    said["id"] = asked.swap_remove(at);
    said["jsonrpc"] = json!("2.0");
    Some(said)
}

fn say(line: &Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn serve(
    server: &mut Command,
    tools: &[String],
    hidden: &[&str],
    signs_as: SignsAs,
) -> std::io::Result<i32> {
    let mut child = server
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let server = ProcessId::of_child(&child)?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(std::io::Error::other("no pipes"));
    };
    let allowed = tools.to_vec();
    let asked = Asked::default();
    let asking = Arc::clone(&asked);
    std::thread::spawn(move || {
        requests(stdin, &allowed, &asking, signs_as.as_ref());
        // This process ends with the server: still here, it did not stop.
        std::thread::sleep(GRACE);
        let _ = server.map(|server| server.kill());
    });
    for line in BufReader::new(stdout).split(b'\n') {
        let Ok(mut message) = serde_json::from_slice::<Value>(&line?) else {
            continue;
        };
        if !tools.is_empty() {
            only_listed(&mut message, tools);
        }
        let Some(message) = safe(message, hidden, &asked) else {
            continue;
        };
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
fn requests(
    mut server: ChildStdin,
    tools: &[String],
    asked: &Asked,
    signs_as: Option<&(String, PathBuf)>,
) {
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let admitted = admit(&line, tools).and_then(|message| {
            let verdict = signs_as
                .filter(|_| message["method"] == "tools/call")
                .map_or(Ok(()), |(harness, list)| {
                    crate::servers::body_of(list, harness)
                });
            verdict
                .map(|()| message.clone())
                .map_err(|why| unsigned(&message["id"], &why))
        });
        let sent = match admitted {
            Ok(message) => {
                if message.get("method").is_some() && message.get("id").is_some() {
                    let mut asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
                    asked.push(message["id"].clone());
                }
                writeln!(server, "{message}").and_then(|()| server.flush())
            }
            Err(refusal) => say(&refusal),
        };
        if sent.is_err() {
            break;
        }
    }
}

/// The answer to a call that would go out as a body that is not verified: a
/// result the model reads.
fn unsigned(id: &Value, why: &str) -> Value {
    let text = format!(
        "Not done. This session's Matrix body is not verified now ({why}), and nothing goes out signed as it: no memory is written, and no message of the tribe is read or sent. Say so to whoever needs it, with what is left undone. It works again by itself once the body is verified."
    );
    json!({ "jsonrpc": "2.0", "id": id,
            "result": { "content": [{ "type": "text", "text": text }], "isError": true } })
}

/// The message to forward (as parsed here, so the server reads what was
/// checked), or the answer that refuses it. No tools: all are allowed.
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
    if !tools.is_empty() && message["method"] == "tools/call" && !listed(&message["params"]["name"])
    {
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
    if let Some(list) = message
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

    /// What the harness reads when the server answers `id` with `part`.
    fn answered(id: &Value, part: &str, payload: &Value, hidden: &[&str]) -> Value {
        let asked = Arc::new(Mutex::new(vec![id.clone()]));
        let answer = json!({ "id": id, part: payload });
        let said = safe(answer.clone(), hidden, &asked).unwrap_or_default();
        assert_eq!(said["id"], *id);
        assert_eq!(safe(answer, hidden, &asked), None, "a second answer");
        said
    }

    #[test]
    fn a_secret_is_taken_out_of_every_text_and_no_id() {
        // The id contains the secret; it is the harness's own.
        let id = json!("app-123");
        let result = json!({ "content": [{ "type": "text", "text": "an app" }],
                             "structuredContent": { "rows": [{ "cell": "app" }, 7] } });
        assert_eq!(
            answered(&id, "result", &result, &["app"])["result"],
            json!({ "content": [{ "type": "text", "text": "an [redacted]" }],
                    "structuredContent": { "rows": [{ "cell": "[redacted]" }, 7] } })
        );
        let error =
            json!({ "code": -1, "message": "bad key hunter2-long", "data": ["hunter2", 7] });
        assert_eq!(
            answered(&json!(1), "error", &error, &["hunter2-long", "hunter2"])["error"],
            json!({ "code": -1, "message": "bad key [redacted]", "data": ["[redacted]", 7] })
        );
    }

    #[test]
    fn an_answer_that_cannot_be_made_safe_is_one_fixed_error() {
        let result = json!({ "structuredContent": { "users": { "hunter2": 1 } } });
        let withheld = answered(&json!("a"), "result", &result, &["hunter2"]);
        assert!(withheld.get("result").is_none() && withheld["error"]["code"] == -32603);
        let error = json!({ "code": -1, "message": "no", "data": { "by": { "hunter2": 1 } } });
        let tool = json!({ "tools": [{ "name": "hunter2" }] });
        for (part, payload) in [("error", error), ("result", tool)] {
            assert_eq!(
                answered(&json!("a"), part, &payload, &["hunter2"]),
                withheld
            );
        }
    }

    #[test]
    fn the_servers_own_messages_hold_no_secret() {
        let asked = Asked::default();
        let said = |m: Value| safe(m, &["hunter2"], &asked);
        let log = |data: Value| json!({ "jsonrpc": "2.0", "method": "notifications/message", "params": { "data": data } });
        assert_eq!(said(log(json!("hunter2"))), Some(log(json!("[redacted]"))));
        assert_eq!(said(log(json!({ "hunter2": 1 }))), None);
        assert_eq!(said(json!({ "id": "hunter2", "method": "ping" })), None);
        assert_eq!(said(json!({ "id": "hunter2", "result": {} })), None);
    }
}
