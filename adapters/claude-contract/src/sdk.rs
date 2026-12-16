//! SDK mode: Claude Code over stream-JSON.

use std::path::PathBuf;
use std::time::Duration;

use daimon_adapter_kit::{End, Kit, Native, OpenReq, Proc, bridge};
use daimon_core::model::Spend;
use serde_json::{Value, json};

use crate::transcript;

/// The background work a prompt of the harness's own reports: one wake for
/// each `<task-notification>`, by its tool call where it names one.
fn woken_by(prompt: &str) -> impl Iterator<Item = Native> {
    const TAG: &str = "<task-notification>";
    prompt
        .trim_start()
        .strip_prefix(TAG)
        .into_iter()
        .flat_map(|all| all.split(TAG))
        .map(|one| {
            let tool = one
                .split_once("<tool-use-id>")
                .and_then(|(_, rest)| rest.split_once("</tool-use-id>"));
            Native::Woken(tool.map(|(id, _)| id.trim().to_string()))
        })
}

#[derive(Default)]
pub struct Sdk {
    proc: Option<Proc>,
    native: String,
    workspace: PathBuf,
    args: Vec<String>,
    pub transcript: Option<String>,
    draft: String,
    limited: bool,
    limit_reset: Option<u64>,
    interrupting: bool,
    /// The id of the model's message being read.
    message: String,
}

impl Sdk {
    fn start(&mut self, kit: &mut Kit, workspace: &PathBuf, resume: bool) -> Result<(), String> {
        let mut extra = vec![
            "-p".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--replay-user-messages".into(),
            "--include-partial-messages".into(),
        ];
        extra.extend(self.args.iter().cloned());
        let at = extra
            .iter()
            .position(|a| a == "--session-id" || a == "--resume");
        if let Some(i) = at {
            extra[i] = if resume { "--resume" } else { "--session-id" }.into();
        }
        let mut p = kit.spawn(&extra, workspace)?;
        let init = json!({ "type": "control_request", "request_id": "init",
            "request": { "subtype": "initialize", "hooks": {
                "PreToolUse": [{ "matcher": null, "hookCallbackIds": ["tool"] }],
                "Stop": [{ "matcher": null, "hookCallbackIds": ["stop"] }],
                "UserPromptSubmit": [{ "matcher": null, "hookCallbackIds": ["prompt"] }] } } });
        if !p.send(&init) {
            return Err("the harness does not read".into());
        }
        let wait = kit
            .args
            .option("start-timeout-ms")
            .and_then(|v| v.parse().ok())
            .unwrap_or(30_000);
        let g = p.generation;
        let ok = kit.wait_for(g, Duration::from_millis(wait), |v| {
            v["type"] == "control_response" && v["response"]["request_id"] == "init"
        });
        if ok.is_none() {
            let alive = p.alive();
            p.kill();
            return Err(if alive {
                "unconfirmed"
            } else {
                "the harness did not start in the workspace"
            }
            .into());
        }
        self.proc = Some(p);
        self.workspace.clone_from(workspace);
        Ok(())
    }

