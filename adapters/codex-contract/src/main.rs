//! # Codex adapter of the Daimon core contract (core-spec A.3, M3)
//!
//! Codex behind the contract: one `codex app-server` per session over
//! standard input and output (JSON-RPC lines). A thread is the native
//! session; `turn/start` submits after the core's commit, `turn/steer`
//! delivers into the running turn, `turn/interrupt` stops it. The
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

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use daimon_adapter_kit::{
    Backend, CONTROLLER, End, Kit, Native, Offer, OpenReq, Picture, Proc, SteerAnswer, Transport,
    bridge,
};
use daimon_core::contract::{
    Capabilities, ControllerOp, GoalView, HealthReport, InterruptSupport, NativeGoal,
};
use daimon_core::ids::{AttemptId, ConversationId};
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
    /// The errors Codex gave up on, by the native turn each names: only
    /// that turn's end reads its own, and a late one of another turn takes
    /// nothing of it. One that names no turn is no one's: the transport does
    /// not say whose it is (reviews r2 and r3 of #1838).
    errors: HashMap<String, Value>,
    /// Turn ends that came while the last `turn/start` had no native turn
    /// id yet: whose they are is known once it has one (review r2 of #1838).
    deferred: Vec<Value>,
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
    /// Codex confirmed the goal state last asked for.
    synced: bool,
    /// The core goal revision last mirrored (asked of Codex).
    asked: u64,
    /// A goal write awaits Codex's answer.
    goal_inflight: bool,
    /// A newer goal state waits for that answer.
    goal_dirty: bool,
    /// The tool calls held by our `PreToolUse` hook, the ones it asked
    /// about, and the model steps seen (each ends with its token usage).
    held_tools: HashMap<String, Sender<Value>>,
    asked_tools: HashSet<String>,
    steps: u64,
    /// The trust of that hook alone (`hooks.state` of the thread).
    trust: Value,
    /// The thread was resumed, so it keeps the standing identity it has.
    resumed: bool,
    /// The pictures of this turn's messages, by the text they go with.
    pictures: HashMap<String, Vec<Picture>>,
    /// The context of the latest model step and the model's window, told
    /// with the turn's end (#1822).
    context: Option<u64>,
    window: Option<u64>,
    /// A compaction was told by its item since the last older notice: Codex
    /// says each one twice (its item, then `thread/compacted`), and the core
    /// counts each once (#1802, #1822).
    compacted: bool,
    /// The model took a step, said something or started a tool in this
    /// turn: a refusal after that may follow work (#1822 review).
    stepped: bool,
}

struct OpenParams {
    conversation: ConversationId,
    identity: String,
    mcp: Vec<String>,
    hook: String,
}

enum Pending {
    Start,
    /// A steer of the running turn (`expectedTurnId`: never of another).
    Steer(AttemptId),
    /// A native goal change (paused mirror or clear) awaiting its answer,
    /// for this thread and core goal revision.
    Goal {
        thread: String,
        revision: u64,
    },
}

/// Tools a hook cannot hold where Codex starts them unasked (a web search
/// runs at the provider).
const TOOLS: [&str; 7] = [
    "commandExecution",
    "fileChange",
    "mcpToolCall",
    "dynamicToolCall",
    "collabAgentToolCall",
    "webSearch",
    "imageGeneration",
];

/// The MCP servers Codex's own configuration defines, each as the override
/// that turns it off. An untrusted project's layer counts too: starting a
/// thread there trusts it. Codex refuses an override of a server it does not
/// know, so one of such a layer is repeated whole.
fn ambient(read: &Value) -> serde_json::Map<String, Value> {
    let servers = |config: &Value| {
        config["mcp_servers"]
            .as_object()
            .cloned()
            .unwrap_or_default()
    };
    let mut off: serde_json::Map<String, Value> = servers(&read["config"])
        .into_iter()
        .map(|(name, _)| (name, json!({ "enabled": false })))
        .collect();
    for layer in read["layers"].as_array().into_iter().flatten() {
        for (name, mut server) in servers(&layer["config"]) {
            if !off.contains_key(&name) && server.is_object() {
                server["enabled"] = json!(false);
                off.insert(name, server);
            }
        }
    }
    off
}

/// The text of a user item, as it was given (its pictures left out).
fn user_text(item: &Value) -> String {
    let content = item["content"].as_array().into_iter().flatten();
    content.filter_map(|c| c["text"].as_str()).collect()
}

impl Codex {
    /// Codex compacted the thread's context: told once for each compaction.
    /// Its item comes first and is always told; the older notice that
    /// follows it is the same compaction, and alone (an older Codex) it is
    /// a compaction of its own.
    fn compaction(&mut self, out: &mut Vec<Native>, item: bool) {
        if item {
            self.compacted = true;
            out.push(Native::Compacted);
        } else if !std::mem::replace(&mut self.compacted, false) {
            out.push(Native::Compacted);
        }
    }

