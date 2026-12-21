//! SDK mode: Claude Code over stream-JSON.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use daimon_adapter_kit::{End, Kit, Native, OpenReq, Picture, Proc, SteerAnswer, bridge};
use daimon_core::ids::{AttemptId, ConversationId};
use daimon_core::model::Spend;
use serde_json::{Value, json};

use crate::pool::{Pool, Refusal, Session};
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

/// Claude Code's list of background tasks: each one's id, and how it is
/// described (its description and kind).
fn background_tasks(tasks: &Value) -> Vec<(String, String)> {
    let Some(tasks) = tasks.as_array() else {
        return Vec::new();
    };
    tasks
        .iter()
        .enumerate()
        .map(|(n, t)| {
            let id = t["task_id"]
                .as_str()
                .map_or_else(|| format!("#{n}"), Into::into);
            let what = t["description"].as_str().filter(|d| !d.trim().is_empty());
            let described = match (what, t["task_type"].as_str()) {
                (Some(d), Some(kind)) => format!("{} ({kind})", d.trim()),
                (Some(d), None) => d.trim().to_string(),
                (None, Some(kind)) => format!("{kind} {id}"),
                (None, None) => id.clone(),
            };
            (id, described)
        })
        .collect()
}

#[derive(Default)]
pub struct Sdk {
    proc: Option<Proc>,
    native: String,
    workspace: PathBuf,
    args: Vec<String>,
    /// What the MCP servers of each start are made from: the controller's
    /// command line and the conversation.
    mcp: Option<(Vec<String>, ConversationId)>,
    transcript: Option<String>,
    draft: String,
    limited: bool,
    limit_reset: Option<u64>,
    interrupting: bool,
    /// The id of the model's message being read.
    message: String,
    /// The identities of the messages written: the latest turn's prompt, its
    /// steers without and with an answer, and everything of the turns before it.
    /// Claude Code gives a message's identity back in its replay and in the
    /// result of the turn that consumed it, so equal texts stay apart.
    prompt: String,
    steers: Vec<(String, AttemptId)>,
    answered: Vec<String>,
    past: VecDeque<String>,
    /// The text blocks of the turn's latest message since its latest tool,
    /// and that message's id: what its end is compared with.
    last: Vec<String>,
    last_id: Value,
    /// Claude cancels queued messages when it is interrupted: it says so as
    /// its first turn starts, before it replays the prompt.
    cancels: bool,
    /// The owner's account pool, and why it last gave no seat.
    pool: Option<Pool>,
    pub refusal: Option<Refusal>,
    /// The native session took a turn: its history must exist.
    started: bool,
    /// Nothing came of the turn's prompt: a seat that refuses it for quota has
    /// done nothing, and another one may run it.
    unserved: bool,
    /// That prompt reached Claude.
    reached: bool,
    /// Work Claude keeps in the background, by task id with how it is
    /// described; it ends with its process.
    background: Vec<(String, String)>,
    /// Claude is in a turn, ours or one its background work woke.
    working: bool,
    /// The pictures of this turn's messages, by the text they go with.
    pictures: HashMap<String, Vec<Value>>,
}

/// The most picture bytes one message carries, as in the old engine. Claude
/// opens any other by the path its text gives.
const MAX_PICTURE_BYTES: u64 = 4 * 1024 * 1024;

/// How many messages of earlier turns are remembered.
const PAST: usize = 256;

