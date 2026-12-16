//! # ACP-family adapter of the Daimon core contract (core-spec A.3, M3)
//!
//! One adapter for the harnesses that speak the Agent Client Protocol v1
//! over standard input and output: Qwen Code (`qwen --acp`), Goose
//! (`goose acp`), Antigravity (`agy acp`), Muse (`muse acp`) and `MiniMax
//! Code` (`mcode acp`). The profile names the agent; the command is the
//! adapter's configuration (`--native`, `--native-arg`). `session/new` or
//! `session/load` opens, `session/prompt` submits after the core's commit,
//! `session/cancel` interrupts, and the controller tools are a per-session
//! MCP server. ACP has no instruction channel, so the standing identity
//! leads the first prompt of each native session. Only `MiniMax Code` steers
//! (its `mcode/session/steer` extension); no ACP agent has a native goal.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use daimon_adapter_kit::{Backend, End, Journal, Kit, Msg, Native, OpenReq, Proc, SteerAnswer};
use daimon_core::contract::{Capabilities, InterruptSupport};
use daimon_core::ids::AttemptId;
use daimon_core::model::{EarlyStop, Spend};
use serde_json::{Value, json};

const START: Duration = Duration::from_secs(60);
const AGENTS: [&str; 5] = ["qwen", "goose", "antigravity", "muse", "minimax"];

#[derive(Default)]
struct Acp {
    proc: Option<Proc>,
    session: String,
    workspace: PathBuf,
    mcp: Vec<String>,
    can_load: bool,
    steer_method: Option<&'static str>,
    prompt: Option<(String, String)>,
    pending_steer: HashMap<String, AttemptId>,
    seq: u64,
    message: String,
    message_id: Option<String>,
    started: bool,
    history: Vec<String>,
    user_count: u64,
}

fn quota(error: &Value) -> Option<End> {
    let e = error.to_string().to_lowercase();
    if [
        "quota",
        "rate limit",
        "rate_limit",
        "429",
        "usage limit",
        "token plan",
        "insufficient balance",
        "billing",
        "credit",
    ]
    .iter()
    .any(|k| e.contains(k))
    {
        Some(End::Quota {
            reset: None,
            worked: false,
        })
    } else if ["overload", "busy", "503", "529"]
        .iter()
        .any(|k| e.contains(k))
    {
        Some(End::Busy)
    } else {
        None
    }
}

impl Acp {
    fn next(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}{}", self.seq)
    }

    fn send(&mut self, v: &Value) -> bool {
        self.proc.as_mut().is_some_and(|p| p.send(v))
    }

    /// A request answered synchronously; notifications of the same process
    /// that arrive meanwhile (a session/load replay) go to `replay`.
    fn call(
        &mut self,
        kit: &mut Kit,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Value, Value> {
        let id = self.next("o");
        if !self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })) {
            return Err(json!({ "message": "the agent does not read" }));
        }
        let generation = self.proc.as_ref().map_or(0, |p| p.generation);
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let got = kit.wait_msg(left, |m| matches!(m, Msg::Native { generation: g, .. } | Msg::NativeExit { generation: g } if *g == generation));
            match got {
                Some(Msg::Native { value, .. }) => {
                    if value["id"] == json!(id) && value.get("method").is_none() {
                        return value
                            .get("error")
                            .map_or_else(|| Ok(value["result"].clone()), |e| Err(e.clone()));
                    }
                    if value["method"] == "session/update" {
                        let u = &value["params"]["update"];
                        if u["sessionUpdate"] == "user_message_chunk" {
                            self.history.push(
                                u["content"]["text"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_string(),
                            );
                        }
                    } else if value.get("id").is_some() && value.get("method").is_some() {
                        self.answer_request(&value);
                    }
                }
                Some(_) => return Err(json!({ "message": "the agent exited" })),
                None => return Err(json!({ "message": format!("no answer to {method}") })),
            }
        }
    }

    fn answer_request(&mut self, v: &Value) {
        let reply = if v["method"] == "session/request_permission" {
            let options = v["params"]["options"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let pick = options
                .iter()
                .find(|o| o["kind"] == "allow_once")
                .or_else(|| {
                    options
                        .iter()
                        .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with("allow")))
                });
            match pick {
                Some(o) => {
                    json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "outcome": { "outcome": "selected", "optionId": o["optionId"] } } })
                }
                None => {
                    json!({ "jsonrpc": "2.0", "id": v["id"], "result": { "outcome": { "outcome": "cancelled" } } })
                }
            }
        } else {
            json!({ "jsonrpc": "2.0", "id": v["id"], "error": { "code": -32601, "message": "client operation unavailable" } })
        };
        self.send(&reply);
    }

    fn servers(&self) -> Value {
        json!([{ "name": "daimon", "command": self.mcp[0], "args": &self.mcp[1..], "env": [] }])
    }

    fn start(&mut self, kit: &mut Kit, cwd: &Path) -> Result<(), String> {
        let p = kit.spawn(&[], cwd)?;
        self.proc = Some(p);
        let init = self
            .call(kit, "initialize", &json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false } }), START)
            .map_err(|e| format!("initialize: {e}"))?;
        if init["protocolVersion"] != 1 {
            return Err("ACP v1 required".into());
        }
        self.can_load = init["agentCapabilities"]["loadSession"] == true;
        Ok(())
    }

    fn load(&mut self, kit: &mut Kit, cwd: &str, timeout: Duration) -> Result<(), Value> {
        self.history.clear();
        let params = json!({ "sessionId": self.session, "cwd": cwd, "mcpServers": self.servers() });
        let r = self.call(kit, "session/load", &params, timeout).map(|_| ());
        self.user_count = self.history.len() as u64;
        r
    }
}

