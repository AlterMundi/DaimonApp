//! # Codex adapter of the Daimon core contract (core-spec A.3, M3)
//!
//! Codex behind the contract: one `codex app-server` per session over
//! standard input and output (JSON-RPC lines). A thread is the native
//! session; `turn/start` submits after the core's commit, `turn/steer`
//! delivers into the running turn, `turn/interrupt` stops it, and
//! `thread/read` is the native history read for late evidence. The
//! controller tools reach Codex as an MCP server in the thread's
//! configuration.
//!
//! Goals: the core's goal is mirrored into the thread's native goal, held
//! `paused` so Codex's own goal runner never starts a turn by itself. When
//! the thread goes idle after a turn, the adapter asks the core
//! (`continuation_request`); a continuation it grants is started here with
//! `turn/start`. A native turn nobody started (the runner, if the goal was
//! activated behind the adapter's back) is interrupted at once and the goal
//! paused again; the model completing or replacing its goal natively
//! becomes the session's controller call.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use daimon_adapter_kit::{Backend, End, Journal, Kit, Native, OpenReq, Proc, SteerAnswer};
use daimon_core::contract::{Capabilities, ControllerOp, GoalView, InterruptSupport, NativeGoal};
use daimon_core::ids::AttemptId;
use daimon_core::model::GoalStatus;
use daimon_core::model::Spend;
use serde_json::{Value, json};

const START: Duration = Duration::from_secs(30);
/// How long a thread held by another Codex process is waited for.
const WRITER_WAIT: Duration = Duration::from_secs(10);
/// Codex's refusal to resume a thread another process holds.
const ACTIVE_WRITER: &str = "already has an active writer";

#[derive(Default)]
struct Codex {
    proc: Option<Proc>,
    thread: String,
    workspace: PathBuf,
    turn: Option<String>,
    pending: HashMap<String, Pending>,
    seq: u64,
    draft: String,
    worked: bool,
    error: Option<Value>,
    held: Vec<(AttemptId, String)>,
    open_req: Option<OpenParams>,
    /// The last `turn/start` has no native turn id yet.
    starting: bool,
    /// The request id of that `turn/start`.
    start_id: String,
    after_turn: bool,
    /// Codex reported the thread idle since its last turn started.
    resting: bool,
    idle: u64,
    mirrored: Option<String>,
    user_items: Option<u64>,
    /// Codex confirmed the goal state last asked for.
    synced: bool,
    /// The core goal revision last mirrored (asked of Codex).
    asked: u64,
    /// A goal write awaits Codex's answer.
    goal_inflight: bool,
    /// A newer goal state waits for that answer.
    goal_dirty: bool,
}

struct OpenParams {
    identity: String,
    mcp: Vec<String>,
}

enum Pending {
    Start(String),
    /// A steer of the running turn (`expectedTurnId`: never of another).
    Steer(AttemptId),
    /// A native goal change (paused mirror or clear) awaiting its answer,
    /// for this thread and core goal revision.
    Goal {
        thread: String,
        revision: u64,
    },
}

fn text_input(text: &str) -> Value {
    json!([{ "type": "text", "text": text, "text_elements": [] }])
}

