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
//! leads the first prompt of each native session; Antigravity takes it at the
//! rank of the system prompt. Only `MiniMax Code` steers (its
//! `mcode/session/steer` extension); no ACP agent has a native goal.
//!
//! Antigravity alone (`antigravity`, #1629) also wakes by itself between
//! prompts. What it does then is a turn of its own: a prompt committed
//! meanwhile waits for its end, so that each text keeps its one owner. ACP
//! does not say what a text answers. The agent ends a prompt once the work of
//! it in the background is over, daemons apart, so text that comes while a
//! prompt is open is its answer unless another asker has a daemon here, or a
//! turn that did not end in order; then it is kept.

#![forbid(unsafe_code)]

mod antigravity;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use daimon_adapter_kit::{
    Backend, End, Journal, Kit, Msg, Native, Offer, OpenReq, Proc, Server, SteerAnswer, Transport,
};
use daimon_core::contract::{Capabilities, InterruptSupport, TurnInput};
use daimon_core::ids::{AttemptId, ConversationId};
use daimon_core::model::{EarlyStop, Spend};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use antigravity::Asker;

const START: Duration = Duration::from_secs(60);
const AGENTS: [&str; 5] = ["qwen", "goose", "antigravity", "muse", "minimax"];
/// The protocol has no end for a turn the agent starts itself. It is over once
/// nothing runs and nothing came for this long: after a message, and after a
/// tool or a thought, which the model still has to follow up.
const QUIET: Duration = Duration::from_secs(3);
const THINKING: Duration = Duration::from_secs(20);

/// A turn the agent started itself.
struct Outside {
    tools: HashSet<String>,
    at: Instant,
    quiet: Duration,
}

/// What may have left work in the background of this session.
#[derive(Default)]
enum Origin {
    /// No turn ran a tool.
    #[default]
    Nothing,
    /// One turn did: its first tool.
    Turn(String),
    /// Several did, or turns of an earlier process may have.
    Unknown,
}

impl Origin {
    fn tool(&self) -> Option<String> {
        match self {
            Self::Turn(tool) => Some(tool.clone()),
            Self::Nothing | Self::Unknown => None,
        }
    }
}

/// What the agent may do when it asks.
#[derive(Default)]
enum Grants {
    /// Nothing: its session is not set up.
    #[default]
    Nothing,
    /// Everything: the owner listed no MCP servers.
    All,
    /// Its own tools, and those of the servers it runs with.
    Listed(Vec<Server>),
}

/// What a prompt may have at work in the session.
#[derive(Serialize, Deserialize)]
struct Left {
    /// None when it is not known.
    asker: Option<Asker>,
    /// Its prompt is open. Where a worker finds this in the file, the one that
    /// wrote it did not see the end, or could not write it.
    #[serde(default)]
    open: bool,
    /// It did not end in order, so its work in the background may go on.
    unfinished: bool,
    /// Its tool calls that outlive any prompt.
    daemons: HashSet<String>,
}