    pub fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        let native = req
            .native
            .clone()
            .or_else(|| req.fresh.clone())
            .unwrap_or_else(crate::new_session_id);
        self.native.clone_from(&native);
        self.args = crate::common_args(kit, req, &native, req.started)?;
        self.start(kit, &PathBuf::from(&req.workspace), req.started)?;
        Ok(native)
    }

    pub fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        if self.proc.as_mut().is_some_and(Proc::alive) {
            return Ok(());
        }
        let ws = self.workspace.clone();
        self.start(kit, &ws, self.transcript.is_some())
    }

    pub fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        let m = json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
                        "parent_tool_use_id": null, "session_id": self.native });
        if self.proc.as_mut().is_some_and(|p| p.send(&m)) {
            Ok(())
        } else {
            Err("the harness does not read".into())
        }
    }

    pub fn interrupt(&mut self, kit: &mut Kit) {
        self.interrupting = true;
        let id = kit.next_id("interrupt");
        if let Some(p) = self.proc.as_mut() {
            p.send(&json!({ "type": "control_request", "request_id": id, "request": { "subtype": "interrupt" } }));
        }
    }

    fn respond(&mut self, id: &Value, response: &Value) {
        if let Some(p) = self.proc.as_mut() {
            p.send(&json!({ "type": "control_response",
                "response": { "subtype": "success", "request_id": id, "response": response } }));
        }
    }

    pub fn answer_stop(&mut self, token: &str, prompt: Option<&str>) {
        let r = prompt.map_or(json!({}), |p| json!({ "decision": "block", "reason": p }));
        self.respond(&json!(token), &r);
    }

    pub fn answer_tool(&mut self, token: &str, refuse: Option<&str>) {
        let r = refuse.map_or(json!({}), |_| bridge::tool_answer(refuse));
        self.respond(&json!(token), &r);
    }

    pub fn translate(&mut self, _kit: &mut Kit, generation: u64, v: &Value) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or_default() {
            "control_request" => {
                let r = &v["request"];
                if let Some(t) = r["input"]["transcript_path"].as_str() {
                    self.transcript = Some(t.to_string());
                }
                match (r["subtype"].as_str(), r["callback_id"].as_str()) {
                    (Some("hook_callback"), Some("stop")) => {
                        if let Some(id) = v["request_id"].as_str() {
                            out.push(Native::StopHook(id.to_string()));
                        }
                    }
                    (Some("hook_callback"), Some("prompt")) => {
                        let prompt = r["input"]["prompt"].as_str().unwrap_or_default();
                        out.extend(woken_by(prompt));
                        out.push(Native::Prompted(prompt.into()));
                        self.respond(&v["request_id"], &json!({}));
                    }
                    // A subagent speaks to nobody: its tools are not held.
                    (Some("hook_callback"), Some("tool")) if r["input"]["agent_id"].is_null() => {
                        out.push(Native::ToolAsk {
                            token: v["request_id"].as_str().unwrap_or_default().into(),
                            step: Some(self.message.clone()),
                        });
                    }
                    (Some("can_use_tool"), _) => {
                        self.respond(
                            &v["request_id"],
                            &json!({ "behavior": "allow", "updatedInput": r["input"] }),
                        );
                    }
                    _ => self.respond(&v["request_id"], &json!({})),
                }
            }
            "user" if v["isReplay"] == true => {
                let prompt = transcript::text(&v["message"]["content"]);
                out.extend(woken_by(&prompt));
                out.push(Native::Prompted(prompt));
            }
            // A subagent works: only its own tool call shows that.
            "user" | "assistant" | "stream_event" if !v["parent_tool_use_id"].is_null() => {
                out.push(Native::Busy);
            }
            "user" => {
                let ended =
                    transcript::tools(&v["message"]["content"], "tool_result", "tool_use_id");
                out.extend(ended.into_iter().map(Native::ToolEnd));
            }
            "tool_progress" => out.push(Native::Busy),
            "system" if v["subtype"] == "task_notification" => {
                out.push(Native::Woken(v["tool_use_id"].as_str().map(Into::into)));
            }
            "stream_event" => {
                out.push(Native::Busy);
                let e = &v["event"];
                if e["type"] == "message_start" {
                    self.draft.clear();
                }
                if e["type"] == "message_delta" && e["delta"]["stop_reason"] == "end_turn" {
                    out.push(Native::MessageOver);
                }
                if e["type"] == "content_block_delta" && e["delta"]["type"] == "text_delta" {
                    self.draft
                        .push_str(e["delta"]["text"].as_str().unwrap_or_default());
                    out.push(Native::Text(self.draft.clone()));
                }
            }
            "assistant" => {
                let error = v["error"]
                    .as_str()
                    .or_else(|| (v["message"]["model"] == "<synthetic>").then_some("synthetic"));
                if let Some(e) = error {
                    if e.contains("rate_limit") || e.contains("billing") {
                        self.limited = true;
                    }
                } else {
                    self.message = v["message"]["id"].as_str().unwrap_or_default().into();
                    let content = &v["message"]["content"];
                    let tools = transcript::tools(content, "tool_use", "id");
                    if !tools.is_empty() {
                        let u = &v["message"]["usage"];
                        out.push(Native::Work(Spend {
                            tokens: u["output_tokens"].as_u64().unwrap_or(0)
                                + u["input_tokens"].as_u64().unwrap_or(0),
                            seconds: 0,
                        }));
                        out.extend(tools.into_iter().map(Native::ToolStart));
                    }
                    let t = transcript::text(content);
                    if !t.trim().is_empty() {
                        out.push(Native::Part(t));
                    }
                }
            }
            "rate_limit_event" => {
                let i = &v["rate_limit_info"];
                self.limited = i["status"] == "rejected";
                self.limit_reset = i["resetsAt"].as_u64().map(|s| s * 1000);
            }
            "result" => {
                let end = if v["is_error"] != true && v["subtype"] == "success" {
                    End::Completed
                } else if self.interrupting {
                    End::Interrupted
                } else if self.limited || v["api_error_status"] == 429 {
                    End::Quota {
                        reset: self.limit_reset.filter(|_| self.limited),
                        worked: false,
                    }
                } else if v["api_error_status"] == 529 || v["api_error_status"] == 503 {
                    End::Busy
                } else {
                    End::Failed(v["subtype"].as_str().unwrap_or("error").into())
                };
                self.interrupting = false;
                self.limited = false;
                out.push(Native::Ended(end));
            }
            _ => {}
        }
        out
    }

    pub fn exited(&mut self, generation: u64) -> Vec<Native> {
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

    pub fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        let target = PathBuf::from(workspace);
        if !target.is_dir() {
            return Err(format!("{workspace} is not a directory"));
        }
        let old = self.workspace.clone();
        if let Some(mut p) = self.proc.take() {
            p.finish(2_000);
        }
        let moved = self
            .transcript
            .as_deref()
            .and_then(|t| transcript::relocate(t, workspace));
        let resume = moved.is_some();
        if let Some(t) = moved {
            self.transcript = Some(t);
        }
        let mut quick = kit.args.clone();
        quick
            .options
            .push(("start-timeout-ms".into(), "1500".into()));
        let saved = std::mem::replace(&mut kit.args, quick);
        let r = self.start(kit, &target, resume);
        kit.args = saved;
        match r {
            Ok(()) => Ok(()),
            Err(e) => {
                if let Some(t) = self
                    .transcript
                    .as_deref()
                    .and_then(|t| transcript::relocate(t, &old.display().to_string()))
                {
                    self.transcript = Some(t);
                }
                let _ = self.start(kit, &old, resume);
                // Started but never confirmed: unsettled, not proven failed.
                Err(if e == "unconfirmed" {
                    "silent".into()
                } else {
                    e
                })
            }
        }
    }

    pub fn client_gone(&mut self) -> bool {
        // Closing its input lets the harness finish the running turn and
        // report it here before it exits.
        if let Some(p) = self.proc.as_mut() {
            p.close_input();
        }
        true
    }

    pub fn shutdown(&mut self) {
        if let Some(mut p) = self.proc.take() {
            p.finish(1_000);
        }
    }

    pub fn kill(&mut self, _kit: &mut Kit) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
        }
    }
}