fn user_text(item: &Value) -> String {
    item["content"]
        .as_array()
        .map(|c| {
            c.iter()
                .filter_map(|x| x["text"].as_str())
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

impl Codex {
    fn flush_held(&mut self, out: &mut Vec<Native>) {
        for (attempt, text) in std::mem::take(&mut self.held) {
            if self.steer_now(&attempt, &text).is_err() {
                out.push(Native::SteerAck {
                    attempt,
                    answer: SteerAnswer::Declined,
                });
            }
        }
    }

    fn steer_now(&mut self, attempt: &AttemptId, text: &str) -> Result<(), String> {
        let turn = self.turn.clone().unwrap_or_default();
        let params =
            json!({ "threadId": self.thread, "expectedTurnId": turn, "input": text_input(text) });
        self.send("turn/steer", &params, Some(Pending::Steer(attempt.clone())))
    }

    fn reopen_req(&self) -> OpenReq {
        let o = self.open_req.as_ref();
        OpenReq {
            session: daimon_core::ids::SessionId::new(""),
            conversation: daimon_core::ids::ConversationId::new(""),
            workspace: self.workspace.display().to_string(),
            identity: o.map(|o| o.identity.clone()).unwrap_or_default(),
            native: Some(self.thread.clone()),
            socket: PathBuf::new(),
            mcp: o.map(|o| o.mcp.clone()).unwrap_or_default(),
            helper: String::new(),
            started: true,
            fresh: None,
        }
    }

    /// The thread's user messages in order (their index is the position).
    fn user_messages(&mut self, kit: &mut Kit) -> Option<Vec<(u64, String)>> {
        let mut p = self.proc.take()?;
        let r = kit.rpc(
            &mut p,
            "thread/read",
            &json!({ "threadId": self.thread, "includeTurns": true }),
            START,
        );
        self.proc = Some(p);
        let r = r.ok()?;
        let turns = r["thread"]["turns"].as_array()?.clone();
        Some(
            turns
                .iter()
                .flat_map(|turn| turn["items"].as_array().cloned().unwrap_or_default())
                .filter(|i| i["type"] == "userMessage")
                .enumerate()
                .map(|(n, i)| (n as u64, user_text(&i)))
                .collect(),
        )
    }

    /// Asks Codex to hold the mirrored goal paused; in effect only once its
    /// answer arrives (`Native::GoalSync`).
    fn pause_native(&mut self) {
        self.write_goal();
    }

    /// Writes the wanted native goal (the mirror held paused, or cleared).
    /// Goal writes go one at a time per thread: while one is in flight the
    /// latest wanted state waits and is written after it, so a late write
    /// can never restore an older goal after a newer one was confirmed.
    fn write_goal(&mut self) {
        self.synced = false;
        if self.goal_inflight {
            self.goal_dirty = true;
            return;
        }
        let pending = Pending::Goal {
            thread: self.thread.clone(),
            revision: self.asked,
        };
        let sent = if let Some(objective) = self.mirrored.clone() {
            let params = json!({ "threadId": self.thread, "objective": objective, "status": "paused", "origin": "user" });
            self.send("thread/goal/set", &params, Some(pending))
        } else {
            self.send(
                "thread/goal/clear",
                &json!({ "threadId": self.thread }),
                Some(pending),
            )
        };
        self.goal_inflight = sent.is_ok();
    }

    /// The thread is at rest after our turn: the point where Codex's runner
    /// would continue; the core decides instead. Codex reports the idle status
    /// and the turn's end in either order (0.177 and later: idle first).
    fn at_rest(&mut self, out: &mut Vec<Native>) {
        if self.resting && std::mem::take(&mut self.after_turn) {
            self.idle += 1;
            out.push(Native::StopHook(format!("idle-{}", self.idle)));
        }
    }

    /// Resumes the thread. The app-server of a worker that died holds it until
    /// it has exited (0.177.4: two seconds with an MCP server): that refusal
    /// is waited out, so it does not fence the session.
    fn resume_when_free(&mut self, kit: &mut Kit, req: &OpenReq, cwd: &str) -> Result<(), Value> {
        let end = Instant::now() + WRITER_WAIT;
        loop {
            match self.resume(kit, req, cwd, START) {
                Err(e) if e.to_string().contains(ACTIVE_WRITER) && Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(200));
                }
                r => return r,
            }
        }
    }

    fn proc(&mut self) -> Result<&mut Proc, String> {
        self.proc
            .as_mut()
            .ok_or_else(|| "app-server not running".to_string())
    }

    fn send(
        &mut self,
        method: &str,
        params: &Value,
        pending: Option<Pending>,
    ) -> Result<(), String> {
        self.seq += 1;
        let id = format!("a{}", self.seq);
        if let Some(p) = pending {
            self.pending.insert(id.clone(), p);
        }
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        if self.proc()?.send(&msg) {
            Ok(())
        } else {
            Err("app-server does not read".into())
        }
    }

    fn thread_params(kit: &Kit, req: &OpenReq, cwd: &str) -> Value {
        let mut p = json!({
            "cwd": cwd,
            "approvalPolicy": kit.args.option("approval-policy").unwrap_or("never"),
            "sandbox": kit.args.option("sandbox").unwrap_or("workspace-write"),
            "config": { "mcp_servers": { "daimon": { "command": req.mcp[0], "args": &req.mcp[1..] } } },
        });
        if !req.identity.is_empty() {
            p["developerInstructions"] = json!(req.identity);
        }
        if let Some(m) = kit.args.option("model") {
            p["model"] = json!(m);
        }
        p
    }

    fn start(&mut self, kit: &mut Kit, cwd: &Path) -> Result<(), String> {
        let mut p = kit.spawn(&[], cwd)?;
        kit.rpc(&mut p, "initialize", &json!({ "clientInfo": { "name": "daimon-core", "version": env!("CARGO_PKG_VERSION") } }), START)
            .map_err(|e| format!("initialize: {e}"))?;
        p.send(&json!({ "jsonrpc": "2.0", "method": "initialized" }));
        self.proc = Some(p);
        // A goal write to an earlier process will never be answered.
        self.goal_inflight = false;
        Ok(())
    }

    fn resume(
        &mut self,
        kit: &mut Kit,
        req: &OpenReq,
        cwd: &str,
        timeout: Duration,
    ) -> Result<(), Value> {
        let mut params = Self::thread_params(kit, req, cwd);
        params["threadId"] = json!(self.thread);
        let mut p = self.proc.take().ok_or(json!("app-server not running"))?;
        let r = kit.rpc(&mut p, "thread/resume", &params, timeout);
        self.proc = Some(p);
        r.map(|_| ())
    }
}

impl Backend for Codex {
    fn harness(&self) -> &'static str {
        "codex"
    }

    fn capabilities(&self, profile: &str) -> Option<Capabilities> {
        (profile == "app-server").then(|| Capabilities {
            resume: true,
            steer: true,
            interrupt: Some(InterruptSupport::Native),
            native_goal: Some(NativeGoal {
                set: true,
                clear: true,
                pause: true,
            }),
            acceptance_receipt: true,
            work_receipt: true,
            controller_tools: true,
            ..Capabilities::default()
        })
    }

    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        self.workspace = PathBuf::from(&req.workspace);
        let ws = self.workspace.clone();
        self.start(kit, &ws)?;
        self.open_req = Some(OpenParams {
            identity: req.identity.clone(),
            mcp: req.mcp.clone(),
        });
        if let Some(thread) = &req.native {
            self.thread.clone_from(thread);
            self.resume_when_free(kit, req, &req.workspace)
                .map_err(|e| format!("thread/resume: {e}"))?;
            // Unknown (not zero) when the thread cannot be read now.
            self.user_items = self.user_messages(kit).map(|m| m.len() as u64);
        } else {
            self.user_items = Some(0);
            let params = Self::thread_params(kit, req, &req.workspace);
            let mut p = self.proc.take().ok_or("app-server not running")?;
            let r = kit.rpc(&mut p, "thread/start", &params, START);
            self.proc = Some(p);
            let r = r.map_err(|e| format!("thread/start: {e}"))?;
            self.thread = r["thread"]["id"]
                .as_str()
                .ok_or("thread/start returned no thread")?
                .to_string();
        }
        Ok(self.thread.clone())
    }

    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        if self.proc.as_mut().is_some_and(Proc::alive) {
            return Ok(());
        }
        let ws = self.workspace.clone();
        self.start(kit, &ws)?;
        let req = self.reopen_req();
        self.resume(kit, &req, &ws.display().to_string(), START)
            .map_err(|e| e.to_string())
    }

    fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        self.draft.clear();
        self.worked = false;
        self.error = None;
        self.turn = None;
        self.held.clear();
        self.starting = true;
        let params = json!({ "threadId": self.thread, "input": text_input(text) });
        let sent = self.send(
            "turn/start",
            &params,
            Some(Pending::Start(text.to_string())),
        );
        self.start_id = format!("a{}", self.seq);
        sent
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
        if self.turn.is_none() && !self.starting {
            return Err("the native turn already ended".into());
        }
        if self.turn.is_none() {
            // The native turn id is not known yet: the steer waits for it.
            self.held.push((attempt.clone(), text.to_string()));
            return Ok(());
        }
        self.steer_now(attempt, text)
    }

    fn interrupt(&mut self, _kit: &mut Kit) {
        if let Some(turn) = self.turn.clone() {
            let _ = self.send(
                "turn/interrupt",
                &json!({ "threadId": self.thread, "turnId": turn }),
                None,
            );
        }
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
        let method = v["method"].as_str().unwrap_or_default();
        if method.is_empty() {
            let id = v["id"].as_str().unwrap_or_default();
            match self.pending.remove(id) {
                // An earlier turn's start, answered late.
                Some(Pending::Start(_)) if id != self.start_id => {}
                Some(Pending::Start(text)) => {
                    if v.get("error").is_some() {
                        let e = v["error"].to_string().to_lowercase();
                        self.starting = false;
                        out.push(Native::Prompted(text));
                        out.push(Native::Ended(if e.contains("limit") {
                            End::Quota {
                                reset: None,
                                worked: false,
                            }
                        } else {
                            End::Unavailable
                        }));
                    } else if let Some(t) = v["result"]["turn"]["id"].as_str()
                        && self.starting
                    {
                        // Not known yet from `turn/started`, nor over.
                        self.starting = false;
                        self.turn = Some(t.to_string());
                        self.flush_held(&mut out);
                    }
                }
                Some(Pending::Steer(attempt)) => out.push(Native::SteerAck {
                    attempt,
                    answer: if v.get("error").is_none() {
                        SteerAnswer::Joined
                    } else {
                        SteerAnswer::Declined
                    },
                }),
                Some(Pending::Goal { thread, revision }) => {
                    self.goal_inflight = false;
                    if std::mem::take(&mut self.goal_dirty) {
                        // A newer state was asked meanwhile: write it now;
                        // only its own answer confirms it.
                        self.write_goal();
                    } else if thread == self.thread && revision == self.asked {
                        let ok = v.get("error").is_none();
                        self.synced = ok;
                        out.push(Native::GoalSync { revision, ok });
                    }
                }
                None => {}
            }
            return out;
        }
        if v.get("id").is_some() {
            // A server request: approvals are granted (the policy is the
            // configured one); anything else is not offered.
            let result = match method {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    json!({ "decision": "accept" })
                }
                "mcpServer/elicitation/request" => json!({ "action": "decline" }),
                _ => Value::Null,
            };
            let reply = if result.is_null() {
                json!({ "jsonrpc": "2.0", "id": v["id"], "error": { "code": -32601, "message": "not offered" } })
            } else {
                json!({ "jsonrpc": "2.0", "id": v["id"], "result": result })
            };
            if let Some(p) = self.proc.as_mut() {
                p.send(&reply);
            }
            return out;
        }
        let p = &v["params"];
        match method {
            "turn/started" => {
                self.resting = false;
                self.after_turn = false;
                let t = p["turn"]["id"].as_str().unwrap_or_default().to_string();
                if self.starting || self.turn.as_deref() == Some(t.as_str()) {
                    self.starting = false;
                    self.turn = Some(t);
                    self.flush_held(&mut out);
                } else {
                    // Nobody here started it: a native goal continuation the
                    // core did not grant. Stop it and hold the goal again.
                    let _ = self.send(
                        "turn/interrupt",
                        &json!({ "threadId": self.thread, "turnId": t }),
                        None,
                    );
                    self.pause_native();
                    out.push(Native::GoalSync {
                        revision: self.asked,
                        ok: false,
                    });
                }
            }
            "thread/status/changed" => {
                self.resting = p["status"]["type"] == "idle";
                self.at_rest(&mut out);
            }
            "thread/goal/updated" => {
                let g = &p["goal"];
                let objective = g["objective"].as_str().unwrap_or_default().to_string();
                match g["status"].as_str() {
                    Some("complete") if self.mirrored.take().is_some() => {
                        out.push(Native::Controller(ControllerOp::GoalClear));
                    }
                    Some("active") => {
                        self.pause_native();
                        out.push(Native::GoalSync {
                            revision: self.asked,
                            ok: false,
                        });
                        if self.mirrored.as_deref() != Some(objective.as_str()) {
                            self.mirrored = Some(objective.clone());
                            out.push(Native::Controller(ControllerOp::GoalSet { objective }));
                        }
                    }
                    _ => {}
                }
            }
            "item/agentMessage/delta" => {
                self.draft.push_str(p["delta"].as_str().unwrap_or_default());
                out.push(Native::Text(self.draft.clone()));
            }
            "item/completed" => {
                let item = &p["item"];
                match item["type"].as_str().unwrap_or_default() {
                    "userMessage" => {
                        self.user_items = self.user_items.map(|n| n + 1);
                        out.push(Native::Prompted(user_text(item)));
                    }
                    "agentMessage" => {
                        self.draft.clear();
                        let text = item["text"].as_str().unwrap_or_default().to_string();
                        if item["phase"] == "commentary" {
                            out.push(Native::Text(text));
                        } else if !text.trim().is_empty() {
                            out.push(Native::Part(text));
                        }
                    }
                    "reasoning" | "plan" => {}
                    _ => {
                        self.worked = true;
                        out.push(Native::Work(Spend {
                            tokens: 0,
                            seconds: 0,
                        }));
                    }
                }
            }
            "error" if p["willRetry"] != true => self.error = Some(p["error"].clone()),
            "turn/completed" => {
                let turn = &p["turn"];
                let error = turn
                    .get("error")
                    .filter(|e| !e.is_null())
                    .cloned()
                    .or_else(|| self.error.take());
                let info = error
                    .as_ref()
                    .map(|e| e["codexErrorInfo"].to_string())
                    .unwrap_or_default();
                let end = match turn["status"].as_str().unwrap_or_default() {
                    "completed" => End::Completed,
                    "interrupted" => End::Interrupted,
                    _ if info.contains("usageLimitExceeded")
                        || info.contains("rateLimitExceeded") =>
                    {
                        End::Quota {
                            reset: None,
                            worked: self.worked,
                        }
                    }
                    _ if info.contains("serverOverloaded") => End::Busy,
                    other => End::Failed(format!("{other} {info}")),
                };
                let id = turn["id"].as_str().unwrap_or_default();
                if !self.starting && self.turn.as_deref() != Some(id) {
                    return out; // the end of a turn this adapter interrupted
                }
                self.after_turn = end == End::Completed;
                self.turn = None;
                self.starting = false;
                for (attempt, _) in self.held.drain(..) {
                    out.push(Native::SteerAck {
                        attempt,
                        answer: SteerAnswer::Declined,
                    });
                }
                out.push(Native::Ended(end));
                self.at_rest(&mut out);
            }
            _ => {}
        }
        out
    }

    fn goal_sync(&mut self, _kit: &mut Kit, goal: &GoalView) -> bool {
        let live = matches!(goal.status, Some(GoalStatus::Active | GoalStatus::Paused))
            && !goal.objective.is_empty();
        let same = self.asked == goal.revision;
        self.asked = goal.revision;
        if live {
            if same && self.synced && self.mirrored.as_deref() == Some(goal.objective.as_str()) {
                return true;
            }
            self.mirrored = Some(goal.objective.clone());
            self.pause_native();
            false
        } else if self.mirrored.take().is_some() || !self.synced {
            self.write_goal();
            false
        } else {
            true
        }
    }

    fn answer_stop(&mut self, kit: &mut Kit, _token: &str, prompt: Option<&str>) {
        if let Some(prompt) = prompt {
            let _ = self.submit(kit, prompt);
        }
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
        let req = self.reopen_req();
        match self.resume(kit, &req, workspace, Duration::from_millis(1_500)) {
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

    fn history(&mut self, kit: &mut Kit, _journal: &Journal) -> Vec<(u64, String)> {
        self.user_messages(kit).unwrap_or_default()
    }

    fn anchor(&mut self, _kit: &mut Kit) -> Option<u64> {
        self.user_items
    }

    fn client_gone(&mut self, _kit: &mut Kit) -> bool {
        // Codex interrupts the running turn when its input closes: the input
        // stays open, and `shutdown` closes it once the turn or the grace ends.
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
    std::process::exit(daimon_adapter_kit::main_with(Codex::default()));
}