    /// A turn ended (`turn/completed`): only the running turn's end changes
    /// anything; the outcome as Codex typed it.
    fn turn_completed(&mut self, p: &Value, out: &mut Vec<Native>) {
        if self.starting {
            // The running turn has no native id yet: this end may be an
            // earlier turn's. It waits until the id is known (`learned`).
            self.deferred.push(p.clone());
            return;
        }
        let turn = &p["turn"];
        let id = turn["id"].as_str().unwrap_or_default();
        if self.turn.as_deref() != Some(id) {
            // The end of a turn this adapter interrupted, or of one that is
            // not the running one: nothing of it is the running turn's, its
            // error and its counts neither (#1822 review).
            if self.turn.is_none() {
                out.push(Native::Ended(End::Completed));
            }
            return;
        }
        let error = turn
            .get("error")
            .filter(|e| !e.is_null())
            .cloned()
            .or_else(|| self.errors.remove(id));
        let info = error
            .as_ref()
            .map(|e| e["codexErrorInfo"].to_string())
            .unwrap_or_default();
        let status = turn["status"].as_str().unwrap_or_default();
        let typed_quota = info.contains("usageLimitExceeded") || info.contains("rateLimitExceeded");
        let mut end = match status {
            "completed" => End::Completed,
            "interrupted" => End::Interrupted,
            _ if typed_quota => End::Quota {
                reset: None,
                worked: self.worked,
            },
            _ if info.contains("serverOverloaded") => End::Busy,
            other => End::Failed(format!("{other} {info}")),
        };
        // Refused for its content before any work: no tool, no step,
        // no word of the model, and not a typed quota or overload
        // (#1822 review). Its messages are kept and sent again, and
        // the core, which knows them, decides whether the thread is
        // refused as a whole. Anything that may follow work stays
        // what it was (uncertain).
        let flagged = matches!(end, End::Failed(_))
            && !self.worked
            && !self.stepped
            && self.draft.is_empty()
            && error
                .as_ref()
                .is_some_and(|e| e.to_string().to_lowercase().contains("flagged"));
        if flagged {
            end = End::Unavailable;
            out.push(Native::Health(HealthReport {
                refused_content: Some(true),
                ..HealthReport::default()
            }));
        }
        if let Some(tokens) = self.context.take() {
            out.push(Native::Health(HealthReport {
                context_tokens: Some(tokens),
                context_window: self.window,
                ..HealthReport::default()
            }));
        }
        self.after_turn = end == End::Completed;
        self.turn = None;
        self.starting = false;
        out.push(Native::Ended(end));
        self.at_rest(out);
    }

    /// The running turn's native id is known now: the ends that waited for
    /// it are read again, its own as its end, an earlier turn's as nothing.
    fn learned(&mut self, out: &mut Vec<Native>) {
        for p in std::mem::take(&mut self.deferred) {
            if self.turn.is_some() && p["turn"]["id"].as_str() == self.turn.as_deref() {
                self.turn_completed(&p, out);
            }
        }
    }