impl Sdk {
    fn start(&mut self, kit: &mut Kit, workspace: &PathBuf) -> Result<(), String> {
        self.proc = None; // nothing of the process before it is left
        self.cancels = false;
        self.background.clear();
        self.working = false;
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
        // The Agent SDK profile: the bridge takes the same lines and
        // arguments, plus where the SDK and the Claude executable are.
        let bridged = kit.args.profile == "agent-sdk";
        if bridged {
            let module = kit
                .args
                .option("agent-sdk")
                .ok_or("the agent-sdk profile needs the option agent-sdk (the SDK module)")?;
            let claude = kit
                .args
                .option("claude")
                .ok_or("the agent-sdk profile needs the option claude (the Claude executable)")?;
            extra.splice(
                0..0,
                [
                    "--agent-sdk-module".to_string(),
                    module.to_string(),
                    "--claude-executable".to_string(),
                    claude.to_string(),
                ],
            );
        }
        extra.extend(self.args.iter().cloned());
        // Checked again at each start: a grant or a secret may have changed.
        let (controller, conversation) = self.mcp.as_ref().ok_or("the session is not open")?;
        let offer = crate::mcp_config(kit, controller, conversation, &self.native)?;
        let approved = crate::approved(offer.selected());
        if !approved.is_empty() {
            extra.extend(["--allowedTools".into(), approved.join(",")]);
        }
        let plugins = kit.plugins(&self.native);
        for directory in &plugins.directories {
            extra.extend(["--plugin-dir".into(), directory.display().to_string()]);
        }
        // Nothing of the seat's or the workspace's settings, a conflict with
        // ours on each count: their hooks (a Stop hook of theirs would decide
        // continuations that are the core's, J5/J7), their `apiKeyHelper`
        // and `env` (a route to usage billing instead of the seat's plan),
        // their CLAUDE.md, agents and output styles (words beside the
        // owner's identity), their plugins and MCP servers (the owner's
        // selection). Claude's own skills, agents and tools stay; the owner's
        // plugins come with `--plugin-dir`. The bridge tells the SDK the same.
        if !bridged {
            extra.extend(["--setting-sources".into(), String::new()]);
        }
        let record = transcript::find(&kit.args.env, &self.native)?;
        if self.started || record.is_some() {
            transcript::resume(&mut extra);
        }
        self.transcript = record.or(self.transcript.take());
        // The bridge runs Claude as its child: its end takes Claude with it.
        let mut p = if bridged {
            kit.spawn_tree(&extra, workspace)?
        } else {
            kit.spawn(&extra, workspace)?
        };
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
        if let Some(v) = ok.filter(|v| v["response"]["subtype"] != "success") {
            p.kill();
            return Err(format!(
                "the harness did not initialize: {}",
                v["response"]["error"].as_str().unwrap_or("no reason given")
            ));
        }
        kit.mcp_applied(&offer);
        kit.plugins_applied(&plugins);
        self.proc = Some(p);
        self.workspace.clone_from(workspace);
        Ok(())
    }

