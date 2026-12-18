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
//! rank of the system prompt. Neither has a native goal.
//!
//! Antigravity steers the way it does by itself: a `session/prompt` written
//! while one runs ends that one at once (`end_turn`, with nothing of its own)
//! and the agent carries on with both under the new one, whose end is the
//! turn's (seen with agy 1.6.0). Goose does not steer.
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
    Backend, End, Kit, Msg, Native, Offer, OpenReq, Proc, Server, SteerAnswer, Transport,
};
use daimon_core::contract::{Capabilities, InterruptSupport, TurnInput};
use daimon_core::ids::{AttemptId, ConversationId};
use daimon_core::model::{EarlyStop, RefusalReason, Spend};
use serde_json::{Value, json};

use accounts::{Accounts, Refusal};
use antigravity::Asker;

const START: Duration = Duration::from_secs(60);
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

/// A steer written while the prompt `old` ran.
struct Join {
    old: String,
    attempt: AttemptId,
    /// Text came after the steer was written.
    spoke: bool,
}

#[derive(Default)]
struct Acp {
    antigravity: bool,
    conversation: String,
    /// The `_meta` that carries the standing identity.
    meta: Value,
    /// The model in use, by the agent's own configuration.
    model: String,
    /// What the agent last said of its options (Antigravity).
    state: Value,
    grants: Grants,
    /// The owner's servers the agent starts from its own configuration: they
    /// are not given again in the session.
    own: Vec<String>,
    http: bool,
    /// Steers whose prompt was written over a running one, until that one
    /// ends.
    joining: Vec<Join>,
    /// Steers agy took over the running work with, and whether it wrote
    /// anything since: only that can answer them.
    taken: Vec<(AttemptId, bool)>,
    /// Steers' prompts cancelled because the turn ended before them: what
    /// they still bring is nobody's.
    orphans: Vec<String>,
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
    /// The messages of the agent's own turns, each with the tool its turn is of.
    own_messages: HashMap<String, Option<String>>,
    images: Vec<Value>,
    /// The owner's accounts (Antigravity), and why none served last.
    accounts: Option<Accounts>,
    refusal: Option<Refusal>,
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
                    if value.get("id").is_some() && value.get("method").is_some() {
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
            self.configure(kit)?;
        }
        Ok(())
    }

    /// Selects the model and the effort of the adapter's configuration, and
    /// reads them back.
    fn configure(&mut self, kit: &mut Kit) -> Result<(), String> {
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
        let mut state = self.state.clone();
        let (model, effort) = antigravity::chosen(&kit.args)?;
        let wanted: Vec<(&str, String)> = [("model", model), ("thought_level", effort)]
            .into_iter()
            .filter_map(|(category, value)| Some((category, value?)))
            .collect();
        for (category, value) in &wanted {
            let option = selected(&state, category)
                .ok_or_else(|| format!("the agent names no {category} to select"))?;
            // agy 1.6.0 never answers a value it does not offer.
            let offered = offered(option);
            if !offered.is_empty() && !offered.contains(&value.as_str()) {
                return Err(format!(
                    "the agent offers no {category} {value} (it offers {})",
                    offered.join(", ")
                ));
            }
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
        self.state = state;
        Ok(())
    }

    fn start(&mut self, kit: &mut Kit, cwd: &Path, identity: Option<&str>) -> Result<(), String> {
        self.check_own_servers(kit, cwd)?;
        self.on_its_plan()?;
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

    /// With the owner's list, the agent starts only where the servers it
    /// would start by itself are some of those the owner selected for it now.
    fn check_own_servers(&mut self, kit: &Kit, cwd: &Path) -> Result<(), String> {
        self.own.clear();
        if !self.antigravity || kit.args.servers.is_none() {
            return Ok(());
        }
        let conversation = ConversationId::new(&self.conversation);
        let offer = kit.mcp_servers(&kit.args.profile, &self.mcp, &conversation);
        let listed = |name: &str| offer.selected().iter().any(|s| s.name == name);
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
        self.outside = None;
        self.own_messages.clear();
        self.load(kit, cwd, START)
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
        let Some(accounts) = self.accounts.as_mut() else {
            return Ok(());
        };
        let model = antigravity::chosen(&kit.args)?
            .0
            .unwrap_or_else(|| self.model.clone());
        let model = model.as_str();
        // What a failed turn left is only in doubt: that keeps no account.
        let at_work = self.outside.is_some() || self.left.iter().any(|l| !l.daemons.is_empty());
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
        let mut blocks = vec![json!({ "type": "text", "text": text })];
        blocks.extend(self.images.iter().cloned());
        let id = self.write_prompt(&blocks)?;
        self.prompt = Some(id);
        self.joining.clear();
        self.taken.clear();
        self.orphans.clear();
        self.message.clear();
        self.message_id = None;
        self.started = false;
        self.turn_ran_tool = false;
        Ok(())
    }

    /// Writes a `session/prompt`; its id.
    fn write_prompt(&mut self, blocks: &[Value]) -> Result<String, String> {
        let id = self.next("p");
        let v = json!({ "jsonrpc": "2.0", "id": id, "method": "session/prompt",
                        "params": { "sessionId": self.session, "prompt": blocks } });
        if self.send(&v) {
            Ok(id)
        } else {
            Err("the agent does not read".into())
        }
    }

    /// The answer to a prompt a steer was written over. agy ends it at once,
    /// with `end_turn` and nothing written since, when it takes the steer
    /// into the running work (1.6.0); the prompt it is now is the steer's.
    /// Any other end (an error, another stop reason, text written after the
    /// steer) is the turn's own end: the steers written after it are unknown,
    /// and their prompts cancelled and not heard. A steer's own prompt
    /// refused first was not taken: the earlier one is the turn's again.
    fn joined(&mut self, id: &str, v: &Value, out: &mut Vec<Native>) -> bool {
        if self.orphans.iter().any(|o| o == id) {
            self.orphans.retain(|o| o != id);
            return true;
        }
        if let Some(i) = self.joining.iter().position(|j| j.old == id) {
            let taken = v["result"]["stopReason"] == "end_turn" && !self.joining[i].spoke;
            if taken {
                let j = self.joining.remove(i);
                self.taken.push((j.attempt, false));
                return true;
            }
            let newer = self.joining.split_off(i);
            self.orphans.extend(self.prompt.take());
            self.orphans
                .extend(newer.iter().skip(1).map(|j| j.old.clone()));
            for j in newer {
                out.push(Native::SteerAck {
                    attempt: j.attempt,
                    answer: SteerAnswer::Unknown,
                });
            }
            self.prompt = Some(id.to_string());
            let cancel = json!({ "jsonrpc": "2.0", "method": "session/cancel",
                                 "params": { "sessionId": self.session } });
            self.send(&cancel);
            return false; // the turn ends with this answer
        }
        let refused = v.get("error").is_some() && self.prompt.as_deref() == Some(id);
        if let Some(j) = self.joining.pop_if(|_| refused) {
            self.prompt = Some(j.old);
            out.push(Native::SteerAck {
                attempt: j.attempt,
                answer: SteerAnswer::Declined,
            });
            return true;
        }
        false
    }

    /// The turn ends: each steer still open gets its one answer. One agy took
    /// in is joined only if agy wrote something after it.
    fn settle_steers(&mut self, out: &mut Vec<Native>) {
        let open = std::mem::take(&mut self.joining)
            .into_iter()
            .map(|j| (j.attempt, false));
        for (attempt, said) in std::mem::take(&mut self.taken).into_iter().chain(open) {
            let answer = if said {
                SteerAnswer::Joined
            } else {
                SteerAnswer::Unknown
            };
            out.push(Native::SteerAck { attempt, answer });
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
                self.joining.iter_mut().for_each(|j| j.spoke = true);
                self.taken.iter_mut().for_each(|(_, said)| *said = true);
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
    fn note_daemon(&mut self, call: &Value) {
        let Some(now) = self.now.as_mut().filter(|_| self.prompt.is_some()) else {
            return;
        };
        let id = call["toolCallId"].as_str().unwrap_or_default();
        match antigravity::is_daemon(call) {
            Some(true) => {
                now.daemons.insert(id.into());
            }
            Some(false) => {
                now.daemons.remove(id);
            }
            None => {}
        }
    }

    /// The open prompt is over. `unfinished`: not in order, and its work in
    /// the background may go on.
    fn prompt_over(&mut self, unfinished: bool) {
        self.prompt = None;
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

    fn capabilities(&self, profile: &str) -> Option<Capabilities> {
        AGENTS.contains(&profile).then(|| Capabilities {
            resume: true,
            interrupt: Some(InterruptSupport::Native),
            acceptance_receipt: true,
            work_receipt: true,
            controller_tools: true,
            steer: profile == "antigravity",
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
        }
        Ok(self.session.clone())
    }

    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        self.choose_account(kit)?;
        if self.proc.as_mut().is_some_and(Proc::alive) {
            let other = antigravity::chosen(&kit.args)?
                .0
                .is_some_and(|m| m != self.model);
            return if self.antigravity && other {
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

    /// Antigravity: a new `session/prompt` in the running one, as the agent
    /// takes a message written while it works. Only into a prompt of ours
    /// that is open, never into a turn of the agent's own.
    fn steer(&mut self, _kit: &mut Kit, attempt: &AttemptId, text: &str) -> Result<(), String> {
        let Some(open) = self.prompt.clone().filter(|_| self.antigravity) else {
            return Err("no prompt of ours is open".into());
        };
        self.on_its_plan()?;
        let id = self.write_prompt(&[json!({ "type": "text", "text": text })])?;
        self.joining.push(Join {
            old: open,
            attempt: attempt.clone(),
            spoke: false,
        });
        self.prompt = Some(id);
        Ok(())
    }

    /// agy runs a prompt written after its turn ended as a new turn: a steer
    /// of the adapter's own, not a person's, is not worth that.
    fn steers_words(&self) -> bool {
        !self.antigravity
    }

    /// It goes out with the next `tick`, once the agent is in no turn of its own.
    fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        self.held = Some(text.to_string());
        Ok(())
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
            if self.prompt.is_none() && !self.orphans.is_empty() {
                return out;
            }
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
        if self.joined(&id, &v, &mut out) {
            return out;
        }
        if self.prompt.as_ref() == Some(&id) {
            let worked = self.started;
            self.reached(&mut out);
            self.settle_steers(&mut out);
            if let Some(e) = v.get("error") {
                let end = if self.antigravity {
                    let some = self.accounts.is_some();
                    antigravity::refusal(e, worked, &kit.native_args(), &self.model, some)
                } else {
                    // Refused: the kit reports it before work only when no text or
                    // tool came first, uncertain otherwise.
                    quota(e).unwrap_or(End::Unavailable)
                };
                if let (End::Quota { reset, .. }, Some(accounts)) = (&end, &mut self.accounts) {
                    accounts.refused(&self.model, *reset);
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
            // A steer not answered yet stays without an answer: unknown.
            self.settle_steers(&mut out);
            self.orphans.clear();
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    let muse = args.windows(2).any(|w| w == ["--profile", "muse"]);
    std::process::exit(if muse {
        daimon_adapter_kit::main_with(muse::Muse::default())
    } else {
        daimon_adapter_kit::main_with(Acp::default())
    });
}
