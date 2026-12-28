//! # ACP-family adapter of the Daimon core contract (core-spec A.3, M3)
//!
//! One adapter for the harnesses that speak the Agent Client Protocol v1
//! over standard input and output: Goose (`goose acp`) and Antigravity
//! (`agy acp`). The profile names the agent; the command is the
//! adapter's configuration (`--native`, `--native-arg`). `session/new` or
//! `session/load` opens, `session/prompt` submits after the core's commit,
//! `session/cancel` interrupts, and the controller tools are a per-session
//! MCP server. ACP has no instruction channel, so the standing identity
//! leads the first prompt of each native session; Antigravity takes it at the
//! rank of the system prompt. Neither steers or has a native goal: agy 1.6.0
//! takes a `session/prompt` written while one runs into the running work, but
//! ends the running one with nothing that tells that apart from an empty end
//! of its own, so what a person writes meanwhile waits for the next turn.
//!
//! Antigravity alone (`antigravity`, #1629) also wakes by itself between
//! prompts. What it does then is a turn of its own: a prompt committed
//! meanwhile waits for its end, so that each text keeps its one owner. ACP
//! does not say what a text answers. The agent ends a prompt once the work of
//! it in the background is over, daemons apart, so text that comes while a
//! prompt is open is its answer unless another asker has a daemon here, or a
//! turn that did not end in order; then it is kept.
//!
//! Muse (`muse`, #1631) is in this adapter too, over its own protocol.

#![forbid(unsafe_code)]

mod accounts;
mod antigravity;
mod muse;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use daimon_adapter_kit::{
    Backend, End, Kit, Msg, Native, Offer, OpenReq, Proc, Runs, Server, Transport, Unmoved, Waited,
};
use daimon_core::contract::{Capabilities, InterruptSupport, TurnInput};
use daimon_core::ids::ConversationId;
use daimon_core::model::{EarlyStop, RefusalReason, Spend};
use serde_json::{Value, json};

use accounts::{Accounts, Refusal};
use antigravity::Asker;

const START: Duration = Duration::from_secs(60);
/// The standing rule of the agents that take no message into a running turn:
/// what a person writes meanwhile waits until the agent is at rest, so the
/// words come before the long work.
pub(crate) const SHORT_FIRST: &str = "Before you start a long process or tool, first write a short message the person can read while you work: what you understood and what you will do.";
const AGENTS: [&str; 2] = ["goose", "antigravity"];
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
    /// Several did.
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

/// What a prompt may have at work in the session. It ends with the process of
/// the agent: a session loaded in a new one has no daemon or schedule left
/// (seen with agy 1.5.32, killed and closed).
struct Left {
    /// None when it is not known.
    asker: Option<Asker>,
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
    /// What the agent last confirmed of its options (Antigravity): the one
    /// record of the model and effort in use. Each setter applies at once.
    state: Value,
    /// A setter's effect is not known: no selection is trusted until the
    /// agent confirms it again.
    unsure: bool,
    grants: Grants,
    /// The owner's servers the agent starts from its own configuration: they
    /// are not given again in the session.
    own: Vec<String>,
    http: bool,
    outside: Option<Outside>,
    /// The committed prompt that waits for the end of that turn, and whether
    /// an interrupt took it back.
    held: Option<String>,
    withdrawn: bool,
    origin: Origin,
    turn_ran_tool: bool,
    /// Of the turn in hand, and of those before it.
    now: Option<Left>,
    left: Vec<Left>,
    /// The daemons the agent's own turns started (#1791 review r2): they go
    /// on after those turns, until the process ends, as a prompt's do.
    own_daemons: HashSet<String>,
    /// The tool calls of the open prompt that the agent was allowed to run
    /// and that no update told of since: they may run already, unseen by the
    /// kit's open tools (#1791 review r2).
    granted: HashSet<String>,
    /// The messages of the agent's own turns, each with the tool its turn is of.
    own_messages: HashMap<String, Option<String>>,
    images: Vec<Value>,
    /// The owner's accounts (Antigravity), and why none served last.
    accounts: Option<Accounts>,
    refusal: Option<Refusal>,
    /// The agent refused to open the session as nobody is signed in.
    unsigned: bool,
    proc: Option<Proc>,
    session: String,
    workspace: PathBuf,
    mcp: Vec<String>,
    can_load: bool,
    prompt: Option<String>,
    seq: u64,
    message: String,
    message_id: Option<String>,
    started: bool,
}