    pub fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        let native = req
            .native
            .clone()
            .or_else(|| req.fresh.clone())
            .unwrap_or_else(crate::new_id);
        self.native.clone_from(&native);
        self.args = crate::common_args(kit, req, &native)?;
        for (name, value) in crate::BILLED_ELSEWHERE {
            kit.args.env.retain(|(k, _)| k != name);
            kit.args.env.push((name.into(), value.into()));
        }
        self.started = req.started;
        self.mcp = Some((req.mcp.clone(), req.conversation.clone()));
        self.pool = Pool::configured(&mut kit.args, &native)?;
        if self.pool.is_some() {
            // Claude starts with the turn that needs it: a session opens
            // also while no seat has quota.
            self.workspace = PathBuf::from(&req.workspace);
            return Ok(native);
        }
        self.start(kit, &PathBuf::from(&req.workspace))?;
        Ok(native)
    }

    /// Takes the session's seat for a turn, where the owner gave a pool.
    /// Claude ends if it runs on another one; says whether the seat is new to
    /// this worker.
    fn sit(&mut self, kit: &mut Kit) -> Result<bool, String> {
        self.refusal = None;
        let idle = self.idle();
        let Some(pool) = self.pool.as_mut() else {
            return Ok(false);
        };
        let session = Session {
            native: &self.native,
            workspace: &self.workspace,
            started: self.started,
            idle,
            human: kit.from_person,
        };
        match pool.take(&mut kit.args, &session) {
            Ok((moved, transcript)) => {
                if moved {
                    self.proc = None;
                }
                self.transcript = transcript;
                Ok(moved)
            }
            Err(refusal) => {
                self.refusal = Some(refusal);
                Err("no Claude seat".into())
            }
        }
    }

    /// Claude does nothing that would end with it: no work in the background
    /// and no turn of its own.
    fn idle(&self) -> bool {
        self.proc.is_none() || (self.background.is_empty() && !self.working)
    }

    /// A frame about Claude's background tasks: a new list of them, or one
    /// task's notification (it wakes the session, and the task is over
    /// whether or not a new list follows).
    fn background_frame(&mut self, v: &Value) -> Vec<Native> {
        let mut out = Vec::new();
        if v["subtype"] == "background_tasks_changed" {
            self.background = background_tasks(&v["tasks"]);
            out.push(Native::Background(self.tasks()));
            return out;
        }
        out.push(Native::Woken(v["tool_use_id"].as_str().map(Into::into)));
        let id = v["task_id"].as_str().unwrap_or_default();
        let before = self.background.len();
        self.background.retain(|(task, _)| task != id);
        if self.background.len() != before {
            out.push(Native::Background(self.tasks()));
        }
        out
    }

    /// The background tasks, as the core is told of them.
    fn tasks(&self) -> Vec<String> {
        self.background.iter().map(|(_, d)| d.clone()).collect()
    }

    /// The model answers: the turn's prompt is served.
    fn works(&mut self) {
        self.unserved = false;
        self.working = true;
    }

    /// Claude runs on another seat, in the same native session, for a prompt
    /// that the one before refused. False when nothing told the pool that this
    /// one is out. A continuation goes where the session has a seat now.
    pub fn elsewhere(&mut self, kit: &mut Kit) -> Result<bool, String> {
        let moved = self.sit(kit)?;
        self.revive_here(kit)?;
        Ok(moved)
    }

    pub fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        self.sit(kit)?;
        self.follow_model(kit);
        self.revive_here(kit)
    }

    /// Claude starts again on the same session for a newer model, once it does
    /// nothing that would end with it.
    fn follow_model(&mut self, kit: &Kit) {
        let model = self.args.iter().position(|a| a == "--model");
        if self.idle()
            && let Some(given) = model.and_then(|at| self.args.get_mut(at + 1))
            && let Some(now) = kit.args.option("model").filter(|now| *given != **now)
        {
            *given = now.into();
            self.proc = None;
        }
    }

    fn revive_here(&mut self, kit: &mut Kit) -> Result<(), String> {
        if self.proc.as_mut().is_some_and(Proc::alive) {
            return Ok(());
        }
        let ws = self.workspace.clone();
        self.start(kit, &ws)
    }

    /// Reads the pictures that go with a message, while they fit.
    pub fn show(&mut self, text: &str, pictures: &[Picture], steer: bool) -> Result<(), String> {
        if !steer {
            self.pictures.clear();
        }
        let mut left = MAX_PICTURE_BYTES;
        let mut blocks = Vec::new();
        for p in pictures {
            let Some(data) = p.read(left)? else { continue };
            left -= data.len() as u64;
            blocks.push(json!({ "type": "image", "source": { "type": "base64",
                "media_type": p.media_type, "data": STANDARD.encode(data) } }));
        }
        if !blocks.is_empty() {
            self.pictures.insert(text.into(), blocks);
        }
        Ok(())
    }

    pub fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        self.interrupting = false;
        self.last.clear();
        self.past.extend(self.steers.drain(..).map(|(id, _)| id));
        self.past.extend(self.answered.drain(..));
        self.past.push_back(std::mem::take(&mut self.prompt));
        while self.past.len() > PAST {
            self.past.pop_front();
        }
        self.prompt = self.write(text)?;
        self.unserved = true;
        self.reached = false;
        Ok(())
    }

    pub fn steer(&mut self, attempt: &AttemptId, text: &str) -> Result<(), String> {
        if self.interrupting {
            // It would run after the Stop, as a turn of its own.
            return Err("the turn is being stopped".into());
        }
        if !self.cancels {
            // In Claude's queue no Stop could take it back.
            return Err("Claude does not cancel queued messages".into());
        }
        let id = self.write(text)?;
        self.steers.push((id, attempt.clone()));
        self.unserved = false; // the prompt alone is no longer the turn
        Ok(())
    }

    /// The message with this identity reached the model (`ran`) or is proven
    /// never to have run. Each counts once.
    fn settled(&mut self, id: &str, ran: bool) -> Option<Native> {
        self.started |= ran;
        if id == self.prompt {
            self.reached |= ran;
            return Some(if ran {
                Native::Echoed
            } else {
                Native::NeverRan
            });
        }
        let i = self.steers.iter().position(|(s, _)| s == id)?;
        let (id, attempt) = self.steers.remove(i);
        self.answered.push(id);
        let answer = if ran {
            SteerAnswer::Queued
        } else {
            SteerAnswer::Declined
        };
        Some(Native::SteerAck { attempt, answer })
    }

    /// Writes a user message; its identity.
    fn write(&mut self, text: &str) -> Result<String, String> {
        let id = crate::new_id();
        let mut content = vec![json!({ "type": "text", "text": text })];
        content.extend(self.pictures.get(text).into_iter().flatten().cloned());
        let m = json!({ "type": "user", "uuid": id, "message": { "role": "user", "content": content },
                        "parent_tool_use_id": null, "session_id": self.native });
        if self.proc.as_mut().is_some_and(|p| p.send(&m)) {
            Ok(id)
        } else {
            Err("the harness does not read".into())
        }
    }

    pub fn interrupt(&mut self, kit: &mut Kit) {
        self.interrupting = true;
        let id = kit.next_id("interrupt");
        if let Some(p) = self.proc.as_mut() {
            p.send(
                &json!({ "type": "control_request", "request_id": id, "request": {
                "subtype": "interrupt", "cancel_queued": true } }),
            );
        }
    }

    fn respond(&mut self, id: &Value, response: &Value) {
        if let Some(p) = self.proc.as_mut() {
            p.send(&json!({ "type": "control_response",
                "response": { "subtype": "success", "request_id": id, "response": response } }));
        }
    }

    /// Its seat may be out since the turn began, or the pool cannot say.
    pub fn continues_here(&mut self, kit: &mut Kit) -> bool {
        self.pool.is_none() || self.sit(kit) == Ok(false)
    }

    pub fn answer_stop(&mut self, token: &str, prompt: Option<&str>) {
        if prompt.is_some() {
            self.last.clear(); // the continuation answers for itself
            (self.unserved, self.reached) = (true, true);
        }
        let r = prompt.map_or(json!({}), |p| json!({ "decision": "block", "reason": p }));
        self.respond(&json!(token), &r);
    }

    pub fn answer_tool(&mut self, token: &str, refuse: Option<&str>) {
        let r = refuse.map_or(json!({}), |_| bridge::tool_answer(refuse));
        self.respond(&json!(token), &r);
    }

    pub fn translate(&mut self, generation: u64, v: &Value) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return Vec::new();
        }
        self.frame(v)
    }

    /// A frame of Claude's current process.
    fn frame(&mut self, v: &Value) -> Vec<Native> {
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or_default() {
            "control_request" => {
                let r = &v["request"];
                if let Some(t) = r["input"]["transcript_path"].as_str() {
                    self.transcript = Some(t.to_string());
                }
                match (r["subtype"].as_str(), r["callback_id"].as_str()) {
                    (Some("hook_callback"), Some("stop")) => {
                        out.extend(self.said(&r["input"]["last_assistant_message"]));
                        if let Some(id) = v["request_id"].as_str() {
                            out.push(Native::StopHook(id.to_string()));
                        }
                    }
                    // The prompt hook names no message: its replay is the
                    // evidence, and follows before any answer. It only tells
                    // whose background work woke the session.
                    (Some("hook_callback"), Some("prompt")) => {
                        out.extend(woken_by(r["input"]["prompt"].as_str().unwrap_or_default()));
                        self.respond(&v["request_id"], &json!({}));
                    }
                    // A subagent speaks to nobody: its tools are not held.
                    (Some("hook_callback"), Some("tool")) if r["input"]["agent_id"].is_null() => {
                        out.push(Native::ToolAsk {
                            token: v["request_id"].as_str().unwrap_or_default().into(),
                            step: Some(self.message.clone()),
                        });
                    }
                    // Claude Code's own policy decides; nobody here can
                    // grant more than it does.
                    (Some("can_use_tool"), _) => {
                        self.respond(
                            &v["request_id"],
                            &json!({ "behavior": "deny", "message": "no one can grant this here" }),
                        );
                    }
                    _ => self.respond(&v["request_id"], &json!({})),
                }
            }
            "control_response" => out.extend(self.stopped(&v["response"])),
            "user" if v["isReplay"] == true && v["parent_tool_use_id"].is_null() => {
                out.extend(woken_by(&transcript::text(&v["message"]["content"])));
                out.extend(v["uuid"].as_str().and_then(|id| self.settled(id, true)));
            }
            "system" if v["subtype"] == "init" => {
                // Claude says init as each prompt starts, not only as its
                // process does: the tasks it runs are told as they are. A new
                // process starts with none (`start`), so its first init tells
                // the core that nothing of the old one's work is left; a later
                // one on the same process erases nothing that still runs.
                out.push(Native::Background(self.tasks()));
                let can = v["capabilities"].as_array();
                let can = can.is_some_and(|c| c.iter().any(|x| x == "interrupt_cancel_queued_v1"));
                self.cancels = can;
            }
            // Claude compacted its context (auto or /compact): the core
            // gives the next prompt what the summary lost (#1802).
            "system" if v["subtype"] == "compact_boundary" => out.push(Native::Compacted),
            "system"
                if v["subtype"] == "task_notification"
                    || v["subtype"] == "background_tasks_changed" =>
            {
                out.extend(self.background_frame(v));
            }
            // A subagent works: its frames say nothing else about this
            // turn's answer or end. A message's end is not the turn's.
            "user" | "assistant" | "stream_event" if !v["parent_tool_use_id"].is_null() => {
                self.unserved = false;
                out.push(Native::Busy);
            }
            "user" => {
                let ended =
                    transcript::tools(&v["message"]["content"], "tool_result", "tool_use_id");
                out.extend(ended.into_iter().map(Native::ToolEnd));
            }
            "tool_progress" => out.push(Native::Busy),
            "stream_event" => {
                out.push(Native::Busy);
                let e = &v["event"];
                if e["type"] != "ping" {
                    self.works();
                }
                if e["type"] == "message_start" {
                    self.draft.clear();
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
                    self.works();
                    self.message = v["message"]["id"].as_str().unwrap_or_default().into();
                    let content = &v["message"]["content"];
                    let tools = transcript::tools(content, "tool_use", "id");
                    let ran = !tools.is_empty();
                    if ran {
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
                        let id = &v["message"]["id"];
                        if id.is_null() || *id != self.last_id {
                            self.last.clear(); // another message
                            self.last_id = id.clone();
                        }
                        self.last.push(t.clone());
                        out.push(Native::Part(t));
                    }
                    if ran {
                        self.last.clear(); // what came before it is not the end
                    }
                }
            }
            "rate_limit_event" => {
                let i = &v["rate_limit_info"];
                self.limited = i["status"] == "rejected";
                self.limit_reset = i["resetsAt"].as_u64().map(|s| s * 1000);
                if let Some(pool) = self.pool.as_mut()
                    && pool.read(i)
                {
                    pool.record();
                }
            }
            "result" => {
                self.working = false;
                let ids: Vec<&str> = v["user_message_uuids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .chain([&v["user_message_uuid"]])
                    .filter_map(Value::as_str)
                    .collect();
                if !ids.is_empty() && ids.iter().all(|i| self.past.iter().any(|p| p == i)) {
                    return out; // the late result of an earlier turn
                }
                out.extend(ids.into_iter().filter_map(|id| self.settled(id, true)));
                let end = if v["terminal_reason"] == "hook_stopped" && !self.interrupting {
                    transcript::hook_stopped()
                } else if v["is_error"] != true && v["subtype"] == "success" {
                    End::Completed
                } else if self.interrupting {
                    End::Interrupted
                } else if self.limited || v["api_error_status"] == 429 {
                    let limit = self.limit_reset.filter(|_| self.limited);
                    if self.pool.is_some() && self.unserved && self.reached && self.idle() {
                        self.limited = false;
                        out.push(Native::Refused(quota(limit)));
                        return out;
                    }
                    // The next turn takes a seat: it need not wait for this one's.
                    quota(limit.filter(|_| self.pool.is_none()))
                } else if v["api_error_status"] == 529 || v["api_error_status"] == 503 {
                    End::Busy
                } else {
                    End::Failed(v["subtype"].as_str().unwrap_or("error").into())
                };
                self.interrupting = false;
                self.limited = false;
                self.unserved = false;
                if let Some(pool) = self.pool.as_mut() {
                    pool.record();
                }
                if matches!(end, End::Completed | End::Incomplete(_)) {
                    out.extend(self.said(&v["result"]));
                }
                self.last.clear();
                out.push(Native::Ended(end));
            }
            _ => {}
        }
        out
    }

    /// The turn's final text as its end gives it: part of the answer unless
    /// its last message, or the end of that message, said exactly the same
    /// (`echoes`). The drafts were provisional.
    fn said(&mut self, last: &Value) -> Vec<Native> {
        let mut out = vec![Native::DraftsOver];
        let t = last.as_str().unwrap_or_default();
        let given = (0..self.last.len()).any(|i| echoes(&self.last[i..], t));
        if !given && !t.trim().is_empty() {
            self.last = vec![t.to_string()];
            out.push(Native::Part(t.to_string()));
        }
        out
    }

    /// The answer to an interrupt: the messages it cancelled never ran (no
    /// result follows for them). When the Stop could not be proven, the
    /// bridge terminated Claude first (`terminated`); Claude is terminated
    /// here when it keeps a message, which would run next. What was neither
    /// cancelled nor answered stays unanswered: uncertain.
    fn stopped(&mut self, r: &Value) -> Vec<Native> {
        let (id, answer) = (r["request_id"].as_str(), &r["response"]);
        if r["subtype"] != "success" || !id.is_some_and(|i| i.starts_with("interrupt")) {
            return Vec::new();
        }
        let cancelled = answer["cancelled"].as_array().into_iter().flatten();
        let mut ids: Vec<&str> = cancelled.filter_map(Value::as_str).collect();
        // The steers first: the prompt's end closes the turn.
        ids.sort_by_key(|i| *i == self.prompt);
        let ended = ids.iter().filter_map(|id| self.settled(id, false));
        let mut out: Vec<Native> = ended.collect();
        let mut kept = answer["still_queued"].as_array().into_iter().flatten();
        let keeps = !self.steers.is_empty() || kept.any(|id| *id == self.prompt);
        if answer["terminated"] == true || keeps {
            // Nothing more goes to this process: the next turn starts another.
            self.proc = None;
            out.push(Native::Ended(End::Interrupted));
        }
        out
    }

    pub fn exited(&mut self, generation: u64) -> Vec<Native> {
        let ours = self.proc.as_ref().map(|p| p.generation == generation);
        if ours == Some(true) {
            self.proc = None;
            return self.process_ended();
        }
        Vec::new()
    }

    /// Claude's process ended (the adapter goes on): its background work
    /// ended with it, and the core is told, so no goal waits for a
    /// notification that cannot come.
    fn process_ended(&mut self) -> Vec<Native> {
        self.working = false;
        let mut out = Vec::new();
        if !self.background.is_empty() {
            self.background.clear();
            out.push(Native::Background(Vec::new()));
        }
        out.push(Native::Gone);
        out
    }

    pub fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        let target = PathBuf::from(workspace);
        if !target.is_dir() {
            return Err(format!("{workspace} is not a directory"));
        }
        if self.proc.is_none() {
            self.sit(kit)?;
        }
        let old = self.workspace.clone();
        if let Some(mut p) = self.proc.take() {
            p.finish(2_000);
        }
        let moved = self
            .transcript
            .as_deref()
            .and_then(|t| transcript::relocate(t, workspace));
        if let Some(t) = moved {
            self.transcript = Some(t);
        }
        let mut quick = kit.args.clone();
        quick
            .options
            .push(("start-timeout-ms".into(), "1500".into()));
        let saved = std::mem::replace(&mut kit.args, quick);
        let r = self.start(kit, &target);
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
                let _ = self.start(kit, &old);
                // Started but never confirmed: unsettled, not proven failed.
                Err(if e == "unconfirmed" {
                    "silent".into()
                } else {
                    e
                })
            }
        }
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