#[derive(Default)]
struct Acp {
    antigravity: bool,
    conversation: String,
    /// The `_meta` that carries the standing identity.
    meta: Value,
    /// The model in use, by the agent's own configuration.
    model: String,
    grants: Grants,
    http: bool,
    outside: Option<Outside>,
    /// The committed prompt that waits for the end of that turn, and whether
    /// an interrupt took it back.
    held: Option<String>,
    withdrawn: bool,
    origin: Origin,
    turn_ran_tool: bool,
    /// Of the turn in hand, and of those before it. Kept in `left_path`.
    now: Option<Left>,
    left: Vec<Left>,
    left_path: PathBuf,
    /// The file could not be written since they changed.
    left_unsaved: bool,
    /// The messages of the agent's own turns, each with the tool its turn is of.
    own_messages: HashMap<String, Option<String>>,
    images: Vec<Value>,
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

/// Beside the journal of the session.
fn left_path(kit: &Kit, session: &str) -> PathBuf {
    Journal::path(&kit.args.state_dir, session).with_extension("left")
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

    /// Answers a request of the agent; true when that lets a tool run.
    fn answer_request(&mut self, v: &Value) -> bool {
        let mut granted = false;
        let reply = if v["method"] == "session/request_permission" {
            let call = &v["params"]["toolCall"];
            let allow = match &self.grants {
                Grants::Nothing => false,
                Grants::All => true,
                Grants::Listed(servers) => antigravity::allowed(call, servers),
            };
            let (once, any) = if allow {
                ("allow_once", "allow")
            } else {
                ("reject_once", "reject")
            };
            let options = v["params"]["options"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let pick = options.iter().find(|o| o["kind"] == once).or_else(|| {
                options
                    .iter()
                    .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with(any)))
            });
            granted = allow && pick.is_some();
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
        granted
    }

    /// The parameters of a `session/new` or `session/load`, and the MCP
    /// servers in them.
    fn session_params(&self, kit: &Kit, cwd: &str) -> (Value, Offer) {
        let conversation = ConversationId::new(&self.conversation);
        let mut offer = kit.mcp_servers(&kit.args.profile, &self.mcp, &conversation);
        let mut servers = Vec::new();
        for s in offer.servers.clone() {
            match s.transport {
                Transport::Stdio { command, args } => servers
                    .push(json!({ "name": s.name, "command": command, "args": args, "env": [] })),
                Transport::Http { url } if self.http => servers
                    .push(json!({ "type": "http", "name": s.name, "url": url, "headers": [] })),
                Transport::Http { .. } => {
                    offer.leave_out(&s.name, "the agent takes no MCP server over HTTP");
                }
            }
        }
        let mut params = json!({ "cwd": cwd, "mcpServers": servers });
        if !self.meta.is_null() {
            params["_meta"] = self.meta.clone();
        }
        (params, offer)
    }

    /// The agent runs the session with these servers; `state` is its answer.
    fn serving(&mut self, kit: &mut Kit, offer: &Offer, state: Value) -> Result<(), String> {
        kit.mcp_applied(offer);
        self.grants = match kit.args.servers {
            Some(_) => Grants::Listed(offer.servers.clone()),
            None => Grants::All,
        };
        if self.antigravity {
            self.configure(kit, state)?;
        }
        Ok(())
    }

    /// Selects the model and the effort of the adapter's configuration, and
    /// reads them back.
    fn configure(&mut self, kit: &mut Kit, mut state: Value) -> Result<(), String> {
        fn selected<'a>(state: &'a Value, category: &str) -> Option<&'a Value> {
            let mut of = state["configOptions"]
                .as_array()?
                .iter()
                .filter(|o| o["category"] == category);
            of.next().filter(|_| of.next().is_none())
        }
        let wanted: Vec<(&str, String)> = [("model", "model"), ("thought_level", "effort")]
            .into_iter()
            .filter_map(|(category, key)| Some((category, kit.args.option(key)?.to_string())))
            .collect();
        for (category, value) in &wanted {
            let option = selected(&state, category)
                .ok_or_else(|| format!("the agent names no {category} to select"))?;
            if option["currentValue"] != json!(value) {
                let params =
                    json!({ "sessionId": self.session, "configId": option["id"], "value": value });
                state = self
                    .call(kit, "session/set_config_option", &params, START)
                    .map_err(|e| format!("session/set_config_option {category}={value}: {e}"))?;
            }
        }
        for (category, value) in &wanted {
            let now = selected(&state, category).map(|o| &o["currentValue"]);
            if now != Some(&json!(value)) {
                return Err(format!("the agent did not select {category} {value}"));
            }
        }
        self.model = selected(&state, "model")
            .and_then(|o| o["currentValue"].as_str())
            .unwrap_or_default()
            .into();
        Ok(())
    }

    fn start(&mut self, kit: &mut Kit, cwd: &Path, identity: Option<&str>) -> Result<(), String> {
        self.check_own_servers(kit, cwd)?;
        let mut extra = Vec::new();
        if self.antigravity && kit.args.servers.is_some() {
            extra.push("--include-default-customizations=false".to_string());
        }
        let p = kit.spawn(&extra, cwd)?;
        self.grants = Grants::Nothing;
        self.proc = Some(p);
        let init = self
            .call(kit, "initialize", &json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false } }), START)
            .map_err(|e| format!("initialize: {e}"))?;
        if init["protocolVersion"] != 1 {
            return Err("ACP v1 required".into());
        }
        self.can_load = init["agentCapabilities"]["loadSession"] == true;
        self.http = init["agentCapabilities"]["mcpCapabilities"]["http"] == true;
        if self.antigravity {
            antigravity::supported(&init)?;
        }
        if let Some(text) = identity.filter(|_| self.antigravity) {
            self.meta = antigravity::identity(&init, text)?;
        }
        Ok(())
    }

    fn check_own_servers(&self, kit: &Kit, cwd: &Path) -> Result<(), String> {
        let own = self.antigravity && kit.args.servers.is_some();
        match own
            .then(|| antigravity::own_servers(&kit.args, cwd))
            .flatten()
        {
            Some(path) => Err(format!(
                "the owner selected the MCP servers, and the agent would start others too: {}",
                path.display()
            )),
            None => Ok(()),
        }
    }

    fn load(&mut self, kit: &mut Kit, cwd: &str, timeout: Duration) -> Result<(), Value> {
        self.history.clear();
        let (mut params, offer) = self.session_params(kit, cwd);
        params["sessionId"] = json!(self.session);
        let r = self.call(kit, "session/load", &params, timeout);
        self.user_count = self.history.len() as u64;
        self.serving(kit, &offer, r?)
            .map_err(|e| json!({ "message": e }))
    }

    /// Loads the session in a new process.
    fn reload(&mut self, kit: &mut Kit, cwd: &str) -> Result<(), Value> {
        self.origin = Origin::Unknown;
        self.outside = None;
        self.own_messages.clear();
        self.load(kit, cwd, START)
    }

    fn send_prompt(&mut self, text: &str) -> Result<(), String> {
        if let Some(now) = &mut self.now {
            now.open = true;
            if let Err(e) = self.save_left() {
                self.now = None;
                return Err(e);
            }
        }
        self.user_count += 1;
        let id = self.next("p");
        self.prompt = Some((id.clone(), text.to_string()));
        self.message.clear();
        self.message_id = None;
        self.started = false;
        self.turn_ran_tool = false;
        let mut blocks = vec![json!({ "type": "text", "text": text })];
        blocks.append(&mut self.images);
        let v = json!({ "jsonrpc": "2.0", "id": id, "method": "session/prompt",
                        "params": { "sessionId": self.session, "prompt": blocks } });
        if self.send(&v) {
            Ok(())
        } else {
            Err("the agent does not read".into())
        }
    }

    /// Text, tools and thoughts, in a turn of ours or of the agent's own.
    fn activity(&mut self, u: &Value, out: &mut Vec<Native>) {
        let kind = u["sessionUpdate"].as_str().unwrap_or_default();
        match kind {
            "agent_message_chunk" => {
                let id = u["messageId"].as_str().map(str::to_string);
                if self.message_id.is_some() && id.is_some() && id != self.message_id {
                    self.end_message(out);
                }
                self.message_id = id;
                self.message
                    .push_str(u["content"]["text"].as_str().unwrap_or_default());
                out.push(match self.owned(self.message.clone()) {
                    Native::Part(text) => Native::Text(text),
                    _ => Native::Busy,
                });
            }
            "tool_call" | "tool_call_update" => {
                let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
                if kind == "tool_call" {
                    // A tool call closes the message written before it.
                    self.end_message(out);
                }
                out.push(Native::Work(Spend {
                    tokens: 0,
                    seconds: 0,
                }));
                if kind == "tool_call" && self.prompt.is_some() {
                    // ACP can refuse a tool only where the agent asks for
                    // permission, and without a reason: the agent reads
                    // it as the person's own refusal.
                    out.push(Native::Unrefused);
                    self.may_leave_work(&id);
                }
                self.note_daemon(u);
                let over = matches!(u["status"].as_str(), Some("completed" | "failed"));
                if !over || kind == "tool_call" {
                    out.push(Native::ToolStart(id.clone()));
                }
                if over {
                    out.push(Native::ToolEnd(id));
                }
            }
            "agent_thought_chunk" | "plan" => out.push(Native::Busy),
            _ => {}
        }
    }

    /// The open prompt runs this tool, or may: it can leave work that reports
    /// later.
    fn may_leave_work(&mut self, tool: &str) {
        if std::mem::replace(&mut self.turn_ran_tool, true) {
            return;
        }
        self.origin = match self.origin {
            Origin::Nothing => Origin::Turn(tool.into()),
            _ => Origin::Unknown,
        };
    }

    /// A tool call of the open prompt, as far as it is told yet.
    fn note_daemon(&mut self, call: &Value) {
        let Some(now) = self.now.as_mut().filter(|_| self.prompt.is_some()) else {
            return;
        };
        let id = call["toolCallId"].as_str().unwrap_or_default();
        let changed = match antigravity::is_daemon(call) {
            Some(true) => now.daemons.insert(id.into()),
            Some(false) => now.daemons.remove(id),
            None => false,
        };
        if changed {
            let _ = self.save_left();
        }
    }

    /// The open prompt is over. `unfinished`: not in order, and its work in
    /// the background may go on.
    fn prompt_over(&mut self, unfinished: bool) {
        self.prompt = None;
        if let Some(now) = self.now.take() {
            self.left.push(Left {
                open: false,
                unfinished,
                ..now
            });
            self.left.retain(|l| l.unfinished || !l.daemons.is_empty());
            let _ = self.save_left();
        }
    }

    /// Writes it whole. Where that fails the last one stays, and it says no
    /// less than there is: it was written before the prompt it has open was
    /// sent. This worker tries again (`tick`).
    fn save_left(&mut self) -> Result<(), String> {
        let left: Vec<&Left> = self.left.iter().chain(&self.now).collect();
        let tmp = self.left_path.with_extension("left-tmp");
        let saved = std::fs::write(&tmp, json!(left).to_string())
            .and_then(|()| std::fs::rename(&tmp, &self.left_path))
            .map_err(|e| format!("{}: {e}", self.left_path.display()));
        if let Err(e) = &saved
            && !self.left_unsaved
        {
            eprintln!("{e}");
        }
        self.left_unsaved = saved.is_err();
        saved
    }

    /// Every session has this file from its start. Without it nobody knows
    /// whose daemon may report here, so no text could be given to anyone.
    fn read_left(&mut self) -> Result<(), String> {
        self.left = std::fs::read(&self.left_path)
            .map_err(|e| e.to_string())
            .and_then(|left| serde_json::from_slice(&left).map_err(|e| e.to_string()))
            .map_err(|e| {
                format!(
                    "nobody knows whose background work this session has: {}: {e}; once it has none, \
                     its owner can write [] there",
                    self.left_path.display()
                )
            })?;
        for l in self.left.iter_mut().filter(|l| l.open) {
            // It may have started a daemon that nobody could write down.
            l.open = false;
            l.unfinished = true;
            l.daemons.insert("unknown".into());
        }
        Ok(())
    }

    /// The message being written, as text of the turn it is proven to be of.
    /// With a prompt open that is the prompt's only when no other asker has
    /// anything at work in the session.
    fn owned(&self, text: String) -> Native {
        if !self.antigravity || self.prompt.is_none() {
            return Native::Part(text);
        }
        let own = self.message_id.as_ref();
        if let Some(tool) = own.and_then(|id| self.own_messages.get(id)) {
            let tool = tool.clone();
            return Native::Elsewhere { tool, text };
        }
        let asker = self.now.as_ref().and_then(|now| now.asker.as_ref());
        let other = |l: &Left| l.asker.is_none() || l.asker.as_ref() != asker;
        if self.left.iter().any(other) {
            Native::Elsewhere { tool: None, text }
        } else {
            Native::Part(text)
        }
    }

    /// The message being written is whole.
    fn end_message(&mut self, out: &mut Vec<Native>) {
        let text = std::mem::take(&mut self.message);
        if !text.trim().is_empty() {
            out.push(self.owned(text));
        }
    }

    /// The open prompt ends without an answer: a message cut by that stays a
    /// draft of it, unless it is not proven to be its own.
    fn cut_message(&mut self, out: &mut Vec<Native>) {
        if matches!(self.owned(String::new()), Native::Elsewhere { .. }) {
            self.end_message(out);
        }
    }

    /// The agent works on our prompt: it reached the model.
    fn reached(&mut self, out: &mut Vec<Native>) {
        if let Some((_, prompt)) = self.prompt.as_ref().filter(|_| !self.started) {
            out.push(Native::Prompted(prompt.clone()));
            self.started = true;
        }
    }

    /// An update with no prompt open: the agent's own turn.
    fn own_turn(&mut self, u: &Value, out: &mut Vec<Native>) {
        let kind = u["sessionUpdate"].as_str().unwrap_or_default();
        let quiet = match kind {
            "agent_message_chunk" => QUIET,
            "tool_call" | "tool_call_update" | "agent_thought_chunk" | "plan" => THINKING,
            _ => return,
        };
        if self.outside.is_none() {
            if kind == "tool_call_update" {
                // The rest of an earlier turn's tool, or of a cancelled one.
                return;
            }
            self.message.clear();
            self.message_id = None;
            out.push(Native::Woken(self.origin.tool()));
        }
        if let Some(id) = u["messageId"].as_str() {
            self.own_messages.insert(id.into(), self.origin.tool());
        }
        let o = self.outside.get_or_insert_with(|| Outside {
            tools: HashSet::new(),
            at: Instant::now(),
            quiet,
        });
        o.at = Instant::now();
        o.quiet = quiet;
        let id = u["toolCallId"].as_str().unwrap_or_default();
        match u["status"].as_str() {
            Some("completed" | "failed") => {
                o.tools.remove(id);
            }
            _ if kind == "tool_call" => {
                o.tools.insert(id.to_string());
            }
            _ => {}
        }
        self.activity(u, out);
    }

    fn end_own_turn(&mut self, out: &mut Vec<Native>) {
        if self.outside.take().is_some() {
            self.end_message(out);
            out.push(Native::Ended(End::Completed));
        }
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
            attachments: if profile == "antigravity" {
                antigravity::IMAGES.map(String::from).to_vec()
            } else {
                Vec::new()
            },
            ..Capabilities::default()
        })
    }

    /// Antigravity keeps that promise by not starting where it would find
    /// servers of its own.
    fn takes_mcp_servers(&self, profile: &str) -> bool {
        profile == "antigravity"
    }

    fn identity_in_prompt(&self) -> bool {
        !self.antigravity
    }

    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        self.antigravity = kit.args.profile == "antigravity";
        self.steer_method = (kit.args.profile == "minimax").then_some("mcode/session/steer");
        self.conversation.clone_from(&req.conversation.0);
        self.workspace = PathBuf::from(&req.workspace);
        self.mcp.clone_from(&req.mcp);
        let ws = self.workspace.clone();
        if let Some(id) = req.native.as_ref().filter(|_| self.antigravity) {
            self.left_path = left_path(kit, id);
            self.read_left()?;
        }
        self.start(kit, &ws, Some(&req.identity))?;
        if let Some(id) = &req.native {
            if !self.can_load {
                return Err("the agent cannot load a session".into());
            }
            self.session.clone_from(id);
            self.reload(kit, &req.workspace)
                .map_err(|e| format!("session/load: {e}"))?;
        } else {
            let (params, offer) = self.session_params(kit, &req.workspace);
            let r = self
                .call(kit, "session/new", &params, START)
                .map_err(|e| format!("session/new: {e}"))?;
            self.session = r["sessionId"]
                .as_str()
                .ok_or("session/new returned no session")?
                .to_string();
            self.serving(kit, &offer, r)?;
            if self.antigravity {
                self.left_path = left_path(kit, &self.session);
                self.left.clear();
                self.save_left()?;
            }
        }
        Ok(self.session.clone())
    }

    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        if self.proc.as_mut().is_some_and(Proc::alive) {
            return Ok(());
        }
        let ws = self.workspace.clone();
        let ready = self.start(kit, &ws, None).and_then(|()| {
            self.reload(kit, &ws.display().to_string())
                .map_err(|e| e.to_string())
        });
        if ready.is_err() {
            // A process without the session is never taken for one with it.
            self.kill(kit);
        }
        ready
    }

    fn attach(&mut self, kit: &mut Kit, inputs: &[TurnInput]) -> Result<(), String> {
        if self.antigravity {
            let attached = inputs.iter().flat_map(|i| &i.attachments);
            self.images = antigravity::images(&kit.args, attached)?;
            self.now = Some(Left {
                asker: Asker::of(inputs),
                open: false,
                unfinished: false,
                daemons: HashSet::new(),
            });
            // No prompt whose daemons could not be told later.
            self.save_left()?;
        }
        Ok(())
    }

    fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        if self.outside.is_some() {
            self.held = Some(text.to_string());
            return Ok(());
        }
        self.send_prompt(text)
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
        self.withdrawn |= self.held.take().is_some();
        let v = json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": self.session } });
        self.send(&v);
    }

    fn translate(&mut self, kit: &mut Kit, generation: u64, v: Value) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        if v.get("method").is_some() && v.get("id").is_some() {
            if v["method"] == "session/request_permission" {
                self.reached(&mut out);
            }
            if self.answer_request(&v) && self.prompt.is_some() {
                // Whether the tool ran may never be told.
                out.push(Native::Work(Spend::default()));
                let call = &v["params"]["toolCall"];
                self.may_leave_work(call["toolCallId"].as_str().unwrap_or_default());
                self.note_daemon(call);
            }
            return out;
        }
        if v["method"] == "session/update" {
            let u = &v["params"]["update"];
            if self.prompt.is_none() {
                // Only Antigravity is known to send nothing old here.
                if self.antigravity {
                    self.own_turn(u, &mut out);
                }
                return out;
            }
            let kind = u["sessionUpdate"].as_str().unwrap_or_default();
            if !matches!(
                kind,
                "available_commands_update"
                    | "current_mode_update"
                    | "session_info_update"
                    | "usage_update"
            ) {
                self.reached(&mut out);
            }
            if kind == "user_message_chunk" {
                out.push(Native::Prompted(
                    u["content"]["text"].as_str().unwrap_or_default().into(),
                ));
            }
            self.activity(u, &mut out);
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
            let worked = self.started;
            self.reached(&mut out);
            if let Some(e) = v.get("error") {
                self.cut_message(&mut out);
                self.prompt_over(self.turn_ran_tool);
                out.push(Native::Ended(if self.antigravity {
                    antigravity::refusal(e, worked, &kit.args, &self.model)
                } else {
                    // Refused: the kit reports it before work only when no text or
                    // tool came first, uncertain otherwise.
                    quota(e).unwrap_or(End::Unavailable)
                }));
                return out;
            }
            self.end_message(&mut out);
            let stop = v["result"]["stopReason"].as_str();
            let in_order = matches!(stop, Some("end_turn" | "cancelled"));
            if in_order {
                // The agent waited for the rest of the session's work, or
                // stopped it.
                for l in &mut self.left {
                    l.unfinished = false;
                }
            }
            self.prompt_over(!in_order && self.turn_ran_tool);
            out.push(Native::Ended(match stop {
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
            let mut out = Vec::new();
            self.end_own_turn(&mut out);
            self.cut_message(&mut out);
            if self.prompt.is_some() {
                self.prompt_over(self.started);
            }
            if self.held.take().is_some() {
                // It never left the adapter.
                out.push(Native::Ended(End::Unavailable));
            }
            out.push(Native::Gone);
            return out;
        }
        Vec::new()
    }

    fn tick(&mut self, _kit: &mut Kit) -> Vec<Native> {
        if self.left_unsaved {
            let _ = self.save_left();
        }
        let mut out = Vec::new();
        let over = self
            .outside
            .as_ref()
            .is_some_and(|o| o.tools.is_empty() && o.at.elapsed() > o.quiet);
        if over || self.withdrawn {
            self.end_own_turn(&mut out);
        }
        if std::mem::take(&mut self.withdrawn) {
            out.push(Native::NeverRan);
        } else if self.outside.is_none()
            && let Some(text) = self.held.take()
            && self.send_prompt(&text).is_err()
        {
            out.push(Native::Ended(End::Unavailable));
        }
        out
    }

    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        if !PathBuf::from(workspace).is_dir() {
            return Err(format!("{workspace} is not a directory"));
        }
        if !self.can_load {
            return Err("the agent cannot load its session in another workspace".into());
        }
        if self.outside.is_some() {
            // Its text would be lost among the replayed history.
            return Err("the agent is at work on its own; try again when it is done".into());
        }
        self.check_own_servers(kit, Path::new(workspace))?;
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
