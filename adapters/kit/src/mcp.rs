//! The controller tools as an MCP server over standard input and output.
//! The harness launches it (often with a stripped environment); it reaches
//! the adapter through the bridge socket named in its arguments (F16), and
//! the adapter turns each call into a contract `controller_call`.

use std::io::{BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::bridge;

fn tools() -> Value {
    let obj = |props: Value, required: &[&str]| json!({ "type": "object", "properties": props, "required": required });
    json!([
        { "name": "goal_get", "description": "Read this conversation's goal (objective, revision, status).",
          "inputSchema": obj(json!({}), &[]) },
        { "name": "goal_set", "description": "Set or replace this conversation's goal.",
          "inputSchema": obj(json!({ "objective": { "type": "string" } }), &["objective"]) },
        { "name": "goal_clear", "description": "Mark this conversation's goal complete.",
          "inputSchema": obj(json!({}), &[]) },
        { "name": "consult", "description": "Consult another conversation on behalf of the original being answered; its answer returns to this conversation.",
          "inputSchema": obj(json!({
              "to": { "type": "string" }, "question": { "type": "string" },
              "scope": { "type": "string", "enum": ["conversation", "arbiter"] },
              "visibility": { "type": "string", "enum": ["private", "shared"] } }), &["to", "question"]) },
        { "name": "status", "description": "Check that this session's adapter is reachable.",
          "inputSchema": obj(json!({}), &[]) },
    ])
}

fn answer(id: &Value, result: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn call_tool(socket: &Path, placeholders: &[(String, String)], params: &Value) -> Value {
    let name = params["name"].as_str().unwrap_or_default();
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    let reply = bridge::call(
        socket,
        &json!({ "kind": "tool", "tool": name, "args": args }),
        10_000,
    );
    let (ok, mut text) = match reply {
        Ok(r) => (
            r["ok"].as_bool().unwrap_or(false),
            r["text"].as_str().unwrap_or_default().to_string(),
        ),
        Err(e) => (false, format!("adapter unreachable: {e}")),
    };
    if name == "status" && ok {
        let p: serde_json::Map<String, Value> = placeholders
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        text = json!({ "adapter": text, "placeholders": p }).to_string();
    }
    json!({ "content": [{ "type": "text", "text": text }], "isError": !ok })
}

/// Runs the MCP helper until its input closes.
pub fn main(socket: &Path, placeholders: &[(String, String)]) -> i32 {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = msg.get("id").filter(|i| !i.is_null()) else {
            continue; // a notification
        };
        let reply = match msg["method"].as_str().unwrap_or_default() {
            "initialize" => answer(
                id,
                &json!({
                    "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "daimon", "version": env!("CARGO_PKG_VERSION") },
                }),
            ),
            "tools/list" => answer(id, &json!({ "tools": tools() })),
            "tools/call" => answer(id, &call_tool(socket, placeholders, &msg["params"])),
            "ping" => answer(id, &json!({})),
            _ => json!({ "jsonrpc": "2.0", "id": id,
                         "error": { "code": -32601, "message": "method not found" } }),
        };
        if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
    0
}