/// A refusal for quota, before any work as far as Claude says: the kit knows.
fn quota(reset: Option<u64>) -> End {
    let worked = false;
    End::Quota { reset, worked }
}

/// Whether `text` is these blocks of a message said again. Claude may join
/// them and trim the ends of the whole; any other difference, spaces too,
/// makes it another text.
fn echoes(blocks: &[String], text: &str) -> bool {
    ["", "\n", "\n\n"].iter().any(|between| {
        let own = blocks.join(between);
        own.trim_end() == text.trim_end() || own.trim() == text
    })
}

#[cfg(test)]
mod tests {
    use daimon_adapter_kit::Native;
    use serde_json::json;

    use super::{Sdk, echoes};

    fn background(n: &[Native]) -> Vec<Vec<String>> {
        n.iter()
            .filter_map(|n| match n {
                Native::Background(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    /// Claude Code lists its background tasks: the core is told of each list,
    /// and a task's notification ends that task even before the next list.
    #[test]
    fn background_tasks_are_reported_and_a_notification_ends_its_task() {
        let mut sdk = Sdk::default();
        let listed = sdk.background_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [
                { "task_id": "t1", "task_type": "local_agent", "description": "Review the PR" },
                { "task_id": "t2", "task_type": "local_bash" },
            ],
        }));
        assert_eq!(
            background(&listed),
            vec![vec![
                "Review the PR (local_agent)".to_string(),
                "local_bash t2".to_string()
            ]]
        );
        let woke = sdk.background_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "t1", "tool_use_id": "toolu_1", "status": "completed",
        }));
        assert!(matches!(woke.first(), Some(Native::Woken(Some(t))) if t == "toolu_1"));
        assert_eq!(background(&woke), vec![vec!["local_bash t2".to_string()]]);
        // A notification of a task not listed changes nothing.
        let other = sdk.background_frame(&json!({
            "type": "system", "subtype": "task_notification", "task_id": "t9",
        }));
        assert!(background(&other).is_empty());
        let none = sdk.background_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": [],
        }));
        assert_eq!(background(&none), vec![Vec::<String>::new()]);
    }

    /// Claude's process dies while the adapter lives: its background tasks
    /// died with it, and the core is told before the process is gone.
    #[test]
    fn a_dead_process_leaves_no_background_work() {
        let mut sdk = Sdk::default();
        sdk.background_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{ "task_id": "t1", "description": "agent" }],
        }));
        let out = sdk.process_ended();
        assert_eq!(background(&out), vec![Vec::<String>::new()]);
        assert!(matches!(out.last(), Some(Native::Gone)));
        assert!(sdk.idle());
        // Nothing was pending: only the end.
        assert_eq!(sdk.process_ended().len(), 1);
    }

    /// Claude says `system/init` with every prompt on the same process: it
    /// does not end the tasks that still run (#1801 review r2, point 2). A
    /// new process starts with none.
    #[test]
    fn a_repeated_init_keeps_the_running_tasks() {
        let mut sdk = Sdk::default();
        sdk.background_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{ "task_id": "t1", "task_type": "local_agent", "description": "Review" }],
        }));
        let init = json!({ "type": "system", "subtype": "init", "capabilities": [] });
        assert_eq!(
            background(&sdk.frame(&init)),
            vec![vec!["Review (local_agent)".to_string()]]
        );
        sdk.background.clear(); // as `start` leaves it for a new process
        assert_eq!(background(&sdk.frame(&init)), vec![Vec::<String>::new()]);
    }

    fn echo(blocks: &[&str], text: &str) -> bool {
        let blocks: Vec<String> = blocks.iter().map(|b| (*b).to_string()).collect();
        echoes(&blocks, text)
    }

    #[test]
    fn the_same_text_is_an_echo_however_its_blocks_are_joined() {
        assert!(echo(&["Done."], "Done."));
        assert!(echo(&["\n  Done.\n"], "Done."));
        assert!(echo(&["One", "Two"], "OneTwo"));
        assert!(echo(&["One", "Two"], "One\nTwo"));
        assert!(echo(&["One", "Two"], "One\n\nTwo"));
        assert!(echo(&["Same", "Same"], "Same\n\nSame"));
    }

    #[test]
    fn spaces_that_mean_something_make_another_text() {
        assert!(!echo(&["print(\"a b\")"], "print(\"ab\")"));
        assert!(!echo(&["if x:\n    y()\nz()"], "if x:\n    y()\n    z()"));
        assert!(!echo(&["x()"], "    x()"));
        assert!(!echo(&["Same", "Same"], "Same"));
    }
}