    /// What one frame of the app-server of this generation says.
    fn frame(&mut self, v: &Value) -> Vec<Native> {
        let mut out = Vec::new();
        let method = v["method"].as_str().unwrap_or_default();
        if method.is_empty() {
            let id = v["id"].as_str().unwrap_or_default();
            match self.pending.remove(id) {
                // An earlier turn's start, answered late.
                Some(Pending::Start) if id != self.start_id => {}
                Some(Pending::Start) => {
                    if v.get("error").is_some() {
                        let e = v["error"].to_string().to_lowercase();
                        self.starting = false;
                        self.deferred.clear();
                        out.push(Native::Echoed);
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
                        self.learned(&mut out);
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
            // A server request. A policy that asks wants an answer from a
            // person, and none is asked here: declined, and the model is told.
            // `never` (the default) asks for nothing.
            let result = match method {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    json!({ "decision": "decline" })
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
        if self.another_thread(p) {
            // A subagent's thread (`spawn_agent`, `followup_task`): its
            // messages, drafts, turns and status are told to the parent
            // agent, never to the person, and say nothing of the parent's
            // turn. Only that the session is at work, as Claude's subagent
            // frames (the parent's own `collabAgentToolCall` and
            // `subAgentActivity` items are its tools).
            return vec![Native::Busy];
        }
        match method {
            "turn/started" => {
                self.resting = false;
                self.after_turn = false;
                let t = p["turn"]["id"].as_str().unwrap_or_default().to_string();
                if self.starting || self.turn.as_deref() == Some(t.as_str()) {
                    let was = std::mem::replace(&mut self.starting, false);
                    self.turn = Some(t);
                    if was {
                        self.learned(&mut out);
                    }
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
                self.stepped = true;
                self.draft.push_str(p["delta"].as_str().unwrap_or_default());
                out.push(Native::Text(self.draft.clone()));
            }
            "item/completed" => {
                let item = &p["item"];
                match item["type"].as_str().unwrap_or_default() {
                    // The first of a turn is its prompt; a steer's says nothing
                    // that the answer to it did not.
                    // A steer's is the moment the model reads it.
                    "userMessage" => {
                        let ours = self.turn.is_some() && p["turnId"] == json!(self.turn);
                        if ours {
                            out.extend([Native::Echoed, Native::SteerRead(user_text(item))]);
                        }
                    }
                    "agentMessage" => {
                        self.stepped = true;
                        self.draft.clear();
                        let text = item["text"].as_str().unwrap_or_default().to_string();
                        if item["phase"] == "commentary" {
                            out.push(Native::Aside(text));
                        } else if !text.trim().is_empty() {
                            out.push(Native::Part(text));
                        }
                    }
                    "reasoning" | "plan" => out.push(Native::Busy),
                    // Codex compacted the thread: it kept its summary and the
                    // latest user messages, none of its own answers (#1802).
                    "contextCompaction" => self.compaction(&mut out, true),
                    _ => {
                        let id = item["id"].as_str().unwrap_or_default();
                        out.push(Native::ToolEnd(id.to_string()));
                        self.worked = true;
                        out.push(Native::Work(Spend {
                            tokens: 0,
                            seconds: 0,
                        }));
                    }
                }
            }
            "item/started" => {
                let item = &p["item"];
                let tool = !matches!(
                    item["type"].as_str(),
                    Some(
                        "userMessage" | "agentMessage" | "reasoning" | "plan" | "contextCompaction"
                    ) | None
                );
                let id = item["id"].as_str().unwrap_or_default();
                // A tool started: whatever it did, a refusal now may follow
                // its effects (review r2 of #1838).
                self.stepped |= tool;
                out.extend(tool.then(|| Native::ToolStart(id.to_string())));
                if TOOLS.iter().any(|t| item["type"] == *t) && !self.asked_tools.contains(id) {
                    out.push(Native::Unrefused);
                }
            }
            "thread/tokenUsage/updated" => {
                self.steps += 1;
                self.stepped = true;
                let u = &p["tokenUsage"];
                if let Some(t) = u["last"]["totalTokens"].as_u64() {
                    self.context = Some(t);
                }
                if let Some(w) = u["modelContextWindow"].as_u64() {
                    self.window = Some(w);
                }
            }
            "thread/compacted" => self.compaction(&mut out, false),
            m if m.starts_with("item/") => out.push(Native::Busy),
            "error" if p["willRetry"] != true => {
                // Bound to the turn it names, and to no other.
                if let Some(of) = p["turnId"].as_str() {
                    self.errors.insert(of.to_string(), p["error"].clone());
                }
            }
            "turn/completed" => self.turn_completed(p, &mut out),
            _ => {}
        }
        out
    }

    /// A message as Codex takes it, with its pictures.
    fn input(&self, text: &str) -> Value {
        let mut input = vec![json!({ "type": "text", "text": text, "text_elements": [] })];
        let pictures = self.pictures.get(text).into_iter().flatten();
        input.extend(pictures.map(|p| json!({ "type": "localImage", "path": p.path })));
        input.into()
    }

    fn reopen_req(&self) -> OpenReq {
        let o = self.open_req.as_ref();
        OpenReq {
            session: daimon_core::ids::SessionId::new(""),
            conversation: o.map_or_else(|| ConversationId::new(""), |o| o.conversation.clone()),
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

    /// Whether a notification is of a thread other than the session's: the
    /// app-server tells its client of every thread it runs, a subagent's
    /// too, each notification naming its own `threadId`. One that names no
    /// thread (the account's) is the session's.
    fn another_thread(&self, params: &Value) -> bool {
        !self.thread.is_empty()
            && params["threadId"]
                .as_str()
                .is_some_and(|t| t != self.thread)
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

    /// Codex runs a hook only once it is trusted by its hash: ours is, and
    /// no other by this. Without it (an earlier Codex, hooks turned off) no
    /// tool is held, and the kit steers instead.
    fn trust_hook(&mut self, kit: &mut Kit, cwd: &Path) {
        let Some(hook) = self.open_req.as_ref().map(|o| o.hook.clone()) else {
            return;
        };
        let Some(mut p) = self.proc.take() else {
            return;
        };
        let listed = kit.rpc(&mut p, "hooks/list", &json!({ "cwds": [cwd] }), START);
        self.proc = Some(p);
        let listed = listed.unwrap_or_default();
        let ours = listed["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["hooks"].as_array())
            .flatten()
            .find(|h| h["command"] == json!(hook) && h["source"] == "sessionFlags");
        self.trust = ours.map_or(Value::Null, |h| {
            json!({ h["key"].as_str().unwrap_or_default(): { "trusted_hash": h["currentHash"] } })
        });
    }

    /// The thread's parameters and the MCP servers they give it. With an
    /// owner's list, no other server starts: Codex merges a thread's servers
    /// into those of its profile and project, so each of these is turned off
    /// here, and so are the plugins and apps, which bring servers of their own.
    fn thread_params(
        &mut self,
        kit: &mut Kit,
        req: &OpenReq,
        cwd: &str,
        timeout: Duration,
    ) -> Result<(Value, Offer), Value> {
        const TAKEN: &str = "Codex's own configuration defines an MCP server with this name";
        let mut offer = kit.mcp_servers("codex", &req.mcp, &req.conversation);
        let mut config = json!({});
        let mut servers = serde_json::Map::new();
        if kit.args.servers.is_some() {
            let mut p = self.proc.take().ok_or(json!("app-server not running"))?;
            let params = json!({ "cwd": cwd, "includeLayers": true });
            let read = kit.rpc(&mut p, "config/read", &params, timeout);
            self.proc = Some(p);
            servers = ambient(&read?);
            // The two definitions would be merged, the other's variables too.
            for s in offer.servers.clone() {
                if servers.contains_key(&s.name) {
                    if offer.selected().contains(&s) {
                        offer.leave_out(&s.name, TAKEN);
                    } else {
                        return Err(json!({ "message": format!("{}: {TAKEN}", s.name) }));
                    }
                }
            }
            // Plugins and apps (the account's ChatGPT connectors) bring MCP
            // servers of their own beside the owner's selection, which is ours.
            // Codex's skills still load without them: the user's
            // `~/.agents/skills` and `$CODEX_HOME/skills`, and its own.
            config["features"] = json!({ "plugins": false, "apps": false });
        }
        // Codex's memories (generated from threads and read back into new
        // ones) compete with DMK, our memory, which Codex reads through the
        // DMK MCP server. Off whatever Codex's own configuration says.
        // Everything else Codex has stays as its configuration sets it
        // (Nicolás, 2026-12-20): subagents, web search, skills, image
        // generation, apply_patch, the plan tool, its sandbox.
        config["features"]["memories"] = json!(false);
        config["features"]["external_agent_memory_import"] = json!(false);
        config["memories"] = json!({ "generate_memories": false, "use_memories": false });
        servers.extend(offer.servers.iter().cloned().map(|s| {
            let mut config = match s.transport {
                Transport::Stdio { command, args } => json!({ "command": command, "args": args }),
                Transport::Http { url } => json!({ "url": url }),
            };
            // The owner's choice is the approval Codex would ask for: under
            // `never` it refuses a tool with no annotations. The controller's
            // own tools are not the owner's to approve.
            if s.name != CONTROLLER {
                if s.tools.is_empty() {
                    config["default_tools_approval_mode"] = json!("approve");
                } else {
                    let approve = |t| (t, json!({ "approval_mode": "approve" }));
                    config["tools"] = s.tools.into_iter().map(approve).collect();
                }
            }
            (s.name, config)
        }));
        config["mcp_servers"] = json!(servers);
        // The built-in provider, which no configuration can redefine: with the
        // ChatGPT login alone (`start`), no route billed per use is left. A
        // thread saved on another provider is refused at resume: C3's archive
        // and seed path moves it (docs/runbooks/core-adapter-conformance.md).
        let mut p = json!({
            "cwd": cwd,
            "modelProvider": "openai",
            "approvalPolicy": kit.args.option("approval-policy").unwrap_or("never"),
            "config": config,
        });
        // The sandbox is the owner's (`--option sandbox=read-only`,
        // `workspace-write` or `danger-full-access`); without the option it is
        // the one Codex's own configuration gives (`sandbox_mode`).
        if let Some(sandbox) = kit.args.option("sandbox") {
            p["sandbox"] = json!(sandbox);
        }
        if !self.trust.is_null() {
            p["config"]["hooks.state"] = self.trust.clone();
        }
        if !req.identity.is_empty() {
            p["developerInstructions"] = json!(req.identity);
        }
        if let Some(m) = kit.args.option("model") {
            p["model"] = json!(m);
        }
        Ok((p, offer))
    }

    fn start(&mut self, kit: &mut Kit, cwd: &Path) -> Result<(), String> {
        // Only the ChatGPT login: Codex never loads an API key, from its
        // home or its environment, on any transport (#1633).
        let mut extra: Vec<String> = vec!["-c".into(), "forced_login_method=\"chatgpt\"".into()];
        // Words before work (#1687): our hook is asked before each tool.
        if let Some(h) = self.open_req.as_ref().map(|o| json!(o.hook).to_string()) {
            let set = format!(
                "hooks.PreToolUse=[{{hooks=[{{type=\"command\",command={h},timeout=3600}}]}}]"
            );
            extra.extend(["-c".into(), set]);
        }
        let mut p = kit.spawn(&extra, cwd)?;
        kit.rpc(&mut p, "initialize", &json!({ "clientInfo": { "name": "daimon-core", "version": env!("CARGO_PKG_VERSION") }, "capabilities": { "experimentalApi": true } }), START)
            .map_err(|e| format!("initialize: {e}"))?;
        p.send(&json!({ "jsonrpc": "2.0", "method": "initialized" }));
        self.proc = Some(p);
        // A goal write to an earlier process will never be answered.
        self.goal_inflight = false;
        self.trust_hook(kit, cwd);
        Ok(())
    }

    fn resume(
        &mut self,
        kit: &mut Kit,
        req: &OpenReq,
        cwd: &str,
        timeout: Duration,
    ) -> Result<(), Value> {
        let (mut params, offer) = self.thread_params(kit, req, cwd, timeout)?;
        params["threadId"] = json!(self.thread);
        let mut p = self.proc.take().ok_or(json!("app-server not running"))?;
        let r = kit.rpc(&mut p, "thread/resume", &params, timeout);
        self.proc = Some(p);
        r.map(|_| {
            self.resumed = true;
            kit.mcp_applied(&offer);
        })
    }
}

impl Backend for Codex {
    fn harness(&self) -> &'static str {
        "codex"
    }

    /// A steer's user item is the moment the model reads it.
    fn reports_steer_reads(&self) -> bool {
        true
    }

    fn takes_mcp_servers(&self, _profile: &str) -> bool {
        true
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
            attachments: vec!["image/*".into()],
            ..Capabilities::default()
        })
    }

    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        self.workspace = PathBuf::from(&req.workspace);
        let ws = self.workspace.clone();
        self.open_req = Some(OpenParams {
            conversation: req.conversation.clone(),
            identity: req.identity.clone(),
            mcp: req.mcp.clone(),
            hook: bridge::hook_command(&req.helper, &req.socket, "PreToolUse"),
        });
        self.start(kit, &ws)?;
        if let Some(thread) = &req.native {
            self.thread.clone_from(thread);
            self.resume_when_free(kit, req, &req.workspace)
                .map_err(|e| format!("thread/resume: {e}"))?;
        } else {
            let (params, offer) = self
                .thread_params(kit, req, &req.workspace, START)
                .map_err(|e| format!("thread/start: {e}"))?;
            let mut p = self.proc.take().ok_or("app-server not running")?;
            let r = kit.rpc(&mut p, "thread/start", &params, START);
            self.proc = Some(p);
            let r = r.map_err(|e| format!("thread/start: {e}"))?;
            self.thread = r["thread"]["id"]
                .as_str()
                .ok_or("thread/start returned no thread")?
                .to_string();
            kit.mcp_applied(&offer);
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

    fn opens_files(&self) -> bool {
        true
    }

    fn show(&mut self, text: &str, pictures: Vec<Picture>, steer: bool) -> Result<(), String> {
        if !steer {
            self.pictures.clear();
        }
        self.pictures.insert(text.into(), pictures);
        Ok(())
    }

    fn submit(&mut self, kit: &mut Kit, text: &str) -> Result<(), String> {
        self.draft.clear();
        self.worked = false;
        self.errors.clear();
        self.deferred.clear();
        self.turn = None;
        self.asked_tools.clear();
        self.compacted = false;
        self.stepped = false;
        self.starting = true;
        let mut params = json!({ "threadId": self.thread, "input": self.input(text) });
        if let Some(m) = kit.args.option("model") {
            params["model"] = json!(m);
        }
        // Codex gives a thread its developer instructions once: a resumed one
        // goes on with the old ones. It remembers this context by its key and
        // adds it to the thread only when it changed.
        let identity = self.open_req.as_ref().map_or("", |o| &o.identity);
        if self.resumed && !identity.is_empty() {
            let value = format!("This replaces any earlier standing identity:\n\n{identity}");
            params["additionalContext"] =
                json!({ "standing_identity": { "value": value, "kind": "application" } });
        }
        let sent = self.send("turn/start", &params, Some(Pending::Start));
        self.start_id = format!("a{}", self.seq);
        sent
    }

    fn steer(&mut self, _kit: &mut Kit, attempt: &AttemptId, text: &str) -> Result<(), String> {
        let turn = self.turn.clone().ok_or("no native turn runs")?;
        let params =
            json!({ "threadId": self.thread, "expectedTurnId": turn, "input": self.input(text) });
        self.send("turn/steer", &params, Some(Pending::Steer(attempt.clone())))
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
        self.frame(&v)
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

    fn hook(
        &mut self,
        _kit: &mut Kit,
        _event: &str,
        input: &Value,
        reply: Sender<Value>,
    ) -> Vec<Native> {
        let name = input["tool_name"].as_str().unwrap_or_default();
        // A subagent speaks to nobody, and these tools speak to the person.
        if !input["agent_id"].is_null()
            || name.contains("message_to_user")
            || name.contains("request_user_input")
        {
            let _ = reply.send(json!({}));
            return Vec::new();
        }
        let token = input["tool_use_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.asked_tools.insert(token.clone());
        self.held_tools.insert(token.clone(), reply);
        vec![Native::ToolAsk {
            token,
            step: Some(self.steps.to_string()),
        }]
    }

    fn answer_tool(&mut self, _kit: &mut Kit, token: &str, refuse: Option<&str>) {
        if let Some(reply) = self.held_tools.remove(token) {
            let _ = reply.send(json!({ "output": bridge::tool_answer(refuse) }));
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A steer's user item is matched by the text that was sent, whatever
    /// pictures went with it.
    #[test]
    fn a_user_item_reads_as_the_text_sent() {
        let mut c = Codex::default();
        c.pictures.insert(
            "In red".into(),
            vec![Picture {
                path: PathBuf::from("/tmp/a.png"),
                media_type: "image/png".into(),
            }],
        );
        let item = json!({ "type": "userMessage", "id": "u1", "content": c.input("In red") });
        assert_eq!(user_text(&item), "In red");
        assert_eq!(user_text(&json!({ "type": "userMessage" })), "");
    }

    fn running(turn: &str) -> Codex {
        Codex {
            turn: Some(turn.into()),
            ..Codex::default()
        }
    }

    fn failed(turn: &str, message: &str, info: &str) -> Value {
        json!({ "turn": { "id": turn, "status": "failed",
            "error": { "message": message, "codexErrorInfo": info } } })
    }

    fn ended(out: &[Native]) -> Option<&End> {
        out.iter().find_map(|n| match n {
            Native::Ended(e) => Some(e),
            _ => None,
        })
    }

    fn content(out: &[Native]) -> bool {
        out.iter()
            .any(|n| matches!(n, Native::Health(h) if h.refused_content == Some(true)))
    }

    const FLAGGED: &str = "This content was flagged for possible cybersecurity risk";

    /// A refusal of flagged content before any work: kept and sent again,
    /// and told as a refusal of the turn's content; never of the thread,
    /// which only the core can tell (#1822 review).
    #[test]
    fn a_flagged_prompt_before_any_work_is_a_content_refusal() {
        let mut c = running("t1");
        let mut out = Vec::new();
        c.turn_completed(&failed("t1", FLAGGED, "other"), &mut out);
        assert_eq!(ended(&out), Some(&End::Unavailable));
        assert!(content(&out));
        assert!(
            !out.iter()
                .any(|n| matches!(n, Native::Health(h) if h.thread_refused.is_some())),
            "the adapter called the thread refused"
        );
    }

    /// After a sign of work (a model step, a word, a tool) a refusal stays
    /// what it was: uncertain, never sent again.
    #[test]
    fn a_flagged_end_after_work_stays_uncertain() {
        for sign in ["step", "word", "tool"] {
            let mut c = running("t1");
            match sign {
                "step" => c.stepped = true,
                "word" => c.draft = "Let me".into(),
                _ => c.worked = true,
            }
            let mut out = Vec::new();
            c.turn_completed(&failed("t1", FLAGGED, "other"), &mut out);
            assert!(matches!(ended(&out), Some(End::Failed(_))), "{sign}");
            assert!(!content(&out), "{sign}");
        }
    }

    /// A typed quota keeps its type, whatever its words say.
    #[test]
    fn a_typed_quota_that_says_flagged_is_a_quota() {
        let mut c = running("t1");
        let mut out = Vec::new();
        c.turn_completed(
            &failed("t1", "flagged: usage limit", "usageLimitExceeded"),
            &mut out,
        );
        assert!(matches!(ended(&out), Some(End::Quota { .. })));
        assert!(!content(&out));
    }

    /// The end of another turn (a stale one) changes nothing of the running
    /// turn: no refusal is told, and its error stays for it.
    #[test]
    fn a_stale_flagged_end_is_not_the_running_turns() {
        let mut c = running("t2");
        c.errors.insert(
            "t2".into(),
            json!({ "message": "the running turn's", "codexErrorInfo": "other" }),
        );
        let mut out = Vec::new();
        c.turn_completed(&failed("t1", FLAGGED, "other"), &mut out);
        assert!(out.is_empty(), "{out:?}");
        assert!(c.errors.contains_key("t2") && c.turn.as_deref() == Some("t2"));
    }

    /// One compaction is told once: its item, then the older notice of the
    /// same one; a notice alone is a compaction of its own.
    #[test]
    fn each_compaction_is_told_once() {
        let mut c = Codex::default();
        let mut out = Vec::new();
        c.compaction(&mut out, true);
        c.compaction(&mut out, false);
        assert_eq!(
            out.iter()
                .filter(|n| matches!(n, Native::Compacted))
                .count(),
            1
        );
        c.compaction(&mut out, false);
        assert_eq!(
            out.iter()
                .filter(|n| matches!(n, Native::Compacted))
                .count(),
            2
        );
    }

    /// A `turn/start` just sent, its native id not known yet.
    fn starting() -> Codex {
        let mut c = Codex {
            starting: true,
            start_id: "a1".into(),
            ..Codex::default()
        };
        c.pending.insert("a1".into(), Pending::Start);
        c
    }

    fn msg(method: &str, params: Value) -> Value {
        let mut v = json!({ "method": method });
        v["params"] = params;
        v
    }

    fn started(turn: &str) -> Value {
        msg(
            "turn/started",
            json!({ "turn": { "id": turn, "status": "inProgress" } }),
        )
    }

    fn start_reply(turn: &str) -> Value {
        json!({ "id": "a1", "result": { "turn": { "id": turn, "status": "inProgress" } } })
    }

    fn completed(turn: &str) -> Value {
        msg(
            "turn/completed",
            json!({ "turn": { "id": turn, "status": "completed", "error": null } }),
        )
    }

    fn flagged_error(turn: Option<&str>) -> Value {
        let mut p = json!({ "error": { "message": FLAGGED, "codexErrorInfo": "other" },
                            "willRetry": false });
        if let Some(t) = turn {
            p["turnId"] = json!(t);
        }
        msg("error", p)
    }

    /// Review r2 of #1838, sequence 1: A's failed end arrives late, after B
    /// was submitted and before B's native id is known. It ends nothing:
    /// B ends with its own end, by the start's reply or by `turn/started`.
    #[test]
    fn a_late_failed_end_of_a_before_bs_id_does_not_end_b() {
        for learn in ["reply", "started"] {
            let mut c = starting();
            let out = c.frame(&msg("turn/completed", failed("tA", FLAGGED, "other")));
            assert!(ended(&out).is_none() && !content(&out), "{learn}: {out:?}");
            let out = c.frame(&if learn == "reply" {
                start_reply("tB")
            } else {
                started("tB")
            });
            assert!(ended(&out).is_none() && !content(&out), "{learn}: {out:?}");
            assert_eq!(c.turn.as_deref(), Some("tB"), "{learn}");
            let out = c.frame(&completed("tB"));
            assert_eq!(ended(&out), Some(&End::Completed), "{learn}");
        }
    }

    /// B's own end, before its id is known, waits for it and is then B's.
    #[test]
    fn bs_own_end_before_its_id_is_bs_end_once_known() {
        let mut c = starting();
        let out = c.frame(&msg("turn/completed", failed("tB", FLAGGED, "other")));
        assert!(out.is_empty(), "{out:?}");
        let out = c.frame(&start_reply("tB"));
        assert_eq!(ended(&out), Some(&End::Unavailable));
        assert!(content(&out));
    }

    /// Review r2 of #1838, sequence 2: A's non-retrying flagged error
    /// arrives after B was submitted; B fails with no error of its own. B's
    /// failure stays a failure (uncertain), never a content refusal; an
    /// error that names no turn while B has no id is nobody's.
    #[test]
    fn a_stale_error_of_a_does_not_fill_bs_failed_end() {
        for named in [true, false] {
            let mut c = starting();
            let out = c.frame(&flagged_error(named.then_some("tA")));
            assert!(out.is_empty());
            c.frame(&started("tB"));
            let out = c.frame(&msg(
                "turn/completed",
                json!({ "turn": { "id": "tB", "status": "failed", "error": null } }),
            ));
            assert!(matches!(ended(&out), Some(End::Failed(_))), "{out:?}");
            assert!(!content(&out), "named {named}: {out:?}");
        }
        // B's own error, named, is B's; one that names no turn is no one's,
        // even while B runs: its failure stays uncertain (review r3).
        for named in [true, false] {
            let mut c = starting();
            c.frame(&started("tB"));
            c.frame(&flagged_error(named.then_some("tB")));
            let out = c.frame(&msg(
                "turn/completed",
                json!({ "turn": { "id": "tB", "status": "failed", "error": null } }),
            ));
            if named {
                assert_eq!(ended(&out), Some(&End::Unavailable));
                assert!(content(&out));
            } else {
                assert!(matches!(ended(&out), Some(End::Failed(_))), "{out:?}");
                assert!(!content(&out));
            }
        }
    }

    /// Review r3 of #1838: B's own error, then A's late error, then B's
    /// failed end with no error of its own: B's error is read, A's takes
    /// nothing of it.
    #[test]
    fn a_late_error_of_a_does_not_replace_bs_own() {
        let mut c = starting();
        c.frame(&started("tB"));
        c.frame(&msg(
            "error",
            json!({ "turnId": "tB", "willRetry": false,
                    "error": { "message": "usage limit", "codexErrorInfo": "usageLimitExceeded" } }),
        ));
        c.frame(&flagged_error(Some("tA")));
        let out = c.frame(&msg(
            "turn/completed",
            json!({ "turn": { "id": "tB", "status": "failed", "error": null } }),
        ));
        assert!(matches!(ended(&out), Some(End::Quota { .. })), "{out:?}");
        assert!(!content(&out));
    }

    /// Review r2 of #1838, sequence 3: a tool started (its end never came),
    /// then a flagged refusal: it may follow the tool's effects, so it stays
    /// uncertain.
    #[test]
    fn a_started_tool_keeps_a_flagged_end_uncertain() {
        let mut c = starting();
        c.frame(&started("tB"));
        let out = c.frame(&msg(
            "item/started",
            json!({ "turnId": "tB", "item": { "type": "commandExecution", "id": "x1" } }),
        ));
        assert!(out.iter().any(|n| matches!(n, Native::ToolStart(_))));
        c.frame(&flagged_error(Some("tB")));
        let out = c.frame(&msg("turn/completed", failed("tB", FLAGGED, "other")));
        assert!(matches!(ended(&out), Some(End::Failed(_))), "{out:?}");
        assert!(!content(&out));
    }

    fn note(thread: &str, method: &str, params: Value) -> Value {
        let mut params = params;
        params["threadId"] = json!(thread);
        json!({ "method": method, "params": params })
    }

    fn message(thread: &str, turn: &str, text: &str, phase: &str) -> Value {
        let item = json!({ "type": "agentMessage", "id": text, "text": text, "phase": phase });
        note(
            thread,
            "item/completed",
            json!({ "turnId": turn, "item": item }),
        )
    }

    fn tool(thread: &str, turn: &str, item: &Value) -> Vec<Value> {
        vec![
            note(
                thread,
                "item/started",
                json!({ "turnId": turn, "item": item }),
            ),
            note(
                thread,
                "item/completed",
                json!({ "turnId": turn, "item": item }),
            ),
        ]
    }

    /// A subagent's turn, as codex-cli 0.177.4 tells its client of it: its
    /// own thread, turn, status, drafts, commentary and final answer.
    fn subagent_turn(sub: &str, turn: &str, commentary: &str, answer: &str) -> Vec<Value> {
        let active = json!({ "status": { "type": "active", "activeFlags": [] } });
        vec![
            note(sub, "thread/status/changed", active),
            note(
                sub,
                "turn/started",
                json!({ "turn": { "id": turn, "status": "inProgress", "items": [] } }),
            ),
            note(
                sub,
                "item/agentMessage/delta",
                json!({ "turnId": turn, "itemId": "c", "delta": commentary }),
            ),
            message(sub, turn, commentary, "commentary"),
            note(
                sub,
                "item/agentMessage/delta",
                json!({ "turnId": turn, "itemId": "a", "delta": answer }),
            ),
            message(sub, turn, answer, "final_answer"),
            note(
                sub,
                "thread/tokenUsage/updated",
                json!({ "turnId": turn, "tokenUsage": {} }),
            ),
            note(
                sub,
                "error",
                json!({ "turnId": turn, "error": { "message": "x" }, "willRetry": false }),
            ),
            note(
                sub,
                "thread/status/changed",
                json!({ "status": { "type": "idle" } }),
            ),
            note(
                sub,
                "turn/completed",
                json!({ "turn": { "id": turn, "status": "completed", "items": [] } }),
            ),
        ]
    }

    /// the `BrainStorm` conversation, turn t-e0000000003: Codex spawned a subagent for a
    /// review, it answered, the parent sent it a followup and it answered
    /// again; then the parent answered. Only the parent's words are the
    /// turn's: its commentary as progress, its final answer as the answer.
    /// The subagent's commentary and both its answers went to the person as
    /// the parent's progress and answer parts.
    #[test]
    fn only_the_parent_thread_speaks() {
        let (root, sub) = ("thread-root", "thread-arbitro");
        let mut c = Codex {
            thread: root.into(),
            turn: Some("t1".into()),
            ..Codex::default()
        };
        let spawn = json!({ "type": "collabAgentToolCall", "id": "spawn", "tool": "spawnAgent",
                            "senderThreadId": root, "receiverThreadIds": [sub], "status": "completed" });
        let followup = json!({ "type": "collabAgentToolCall", "id": "followup", "tool": "sendInput",
                               "senderThreadId": root, "receiverThreadIds": [sub], "status": "completed" });
        let activity = |id: &str, kind: &str| {
            note(
                root,
                "item/completed",
                json!({ "turnId": "t1", "item": { "type": "subAgentActivity", "id": id, "kind": kind,
                        "agentThreadId": sub, "agentPath": "/root/arbitro" } }),
            )
        };
        let mut frames = vec![
            note(
                root,
                "turn/started",
                json!({ "turn": { "id": "t1", "status": "inProgress", "items": [] } }),
            ),
            message(root, "t1", "I will ask for a review.", "commentary"),
        ];
        frames.extend(tool(root, "t1", &spawn));
        frames.push(activity("started", "started"));
        frames.push(note(
            sub,
            "thread/started",
            json!({ "thread": { "id": sub } }),
        ));
        frames.extend(subagent_turn(
            sub,
            "s1",
            "Checking the curves.",
            "Verdict one.",
        ));
        frames.push(activity("done-1", "completed"));
        frames.extend(tool(root, "t1", &followup));
        frames.extend(subagent_turn(sub, "s2", "Recomputing.", "Verdict two."));
        frames.push(activity("done-2", "completed"));
        frames.extend([
            note(
                root,
                "item/agentMessage/delta",
                json!({ "turnId": "t1", "itemId": "m", "delta": "The answer." }),
            ),
            message(root, "t1", "The answer.", "final_answer"),
            note(
                root,
                "turn/completed",
                json!({ "turn": { "id": "t1", "status": "completed", "items": [] } }),
            ),
        ]);
        let out: Vec<Native> = frames.iter().flat_map(|f| c.frame(f)).collect();
        let said = |n: &Native| match n {
            Native::Text(t) | Native::Part(t) | Native::Aside(t) => Some(t.clone()),
            _ => None,
        };
        let parts: Vec<_> = out
            .iter()
            .filter_map(|n| matches!(n, Native::Part(_)).then(|| said(n)).flatten())
            .collect();
        let asides: Vec<_> = out
            .iter()
            .filter_map(|n| matches!(n, Native::Aside(_)).then(|| said(n)).flatten())
            .collect();
        let drafts: Vec<_> = out
            .iter()
            .filter_map(|n| matches!(n, Native::Text(_)).then(|| said(n)).flatten())
            .collect();
        assert_eq!(parts, ["The answer."]);
        assert_eq!(asides, ["I will ask for a review."]);
        assert_eq!(drafts, ["The answer."]);
        // The subagent's turns end nothing, ask no goal and stop nothing.
        let ends: Vec<_> = out
            .iter()
            .filter(|n| matches!(n, Native::Ended(_)))
            .collect();
        assert_eq!(ends.len(), 1, "{ends:?}");
        assert!(matches!(ends[0], Native::Ended(End::Completed)));
        assert!(!out.iter().any(|n| matches!(n, Native::GoalSync { .. })));
        assert!(c.errors.is_empty(), "a subagent's error is not the turn's");
        assert!(c.pending.is_empty(), "nothing was sent to Codex");
        // Its activity keeps the turn at work, as Claude's subagent frames.
        assert!(out.iter().any(|n| matches!(n, Native::Busy)));
    }

    /// The account's notifications name no thread, and a notification before
    /// the thread is known is the session's.
    #[test]
    fn a_notification_without_a_thread_is_the_sessions() {
        let mut c = Codex::default();
        assert!(!c.another_thread(&json!({ "threadId": "x" })));
        c.thread = "root".into();
        assert!(!c.another_thread(&json!({})));
        assert!(!c.another_thread(&json!({ "threadId": "root" })));
        assert!(c.another_thread(&json!({ "threadId": "sub" })));
    }
}
