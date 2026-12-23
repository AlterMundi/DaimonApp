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
    // What a call may touch: only the core's own records of this conversation,
    // and the core checks every call. A harness that asks before unannotated
    // tools (Codex, refused under `never`) runs these without asking.
    let reads = json!({ "readOnlyHint": true, "openWorldHint": false });
    let writes = json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false });
    json!([
        { "name": "goal_get", "description": "Read this conversation's goal (objective, revision, status).", "annotations": reads,
          "inputSchema": obj(json!({}), &[]) },
        { "name": "goal_set", "description": "Set or replace this conversation's goal, whatever its state (also a paused one, whoever paused it). You manage your own goal: the core continues it once the conversation may run, and the human sees the change in the conversation.", "annotations": writes,
          "inputSchema": obj(json!({ "objective": { "type": "string" } }), &["objective"]) },
        { "name": "goal_pause", "description": "Pause this conversation's goal: no continuation runs until goal_resume (yours or the human's /goal resume). The human sees the change.", "annotations": writes,
          "inputSchema": obj(json!({}), &[]) },
        { "name": "goal_resume", "description": "Resume this conversation's goal: a paused goal (whoever paused it), a waiting one or one the loop brake stopped goes on, and the core continues it once the conversation may run. The human sees the change. A Stop of the whole conversation is the human's: only their /resume lifts it.", "annotations": writes,
          "inputSchema": obj(json!({}), &[]) },
        { "name": "goal_clear", "description": "Mark this conversation's goal complete, whatever its state. The human sees the change.", "annotations": writes,
          "inputSchema": obj(json!({}), &[]) },
        { "name": "goal_wait", "description": "Wait, instead of ending turns only to check again or keeping a turn busy in a blocking wait. Then end your turn. With an active goal the goal is parked (no continuation runs while it waits); without one the conversation itself waits, and needs a condition or a deadline. The core wakes you with a new turn that carries the evidence when the condition holds, checked by the core without any model: `seconds` (a time), `unit` (a systemd unit that is no longer active; `user_unit` for the user's manager), or `file` (an absolute path that appears or changes), checked every `every_seconds` (default 30). Give several with `units` and `files`: any of them wakes you, or only all of them with `all`. `deadline_seconds` wakes you anyway. Any human message, session request, worker's end or consultation result also wakes you: with only workers or commissions pending, park the goal with no condition. For external work you started, use register_worker instead.", "annotations": writes,
          "inputSchema": obj(json!({
              "reason": { "type": "string", "maxLength": 300, "description": "What you wait for, as the human will see it." },
              "seconds": { "type": "integer", "minimum": 1 },
              "unit": { "type": "string" }, "user_unit": { "type": "boolean" },
              "units": { "type": "array", "items": { "type": "string" } },
              "file": { "type": "string" },
              "files": { "type": "array", "items": { "type": "string" } },
              "all": { "type": "boolean", "description": "Wait for all the conditions, not for any." },
              "every_seconds": { "type": "integer", "minimum": 10 },
              "deadline_seconds": { "type": "integer", "minimum": 1 } }), &["reason"]) },
        { "name": "register_worker", "description": "Register external work you started (a CLI worker, a script, a build, a job) as a commission: its end comes back to you as a message with its exit code and path, with or without a goal, also after a restart and also if it ended already. Say what marks its end: `file` (an absolute path it writes only at its end, best with the exit code as its content: `cmd; echo $? > /path/done`), `unit` (a systemd unit) or `seconds`; several with `files`/`units`, any of them or `all`. If it has not ended after `check_seconds` you are told, ever more rarely, and after some checks it is shown to the human as blocked. Then you can end your turn. Close one you no longer need with report.", "annotations": writes,
          "inputSchema": obj(json!({
              "label": { "type": "string", "maxLength": 120, "description": "What it is, as you and the human will read it." },
              "file": { "type": "string" },
              "files": { "type": "array", "items": { "type": "string" } },
              "unit": { "type": "string" }, "user_unit": { "type": "boolean" },
              "units": { "type": "array", "items": { "type": "string" } },
              "seconds": { "type": "integer", "minimum": 1 },
              "all": { "type": "boolean" },
              "check_seconds": { "type": "integer", "minimum": 1, "description": "When to tell you if it has not ended." },
              "every_seconds": { "type": "integer", "minimum": 10 },
              "project": { "type": "string", "description": "The project it works for, by id or alias; without it, the one this turn works for. Its end then says whether the project's guide changed meanwhile." } }), &["label"]) },
        { "name": "report", "description": "Say where a commission stands. One you were asked (by its id, or without id the one this turn serves): `done` only when the work is finished and you checked it, `progress` with what it still waits for, `blocked` with who or what it needs, `declined` with why; it goes to whoever asked, with this turn's answer. Only done and declined close it: an answer without a report leaves it open and you are reminded. One you asked for, or a worker you registered: done or declined closes it for you, whatever the other side says.", "annotations": writes,
          "inputSchema": obj(json!({
              "commission": { "type": "string", "description": "Its id, as the core named it." },
              "state": { "type": "string", "enum": ["progress", "done", "blocked", "declined"] },
              "text": { "type": "string", "description": "The result, what is missing or why not, in words whoever asked understands alone." } }), &["state"]) },
        { "name": "consult", "description": "Consult another conversation on behalf of the original being answered; each answer returns to this conversation as a message, and the commission stays open and checked until it is reported done or declined. End your turn after it; do not wait inside it.", "annotations": writes,
          "inputSchema": obj(json!({
              "to": { "type": "string" }, "question": { "type": "string" },
              "scope": { "type": "string", "enum": ["conversation", "arbiter"] },
              "visibility": { "type": "string", "enum": ["private", "shared"] },
              "project": { "type": "string", "description": "The project it is about, by id or alias: whoever answers gets that project's guide at its current revision, and the answer names it. Never guessed: without it no guide is given, and an arbiter's answer says so." } }), &["to", "question"]) },
        { "name": "project", "description": "Read, set or clear the project this conversation works for, and list the projects there are. Its guide (what its own repository declares: AGENTS.md, NORTE.md and what NORTE.md links) is then given to each turn at one revision, to your own subagents too where the harness can, and each result says whether that guide is still current.", "annotations": writes,
          "inputSchema": obj(json!({
              "set": { "type": "string", "description": "Work for this one, by id or alias, from the next turn on." },
              "clear": { "type": "boolean", "description": "Work for none." } }), &[]) },
        { "name": "project_index", "description": "What was asked and ruled about each project you are asked about, from the core's own record: who asked, what, the verdict's first line, the guide's revision, what is open, and what was handled in the main conversation. With `project`, its latest rulings one by one.", "annotations": reads,
          "inputSchema": obj(json!({ "project": { "type": "string" } }), &[]) },
        { "name": "dossier", "description": "The dossier of a project: the people's words and the rulings, kept by the core, and the notes of whoever rules, which you keep up. Without `notes` it is read (`of`: the one another conversation keeps, by its name, read only). With `notes` they replace yours whole: give the `revision` you read (0 if there were none). Keep there the standing instructions, the human's decisions as they said them, your own corrections, causes and round, what is open and with whom, and pointers to where the state is; close what is over.", "annotations": writes,
          "inputSchema": obj(json!({
              "project": { "type": "string", "description": "By id or alias; without it, the one this turn works for." },
              "of": { "type": "string" },
              "notes": { "type": "string" },
              "revision": { "type": "integer", "minimum": 0 } }), &[]) },
        { "name": "project_tell", "description": "Pass what this turn serves to the project's own conversation: the person's words go literally and as theirs, and the answer comes back here as a message for you to give them. Use it when somebody writes here about one project. What they wrote in private is not passed on: it comes back to you in the next turn with the project's guide, to be answered here.", "annotations": writes,
          "inputSchema": obj(json!({
              "project": { "type": "string" },
              "note": { "type": "string", "description": "Your own words beside theirs, marked as yours; needed when no person wrote in this turn." } }), &["project"]) },
        { "name": "project_place", "description": "Say where a project is worked. `here`: in this main conversation; what waits in the project's own comes here at once and what runs there once its turn ends (the way out when that conversation does not go on, and before an earlier release takes over). `own`: in its own again, with the history it had. `renew`: a new native session for it, with its dossier.", "annotations": writes,
          "inputSchema": obj(json!({
              "project": { "type": "string", "description": "Without it, every project." },
              "place": { "type": "string", "enum": ["here", "own", "renew"] } }), &["place"]) },
        { "name": "create_topic", "description": "Create a topic on this conversation's surface (a Telegram forum topic in its chat), owned by the new core from its first moment. No human message is needed. The reply names the creation; how it ended (the new topic's thread, a refusal, or an unknown outcome) comes back to this conversation as a message of the core. Provisioning its entry is a separate host step.", "annotations": writes,
          "inputSchema": obj(json!({ "name": { "type": "string", "maxLength": 128 } }), &["name"]) },
        { "name": "status", "description": "Check that this session's adapter is reachable.", "annotations": reads,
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