fn quota(error: &Value) -> Option<End> {
    let e = error.to_string().to_lowercase();
    if [
        "quota",
        "rate limit",
        "rate_limit",
        "429",
        "usage limit",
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
    /// that arrive meanwhile (a session/load replay) are not the session's
    /// news, and the agent's requests are answered.
    fn call(
        &mut self,
        kit: &mut Kit,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Value, Value> {
        self.ask(kit, method, params, timeout, false)
    }

    /// A request to the live agent: only its answer is taken. What else the
    /// agent sends meanwhile, its end included, stays in order in the stream
    /// for the main loop (`Kit::wait_msg`), with its owner.
    fn ask(
        &mut self,
        kit: &mut Kit,
        method: &str,
        params: &Value,
        timeout: Duration,
        live: bool,
    ) -> Result<Value, Value> {
        let id = self.next("o");
        if !self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })) {
            return Err(json!({ "message": "the agent does not read" }));
        }
        let generation = self.proc.as_ref().map_or(0, |p| p.generation);
        let deadline = Instant::now() + timeout;
        let take = |m: &Msg| match m {
            Msg::Native {
                generation: g,
                value,
            } => {
                *g == generation
                    && (!live || (value["id"] == json!(id) && value.get("method").is_none()))
            }
            _ => false,
        };
        let ends = |m: &Msg| matches!(m, Msg::NativeExit { generation: g } if *g == generation);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match kit.wait_msg(left, take, ends) {
                Waited::Took(Msg::Native { value, .. }) => {
                    if value["id"] == json!(id) && value.get("method").is_none() {
                        return value
                            .get("error")
                            .map_or_else(|| Ok(value["result"].clone()), |e| Err(e.clone()));
                    }
                    if value.get("id").is_some() && value.get("method").is_some() {
                        // No prompt runs here: what it lets start is known
                        // work all the same (#1791 review r5).
                        if self.answer_request(&value) {
                            self.note_daemon(&value["params"]["toolCall"]);
                        }
                    }
                }
                Waited::Took(_) => {}
                Waited::Ended => return Err(json!({ "message": "the agent exited" })),
                Waited::Timeout => {
                    return Err(json!({ "message": format!("no answer to {method}") }));
                }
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
        let mut offer = kit.mcp_servers(&self.mcp, &conversation);
        let mut servers = Vec::new();
        for s in offer.servers.clone() {
            if self.own.contains(&s.name) {
                continue; // the agent starts it itself
            }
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
            self.state = state;
            self.unsure = false;
            let mut models = Vec::new();
            if let Some(option) = selected(&self.state, "model") {
                models.extend(offered(option).into_iter().map(String::from));
                // `agy models` names a model with its effort.
                for level in antigravity::LEVELS {
                    models.extend(offered(option).iter().map(|m| format!("{m}-{level}")));
                }
            }
            kit.report_models(&models);
            self.configure(kit)?;
        }
        Ok(())
    }

    /// Selects the model and the effort of the adapter's configuration, and
    /// reads them back.
    fn configure(&mut self, kit: &mut Kit) -> Result<(), String> {
        let (model, effort) = antigravity::chosen(&kit.args)?;
        let wanted: Vec<(&str, String)> = [("model", model), ("thought_level", effort)]
            .into_iter()
            .filter_map(|(category, value)| Some((category, value?)))
            .collect();
        for (category, value) in &wanted {
            let option = selected(&self.state, category)
                .ok_or_else(|| format!("the agent names no {category} to select"))?;
            // agy 1.6.0 never answers a value it does not offer.
            let offered = offered(option);
            if !offered.is_empty() && !offered.contains(&value.as_str()) {
                return Err(format!(
                    "the agent offers no {category} {value} (it offers {})",
                    offered.join(", ")
                ));
            }
            // Unsure, the agent says again what it runs, even if unchanged.
            if self.unsure || option["currentValue"] != json!(value) {
                let params =
                    json!({ "sessionId": self.session, "configId": option["id"], "value": value });
                match self.ask(kit, "session/set_config_option", &params, START, true) {
                    // Applied at once: what it confirms is what runs now.
                    Ok(state) => self.state = state,
                    Err(e) => {
                        self.unsure = true;
                        return Err(format!("session/set_config_option {category}={value}: {e}"));
                    }
                }
            }
        }
        for (category, value) in &wanted {
            let now = selected(&self.state, category).map(|o| &o["currentValue"]);
            if now != Some(&json!(value)) {
                return Err(format!("the agent did not select {category} {value}"));
            }
        }
        self.unsure = false;
        Ok(())
    }

    /// The model in use, as the agent last confirmed it.
    fn model(&self) -> String {
        let model = self.state["configOptions"].as_array().and_then(|o| {
            o.iter()
                .find(|o| o["category"] == "model")
                .and_then(|o| o["currentValue"].as_str())
        });
        model.unwrap_or_default().to_string()
    }

    fn start(&mut self, kit: &mut Kit, cwd: &Path, identity: Option<&str>) -> Result<(), String> {
        self.check_own_servers(kit, cwd)?;
        self.on_its_plan()?;
        let extra = if self.antigravity {
            antigravity::customizations(&kit.args)?
        } else {
            Vec::new()
        };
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

    /// With the owner's list, the agent starts only where the servers it
    /// would start by itself are some of those the owner selected for it now.
    fn check_own_servers(&mut self, kit: &Kit, cwd: &Path) -> Result<(), String> {
        self.own.clear();
        if !self.antigravity || kit.args.servers.is_none() {
            return Ok(());
        }
        let conversation = ConversationId::new(&self.conversation);
        let offer = kit.mcp_servers(&self.mcp, &conversation);
        // One that signs is never left to the agent's own definition, which
        // has no check before each call.
        let listed = |name: &str| {
            let mut given = offer.selected().iter();
            given.any(|s| s.name == name && !s.signs())
        };
        match antigravity::own_servers(&kit.native_args(), cwd, &listed) {
            Ok(names) => {
                self.own = names;
                Ok(())
            }
            Err(path) => Err(format!(
                "the owner selected the MCP servers, and the agent would start others too: {}",
                path.display()
            )),
        }
    }

    fn load(&mut self, kit: &mut Kit, cwd: &str, timeout: Duration) -> Result<(), Value> {
        let (mut params, offer) = self.session_params(kit, cwd);
        params["sessionId"] = json!(self.session);
        let r = self.call(kit, "session/load", &params, timeout);
        self.serving(kit, &offer, r?)
            .map_err(|e| json!({ "message": e }))
    }

    /// Loads the session in a new process.
    fn reload(&mut self, kit: &mut Kit, cwd: &str) -> Result<(), Value> {
        self.origin = Origin::Nothing;
        self.left.clear();
        self.own_daemons.clear();
        self.granted.clear();
        self.outside = None;
        self.own_messages.clear();
        self.load(kit, cwd, START)
    }

    /// ACP has a code of its own for that nobody is signed in.
    fn not_opened(&mut self, asked: &str, e: &Value) -> String {
        self.unsigned = e["code"] == -32000;
        format!("{asked}: {e}")
    }

    /// Starts the agent, with the session.
    fn wake(&mut self, kit: &mut Kit) -> Result<(), String> {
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

    /// Takes the account for a turn, where the owner named some. The agent ends
    /// if it runs on another one; with work of its own it stays.
    fn choose_account(&mut self, kit: &mut Kit) -> Result<(), String> {
        self.refusal = None;
        let model = antigravity::chosen(&kit.args)?
            .0
            .unwrap_or_else(|| self.model());
        let model = model.as_str();
        let Some(accounts) = self.accounts.as_mut() else {
            return Ok(());
        };
        // What a failed turn left is only in doubt: that keeps no account.
        let at_work = self.outside.is_some()
            || !self.own_daemons.is_empty()
            || self.left.iter().any(|l| !l.daemons.is_empty());
        match accounts.take(&kit.args, model, self.proc.is_some() && at_work) {
            Ok((home, moved)) => {
                kit.native_home = Some(home);
                if moved {
                    self.shutdown(kit);
                }
                Ok(())
            }
            Err(refusal) => {
                self.refusal = Some(refusal);
                Err("no Antigravity account".into())
            }
        }
    }

    /// Read again at the last moment, as its settings can change at any time:
    /// before the agent starts, and before it gets a prompt.
    fn on_its_plan(&self) -> Result<(), String> {
        self.accounts.as_ref().map_or(Ok(()), Accounts::on_its_plan)
    }

    fn send_prompt(&mut self, text: &str) -> Result<(), String> {
        self.on_its_plan()?;
        let id = self.next("p");
        self.prompt = Some(id.clone());
        self.message.clear();
        self.message_id = None;
        self.started = false;
        self.turn_ran_tool = false;
        let mut blocks = vec![json!({ "type": "text", "text": text })];
        blocks.extend(self.images.iter().cloned());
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
                self.granted.remove(&id);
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
            // agy ends each model step with its usage: what the step wrote
            // is whole, also while the turn waits on a command or a subagent.
            "usage_update" if self.antigravity => self.end_message(out),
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
    /// A daemon of a turn of the agent's own is kept as well: it is known
    /// work, which a cancel would end.
    fn note_daemon(&mut self, call: &Value) {
        let daemons = match self.now.as_mut() {
            Some(now) if self.prompt.is_some() => &mut now.daemons,
            _ if self.prompt.is_none() => &mut self.own_daemons,
            _ => return,
        };
        let id = call["toolCallId"].as_str().unwrap_or_default();
        match antigravity::is_daemon(call) {
            Some(true) => {
                daemons.insert(id.into());
            }
            Some(false) => {
                daemons.remove(id);
            }
            None => {}
        }
    }

    /// The open prompt's agent was allowed to run this tool call.
    fn allowed(&mut self, call: &Value, out: &mut Vec<Native>) {
        // Whether the tool ran may never be told.
        out.push(Native::Work(Spend::default()));
        let id = call["toolCallId"].as_str().unwrap_or_default();
        self.may_leave_work(id);
        // It may run now: a cancel would cut it, until an update of it tells
        // the kit that it runs or ended.
        self.granted.insert(id.into());
        self.note_daemon(call);
    }

    /// A request of the agent, answered. A daemon it lets run is known work
    /// from that moment, also when no prompt of ours is open (a turn of the
    /// agent's own): no update may ever tell of it (#1791 review r5).
    fn request(&mut self, v: &Value, out: &mut Vec<Native>) {
        if !self.answer_request(v) {
            return;
        }
        let call = &v["params"]["toolCall"];
        if self.prompt.is_some() {
            self.allowed(call, out);
        } else {
            self.note_daemon(call);
        }
    }

    /// The open prompt is over. `unfinished`: not in order, and its work in
    /// the background may go on.
    fn prompt_over(&mut self, unfinished: bool) {
        self.prompt = None;
        self.granted.clear();
        if let Some(now) = self.now.take() {
            self.left.push(Left { unfinished, ..now });
            self.left.retain(|l| l.unfinished || !l.daemons.is_empty());
        }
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
        if self.prompt.is_some() && !self.started {
            out.push(Native::Echoed);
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

    /// One contract, several harnesses: the profile says which.
    fn listed_as(&self, profile: &str) -> &'static str {
        let named = AGENTS.into_iter().find(|a| *a == profile);
        named.unwrap_or_else(|| self.harness())
    }

    fn capabilities(&self, profile: &str) -> Option<Capabilities> {
        AGENTS.contains(&profile).then(|| Capabilities {
            resume: true,
            interrupt: Some(InterruptSupport::Native),
            // `session/cancel` ends what the prompt runs, its commands and
            // subagents in the background too (agy changelog): so the kit
            // sends it only at rest (`at_rest`).
            interrupt_at_rest: true,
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

    /// agy's model and effort, together (#1846): a model name that names
    /// an effort takes no other one.
    fn check_options(&self, args: &daimon_adapter_kit::Args) -> Result<(), String> {
        if args.profile != "antigravity" {
            return Ok(());
        }
        match antigravity::chosen(args)? {
            (_, Some(e)) if !antigravity::LEVELS.contains(&e.as_str()) => Err(format!(
                "effort {e} is not one of {}",
                antigravity::LEVELS.join(", ")
            )),
            _ => Ok(()),
        }
    }

    fn identity_in_prompt(&self) -> bool {
        !self.antigravity
    }

    fn standing_rule(&self, profile: &str) -> Option<&'static str> {
        AGENTS.contains(&profile).then_some(SHORT_FIRST)
    }

    /// A cancel cuts nothing only while the agent works on our prompt alone:
    /// the agent took it (a cancel of a prompt just written may end it before
    /// any work, #1791 review r2), it is not held back behind a turn of the
    /// agent's own, no tool it was allowed to run may be running unseen, and
    /// nothing goes on in the background (a daemon of any prompt or of the
    /// agent's own turns, or the work of a prompt that did not end in order).
    /// Agy stops all of that at `session/cancel`.
    fn at_rest(&self) -> bool {
        let quiet = |l: &Left| l.daemons.is_empty() && !l.unfinished;
        self.prompt.is_some()
            && self.started
            && self.held.is_none()
            && self.outside.is_none()
            && self.granted.is_empty()
            && self.own_daemons.is_empty()
            && self.now.as_ref().is_none_or(quiet)
            && self.left.iter().all(quiet)
    }

    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        self.antigravity = kit.args.profile == "antigravity";
        self.conversation.clone_from(&req.conversation.0);
        self.workspace = PathBuf::from(&req.workspace);
        self.mcp.clone_from(&req.mcp);
        if self.antigravity {
            self.accounts = Accounts::configured(&mut kit.args)?;
        }
        if let Some(accounts) = self.accounts.as_mut() {
            let model = antigravity::chosen(&kit.args)?.0.unwrap_or_default();
            let home = accounts.open(&kit.args, &model);
            kit.native_home = Some(home.map_err(|_| "no Antigravity account is on its plan only")?);
        }
        let ws = self.workspace.clone();
        self.start(kit, &ws, Some(&req.identity))?;
        if let Some(id) = &req.native {
            if !self.can_load {
                return Err("the agent cannot load a session".into());
            }
            self.session.clone_from(id);
            let loaded = self.reload(kit, &req.workspace);
            loaded.map_err(|e| self.not_opened("session/load", &e))?;
        } else {
            let (params, offer) = self.session_params(kit, &req.workspace);
            let r = self.call(kit, "session/new", &params, START);
            let r = r.map_err(|e| self.not_opened("session/new", &e))?;
            self.session = r["sessionId"]
                .as_str()
                .ok_or("session/new returned no session")?
                .to_string();
            self.serving(kit, &offer, r)?;
        }
        Ok(self.session.clone())
    }

    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        self.choose_account(kit)?;
        if self.proc.as_mut().is_some_and(Proc::alive) {
            // The model and the effort as chosen now (the registry may have
            // changed either) hold before each prompt, or nothing is sent:
            // `configure` changes only what differs.
            return if self.antigravity {
                self.configure(kit)
            } else {
                Ok(())
            };
        }
        self.wake(kit)
    }

    fn elsewhere(&mut self, kit: &mut Kit) -> Result<bool, String> {
        self.revive(kit).map(|()| true)
    }

    fn no_account(&self) -> bool {
        self.unsigned
    }

    fn refusal(&self) -> (RefusalReason, Option<u64>) {
        self.refusal.unwrap_or((RefusalReason::Unavailable, None))
    }

    fn attach(&mut self, kit: &mut Kit, inputs: &[TurnInput]) -> Result<(), String> {
        if self.antigravity {
            let attached = inputs.iter().flat_map(|i| &i.attachments);
            self.images = antigravity::images(&kit.args, attached)?;
            self.now = Some(Left {
                asker: Asker::of(inputs),
                unfinished: false,
                daemons: HashSet::new(),
            });
        }
        Ok(())
    }

    /// It goes out with the next `tick`, once the agent is in no turn of its own.
    fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        self.held = Some(text.to_string());
        Ok(())
    }

    /// An agent over ACP tells of its prompts and tool calls, and of nothing
    /// that outlives them: what it was allowed to leave in the background is
    /// taken to run until its process ends.
    fn runs(&mut self, _kit: &mut Kit) -> Runs {
        let mut runs = Runs::default();
        if self.proc.is_none() {
            return runs;
        }
        if self.prompt.is_some() || self.held.is_some() || self.outside.is_some() {
            runs.works = Some("the agent is in a turn".into());
        } else if !self.granted.is_empty() || !self.own_daemons.is_empty() {
            runs.works = Some("a tool of the agent whose end it did not tell".into());
        }
        let mut left = self.left.iter().chain(&self.now);
        if left.any(|l| l.unfinished || !l.daemons.is_empty()) {
            runs.background =
                vec!["work of an earlier turn whose end the agent does not tell".into()];
        }
        runs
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
            self.request(&v, &mut out);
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
            self.activity(u, &mut out);
            return out;
        }
        let id = v["id"].as_str().unwrap_or_default().to_string();
        if self.prompt.as_ref() == Some(&id) {
            let worked = self.started;
            self.reached(&mut out);
            if let Some(e) = v.get("error") {
                let end = if self.antigravity {
                    let some = self.accounts.is_some();
                    antigravity::refusal(e, worked, &kit.native_args(), &self.model(), some)
                } else {
                    // Refused: the kit reports it before work only when no text or
                    // tool came first, uncertain otherwise.
                    quota(e).unwrap_or(End::Unavailable)
                };
                let model = self.model();
                if let (End::Quota { reset, .. }, Some(accounts)) = (&end, &mut self.accounts) {
                    accounts.refused(&model, *reset);
                    if !worked {
                        self.prompt = None;
                        out.push(Native::Refused(end));
                        return out;
                    }
                }
                self.cut_message(&mut out);
                self.prompt_over(self.turn_ran_tool);
                out.push(Native::Ended(end));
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
            && let Err(e) = self.send_prompt(&text)
        {
            eprintln!("the prompt was not given: {e}");
            out.push(Native::Ended(End::Unavailable));
        }
        out
    }

    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), Unmoved> {
        let refused = |why: &str| Err(why.to_string().into());
        if !PathBuf::from(workspace).is_dir() {
            return refused(&format!("{workspace} is not a directory"));
        }
        if !self.can_load {
            return refused("the agent cannot load its session in another workspace");
        }
        if self.outside.is_some() {
            // Its text would be lost among the replayed history.
            return refused("the agent is at work on its own; try again when it is done");
        }
        self.check_own_servers(kit, Path::new(workspace))?;
        match self.load(kit, workspace, START) {
            Ok(()) => {
                self.workspace = PathBuf::from(workspace);
                Ok(())
            }
            Err(e)
                if e["message"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("no answer")) =>
            {
                // It could still move later: another process has the session
                // where it was.
                self.kill(kit);
                Err(Unmoved::unanswered(START, self.wake(kit)))
            }
            Err(e) => Err(e.to_string().into()),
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

/// The one option of this category an ACP agent gives.
fn selected<'a>(state: &'a Value, category: &str) -> Option<&'a Value> {
    let mut of = state["configOptions"]
        .as_array()?
        .iter()
        .filter(|o| o["category"] == category);
    of.next().filter(|_| of.next().is_none())
}

/// Its values, also those in groups (ACP `SessionConfigSelectGroup`).
fn offered(option: &Value) -> Vec<&str> {
    let mut values = Vec::new();
    for o in option["options"].as_array().into_iter().flatten() {
        match o["options"].as_array() {
            Some(group) => values.extend(group.iter().filter_map(|g| g["value"].as_str())),
            None => values.extend(o["value"].as_str()),
        }
    }
    values
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let muse = args.windows(2).any(|w| w == ["--profile", "muse"]);
    std::process::exit(if muse {
        daimon_adapter_kit::main_with(muse::Muse::default())
    } else {
        daimon_adapter_kit::main_with(Acp::default())
    });
}

#[cfg(test)]
#[path = "../tests/unit/acp.rs"]
mod tests;