impl Backend for Acp {
    fn harness(&self) -> &'static str {
        "acp"
    }

    fn capabilities(&self, profile: &str) -> Option<Capabilities> {
        AGENTS.contains(&profile).then(|| Capabilities {
            resume: true,
            steer: profile == "minimax",
            interrupt: Some(InterruptSupport::Native),
            acceptance_receipt: true,
            work_receipt: true,
            controller_tools: true,
            ..Capabilities::default()
        })
    }

    fn identity_in_prompt(&self) -> bool {
        true
    }

    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        self.steer_method = (kit.args.profile == "minimax").then_some("mcode/session/steer");
        self.workspace = PathBuf::from(&req.workspace);
        self.mcp.clone_from(&req.mcp);
        let ws = self.workspace.clone();
        self.start(kit, &ws)?;
        if let Some(id) = &req.native {
            if !self.can_load {
                return Err("the agent cannot load a session".into());
            }
            self.session.clone_from(id);
            self.load(kit, &req.workspace, START)
                .map_err(|e| format!("session/load: {e}"))?;
        } else {
            let r = self
                .call(
                    kit,
                    "session/new",
                    &json!({ "cwd": req.workspace, "mcpServers": self.servers() }),
                    START,
                )
                .map_err(|e| format!("session/new: {e}"))?;
            self.session = r["sessionId"]
                .as_str()
                .ok_or("session/new returned no session")?
                .to_string();
        }
        Ok(self.session.clone())
    }

    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        if self.proc.as_mut().is_some_and(Proc::alive) {
            return Ok(());
        }
        let ws = self.workspace.clone();
        self.start(kit, &ws)?;
        self.load(kit, &ws.display().to_string(), START)
            .map_err(|e| e.to_string())
    }

    fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        self.user_count += 1;
        let id = self.next("p");
        self.prompt = Some((id.clone(), text.to_string()));
        self.message.clear();
        self.message_id = None;
        self.started = false;
        let v = json!({ "jsonrpc": "2.0", "id": id, "method": "session/prompt",
                        "params": { "sessionId": self.session, "prompt": [{ "type": "text", "text": text }] } });
        if self.send(&v) {
            Ok(())
        } else {
            Err("the agent does not read".into())
        }
    }

    fn answers_steers(&self) -> bool {
        true
    }

    fn steer_attempt(
        &mut self,
        _kit: &mut Kit,
        attempt: &AttemptId,
        text: &str,
    ) -> Result<(), String> {
        let Some(method) = self.steer_method else {
            return Err("no steer".into());
        };
        self.user_count += 1;
        let id = self.next("s");
        self.pending_steer.insert(id.clone(), attempt.clone());
        let v = json!({ "jsonrpc": "2.0", "id": id, "method": method,
                        "params": { "sessionId": self.session, "text": text, "clientRequestId": id } });
        if self.send(&v) {
            Ok(())
        } else {
            Err("the agent does not read".into())
        }
    }

    fn interrupt(&mut self, _kit: &mut Kit) {
        let v = json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": self.session } });
        self.send(&v);
    }

    fn translate(&mut self, _kit: &mut Kit, generation: u64, v: Value) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        if v.get("method").is_some() && v.get("id").is_some() {
            self.answer_request(&v);
            return out;
        }
        if v["method"] == "session/update" {
            let u = &v["params"]["update"];
            let Some((_, prompt)) = self.prompt.clone() else {
                return out;
            };
            let kind = u["sessionUpdate"].as_str().unwrap_or_default();
            if !self.started
                && !matches!(
                    kind,
                    "available_commands_update"
                        | "current_mode_update"
                        | "session_info_update"
                        | "usage_update"
                )
            {
                // The agent is working on our prompt: it reached the model.
                self.started = true;
                out.push(Native::Prompted(prompt));
            }
            match kind {
                "agent_message_chunk" => {
                    let id = u["messageId"].as_str().map(str::to_string);
                    if self.message_id.is_some()
                        && id.is_some()
                        && id != self.message_id
                        && !self.message.trim().is_empty()
                    {
                        out.push(Native::Part(std::mem::take(&mut self.message)));
                    }
                    self.message_id = id;
                    self.message
                        .push_str(u["content"]["text"].as_str().unwrap_or_default());
                    out.push(Native::Text(self.message.clone()));
                }
                "tool_call" | "tool_call_update" => {
                    // A tool call closes the message written before it.
                    if kind == "tool_call" && !self.message.trim().is_empty() {
                        out.push(Native::Part(std::mem::take(&mut self.message)));
                    }
                    out.push(Native::Work(Spend {
                        tokens: 0,
                        seconds: 0,
                    }));
                    let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
                    if kind == "tool_call" {
                        // ACP can refuse a tool only where the agent asks for
                        // permission, and without a reason: the agent reads
                        // it as the person's own refusal.
                        out.push(Native::Unrefused);
                    }
                    out.push(
                        if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                            Native::ToolEnd(id)
                        } else {
                            Native::ToolStart(id)
                        },
                    );
                }
                "agent_thought_chunk" | "plan" => out.push(Native::Busy),
                "user_message_chunk" => out.push(Native::Prompted(
                    u["content"]["text"].as_str().unwrap_or_default().into(),
                )),
                _ => {}
            }
            return out;
        }
        let id = v["id"].as_str().unwrap_or_default().to_string();
        if let Some(attempt) = self.pending_steer.remove(&id) {
            out.push(Native::SteerAck {
                attempt,
                answer: if v.get("error").is_none() {
                    SteerAnswer::Joined
                } else {
                    SteerAnswer::Declined
                },
            });
            return out;
        }
        if self.prompt.as_ref().is_some_and(|(p, _)| *p == id) {
            let (_, prompt) = self.prompt.take().unwrap_or_default();
            if !self.started {
                out.push(Native::Prompted(prompt));
            }
            if let Some(e) = v.get("error") {
                out.push(Native::Ended(
                    // Refused: the kit reports it before work only when no text or
                    // tool came first, uncertain otherwise.
                    quota(e).unwrap_or(End::Unavailable),
                ));
                return out;
            }
            if !self.message.trim().is_empty() {
                out.push(Native::Part(std::mem::take(&mut self.message)));
            }
            out.push(Native::Ended(match v["result"]["stopReason"].as_str() {
                Some("cancelled") => End::Interrupted,
                Some("end_turn") => End::Completed,
                // The answer was cut at the source, never a whole one (#1637).
                // Only the two limits leave something to continue.
                Some(reason) => End::Incomplete(EarlyStop {
                    reason: reason.into(),
                    can_continue: matches!(reason, "max_tokens" | "max_turn_requests"),
                    ..EarlyStop::default()
                }),
                None => End::Failed("no stop reason".into()),
            }));
        }
        out
    }

    fn exited(&mut self, _kit: &mut Kit, generation: u64) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_some_and(|p| p.generation == generation)
        {
            self.proc = None;
            return vec![Native::Gone];
        }
        Vec::new()
    }

    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        if !PathBuf::from(workspace).is_dir() {
            return Err(format!("{workspace} is not a directory"));
        }
        if !self.can_load {
            return Err("the agent cannot load its session in another workspace".into());
        }
        match self.load(kit, workspace, Duration::from_millis(1_500)) {
            Ok(()) => {
                self.workspace = PathBuf::from(workspace);
                Ok(())
            }
            Err(e)
                if e["message"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("no answer")) =>
            {
                Err("silent".into())
            }
            Err(e) => Err(e.to_string()),
        }
    }

    fn history(&mut self, _kit: &mut Kit, _journal: &Journal) -> Vec<(u64, String)> {
        // The replay of the latest session/load, in order.
        self.history
            .iter()
            .enumerate()
            .map(|(n, h)| (n as u64, h.clone()))
            .collect()
    }

    fn anchor(&mut self, _kit: &mut Kit) -> Option<u64> {
        Some(self.user_count)
    }

    fn client_gone(&mut self, _kit: &mut Kit) -> bool {
        if let Some(p) = self.proc.as_mut() {
            p.close_input();
        }
        true
    }

    fn shutdown(&mut self, _kit: &mut Kit) {
        if let Some(mut p) = self.proc.take() {
            p.finish(1_000);
        }
    }

    fn kill(&mut self, _kit: &mut Kit) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
        }
    }
}

fn main() {
    std::process::exit(daimon_adapter_kit::main_with(Acp::default()));
}

#[cfg(test)]
mod tests {
    use daimon_adapter_kit::Backend as _;

    /// Steer is declared only where the agent has a native steer with its
    /// own receipt (`MiniMax` Code's `mcode/session/steer`, acknowledged by
    /// its answer). No profile emulates it by interrupting and submitting
    /// again (cross-check a6): that could repeat work already exposed.
    #[test]
    fn steer_only_where_the_agent_steers_natively() {
        let acp = super::Acp::default();
        for profile in super::AGENTS {
            let caps = acp.capabilities(profile);
            assert_eq!(
                caps.map(|c| c.steer),
                Some(profile == "minimax"),
                "{profile}"
            );
        }
    }
}
