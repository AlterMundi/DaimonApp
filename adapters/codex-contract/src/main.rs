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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use daimon_adapter_kit::{
    Args, Backend, BackgroundTask, CONTROLLER, End, Handed, Kit, Native, Offer, OpenReq, Picture,
    Proc, RESTORE_HOOK_S, Runs, Server, SteerAnswer, Transport, Unmoved, UsageWindow, bridge,
};
use daimon_core::contract::{
    BackgroundSupport, Capabilities, CompactionSupport, ControllerOp, GoalView, InterruptSupport,
    NativeGoal, TaskEnded,
};
use daimon_core::ids::{AttemptId, ConversationId};
use daimon_core::model::GoalStatus;
use daimon_core::model::Spend;
use serde_json::{Value, json};

const START: Duration = Duration::from_secs(30);
/// How deep subagents may start others: one of a subagent, at the least.
const DEPTH: u64 = 2;
/// How long Codex has to say what it runs, for each question.
const LOOK: Duration = Duration::from_secs(3);
/// How long a thread held by another Codex process is waited for.
const WRITER_WAIT: Duration = Duration::from_secs(10);
/// Codex says that it has no history of this thread (0.177.4).
fn no_rollout(error: &Value, thread: &str) -> bool {
    error["code"] == -32600
        && error["message"].as_str() == Some(&format!("no rollout found for thread id {thread}"))
}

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
    /// The hook that waits after a compaction, by its token.
    restore: Option<(String, Sender<Value>)>,
    /// This Codex runs that hook.
    waits: bool,
    /// A compaction is told twice, by its item and by that hook, in either
    /// order, and Codex may run the hooks of several after the last: how many
    /// each of the two told alone so far.
    noticed: usize,
    hooked: usize,
    /// This Codex tells a compaction as an item: its older notice of the same
    /// one says nothing new.
    itemized: bool,
    /// This process runs our `SubagentStart` hook.
    gives_subagents: bool,
    /// The thread was resumed, so it keeps the standing identity it has.
    resumed: bool,
    /// The thread is being opened elsewhere: only its `cwd` confirms that.
    moves: bool,
    /// Where Codex keeps the thread's rollout (`thread.path`), once known.
    rollout: Option<String>,
    /// The standing text replaced the base instructions (identity first), on
    /// start or on resume: nothing more is added to a resumed thread's turns.
    first: bool,
    /// Where the last thread parameters put the standing text, for the
    /// receipt of the operation that carries them.
    placement: daimon_adapter_kit::context::Placement,
    /// The standing text the latest `thread/start` or `thread/resume` sent:
    /// composed from the servers that thread runs with.
    standing: String,
    /// The skills Codex listed for the directory of the latest thread
    /// parameters, for the report once the thread runs.
    skills: Value,
    /// The pictures of this turn's messages, by the text they go with.
    pictures: HashMap<String, Vec<Picture>>,
    /// The turns that run and were not given here, by their thread: a
    /// subagent's, or a continuation that nobody granted.
    others: BTreeMap<String, String>,
    /// The subagents' threads: how each is called, where it is kept and
    /// whether a turn of it runs. Codex reopens nothing when one ends, so the
    /// core tells the session of one that outlived the turn that started it.
    subagents: BTreeMap<String, Subagent>,
    /// The models Codex listed, until they are reported.
    models: Option<Vec<String>>,
}

/// The names in an answer to `model/list`; none where it is not whole.
fn models(answer: &Value) -> Vec<String> {
    if answer["nextCursor"].is_string() {
        return Vec::new();
    }
    let rows = answer["data"].as_array().into_iter().flatten();
    rows.filter_map(|m| m["model"].as_str().map(String::from))
        .collect()
}

/// A thread of the app-server that is not the session's.
#[derive(Default)]
struct Subagent {
    name: Option<String>,
    path: Option<String>,
    runs: bool,
}

impl Subagent {
    fn called(&self, id: &str) -> String {
        match &self.name {
            Some(name) => format!("subagent {name} ({id})"),
            None => format!("subagent {id}"),
        }
    }
}

struct OpenParams {
    conversation: ConversationId,
    identity: String,
    mcp: Vec<String>,
    hook: Hooks,
}

/// Why a Codex that does not list the hook gives nothing back at once.
const NO_HOOK: &str = "this Codex does not run the hook after a compaction";

/// The command lines of our hooks, as given to the app-server and as it
/// lists them.
#[derive(Clone)]
struct Hooks {
    tools: String,
    restore: String,
    subagents: String,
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
    /// The models Codex lists.
    Models,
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

/// How deep its subagents may start others: by default Codex lets none start
/// one. A configuration of its own that allows more stands.
fn depth(read: &Value) -> u64 {
    let own = read["config"]["agents"]["max_depth"].as_u64();
    own.map_or(DEPTH, |n| n.max(DEPTH))
}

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

/// Whether Codex's configuration defines this very server and no other of its
/// name: every layer's definition counts, as starting a thread in an untrusted
/// project trusts it. A definition with anything the owner's has not (a
/// directory, tools turned off) is another one. Not so by URL, where the
/// owner's list selects every tool and has no field for fewer: Codex's stays
/// with those it names, and never with others that some layer names, which
/// the start would bring in.
fn same(read: &Value, server: &Server) -> bool {
    let http = matches!(server.transport, Transport::Http { .. });
    let is = |theirs: &Value| {
        let words = |v: &Value| -> Option<Vec<String>> { serde_json::from_value(v.clone()).ok() };
        let known = theirs.as_object().is_some_and(|t| {
            t.iter().all(|(field, v)| match field.as_str() {
                "command" | "args" | "env" => !http,
                "url" => http,
                "enabled_tools" | "disabled_tools" => {
                    v.is_null() || http && *v == read["config"]["mcp_servers"][&server.name][field]
                }
                "enabled" | "required" | "startup_timeout_sec" | "tool_timeout_sec" => true,
                "environment_id" => v.is_null() || v == "local",
                _ => v.is_null(),
            })
        });
        if let Transport::Http { url } = &server.transport {
            return known && theirs["url"] == json!(url) && server.tools.is_empty();
        }
        let args = match &theirs["args"] {
            Value::Null => Some(Vec::new()),
            args => words(args),
        };
        let env: Option<BTreeMap<String, String>> = match &theirs["env"] {
            Value::Null => Some(BTreeMap::new()),
            env => serde_json::from_value(env.clone()).ok(),
        };
        let (Some(command), Some(args), Some(env)) = (theirs["command"].as_str(), args, env) else {
            return false;
        };
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let env = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        known && server.is_the_same(command, &args, &env)
    };
    let layers = read["layers"].as_array().into_iter().flatten();
    is(&read["config"]["mcp_servers"][&server.name])
        && layers
            .map(|l| &l["config"]["mcp_servers"][&server.name])
            .filter(|theirs| !theirs.is_null())
            .all(is)
}

/// The report of Codex's own answer to `skills/list`. With the owner's list
/// the plugins are off, and their skills with them. A failure is named by its
/// code alone: Codex's words and data may hold anything.
fn skills(listed: Result<Value, Value>, plugins: bool) -> Value {
    let listed = match listed {
        Ok(listed) if listed["data"].is_array() => listed,
        Ok(_) => return json!({ "harness": "codex", "error": "skills/list gave no list" }),
        Err(e) => {
            let code = e["code"].as_i64().map(|c| format!(" (code {c})"));
            let error = format!("skills/list failed{}", code.unwrap_or_default());
            return json!({ "harness": "codex", "error": error });
        }
    };
    let all = |field: &str| -> Vec<Value> {
        let data = listed["data"].as_array().into_iter().flatten();
        data.filter_map(|d| d[field].as_array())
            .flatten()
            .cloned()
            .collect()
    };
    let given = all("skills")
        .into_iter()
        .filter(|s| plugins || s["pluginId"].is_null())
        .map(|s| json!({ "name": s["name"], "scope": s["scope"], "enabled": s["enabled"] }))
        .collect::<Vec<_>>();
    json!({ "harness": "codex", "skills": given, "not_read": all("errors").len() })
}

/// The home Codex is started with: its process has the given environment and
/// no other.
fn home_of(args: &Args) -> Option<PathBuf> {
    let given = |name: &str| {
        let own = args.env.iter().rev().find(|(k, _)| k == name);
        own.map(|(_, v)| PathBuf::from(v))
    };
    given("CODEX_HOME").or_else(|| Some(given("HOME")?.join(".codex")))
}

/// The text of a file of that home that Codex takes, if it has one: a regular
/// file, at most as long as what is asked for and some blanks. Nothing is
/// waited for.
fn taken(file: &Path, most: usize) -> Option<String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut open = std::fs::OpenOptions::new();
    let flags = rustix::fs::OFlags::NONBLOCK.bits().cast_signed();
    let file = open.read(true).custom_flags(flags).open(file).ok()?;
    let most = most as u64 + 4096;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= most)
    {
        return None;
    }
    let mut text = String::new();
    file.take(most + 1).read_to_string(&mut text).ok()?;
    Some(text)
}

/// Whether Codex gives its sessions this same text by itself: the `AGENTS.md`
/// of its home, unless an `AGENTS.override.md` with something in it is there
/// in its place. It reads it again at each start, of an earlier thread too
/// (seen with 0.180.0), so what counts is the file as it is now. The file may
/// have a copy of the `identity` too, which the entry leaves out of `own`.
fn codex_gives(own: &str, identity: &str, home: &Path) -> bool {
    let instead = home.join("AGENTS.override.md");
    if instead.exists() && taken(&instead, 0).is_none_or(|t| !t.trim().is_empty()) {
        return false;
    }
    let same = |t: &str| t.trim() == own.trim();
    taken(&home.join("AGENTS.md"), own.len() + identity.len())
        .is_some_and(|t| same(&t) || same(daimon_core::contract::after_identity(&t, identity)))
}

/// The standing text without the being's own section, which Codex gives.
fn without(mut standing: String, own: std::ops::Range<usize>) -> String {
    // With the blank line before it.
    let from = standing[..own.start].trim_end().len();
    standing.replace_range(from..own.end, "");
    standing
}

/// Places the standing text in a thread's parameters: as its base
/// instructions where identity first applies, else at the start of its
/// developer instructions. What was chosen, for the operation's receipt.
fn place_identity(
    args: &Args,
    version: &str,
    identity: &str,
    p: &mut Value,
) -> Result<daimon_adapter_kit::context::Placement, String> {
    if identity.is_empty() {
        return Ok(daimon_adapter_kit::context::Placement::default());
    }
    let placed = daimon_adapter_kit::context::placement(args, version, "codex", identity)?;
    if let Some(base) = &placed.first {
        p["baseInstructions"] = json!(base);
    } else {
        p["developerInstructions"] = json!(identity);
    }
    Ok(placed)
}

/// The receipt of a `thread/start` or `thread/resume` once the app-server
/// answered it: the base text these parameters actually sent, and whether
/// the request was accepted or refused.
fn record(
    args: &Args,
    version: &str,
    operation: &str,
    params: &Value,
    placement: &daimon_adapter_kit::context::Placement,
    identity: &str,
    outcome: Result<&Value, &Value>,
) {
    let session = params["threadId"]
        .as_str()
        .map(str::to_string)
        .or_else(|| {
            outcome
                .ok()
                .and_then(|r| r["thread"]["id"].as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    daimon_adapter_kit::context::receipt(
        args,
        &daimon_adapter_kit::context::Receipt {
            harness: "codex",
            version,
            operation,
            session: &session,
            placement,
            standing: identity,
            sent: params["baseInstructions"].as_str(),
            outcome: outcome.map(|_| ()).map_err(ToString::to_string),
        },
    );
}

/// What a turn of a resumed thread adds of the standing text: nothing where
/// its base instructions carry it (`first`).
fn resumed_context(resumed: bool, first: bool, identity: &str) -> Option<Value> {
    if !resumed || first || identity.is_empty() {
        return None;
    }
    let value = format!("This replaces any earlier standing identity:\n\n{identity}");
    Some(json!({ "standing_identity": { "value": value, "kind": "application" } }))
}

/// The rollout path a `thread/start` or `thread/resume` answer gives.
fn rollout(answer: &Value) -> Option<String> {
    answer["thread"]["path"]
        .as_str()
        .filter(|p| !p.is_empty())
        .map(str::to_string)
}

/// The text of a user item, as it was given (its pictures left out).
fn user_text(item: &Value) -> String {
    let content = item["content"].as_array().into_iter().flatten();
    content.filter_map(|c| c["text"].as_str()).collect()
}

impl Codex {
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

    /// What Codex says it runs now, over every thread it has loaded (its
    /// subagents too): a turn, and the commands that turns left in background
    /// terminals, which do not show in a thread's status. Asked at this
    /// moment, never remembered; what it does not answer counts as work. The
    /// caller reads what Codex said meanwhile before it believes it.
    fn at_work(&mut self, kit: &mut Kit) -> Runs {
        let mut runs = Runs::default();
        let Some(mut p) = self.proc.take() else {
            return runs;
        };
        if let Err(unknown) = self.look(kit, &mut p, &mut runs) {
            runs.works = Some(unknown);
        }
        self.proc = Some(p);
        if runs.works.is_none() && !self.others.is_empty() {
            runs.works = Some("Codex is in a turn that nobody here gave it".into());
        }
        runs
    }

    fn look(&self, kit: &mut Kit, p: &mut Proc, runs: &mut Runs) -> Result<(), String> {
        let mut ask = |method: &str, params: Value| {
            kit.rpc(p, method, &params, LOOK)
                .map_err(|e| format!("Codex does not say what it runs ({method}: {e})"))
        };
        let mut threads = vec![json!(self.thread)];
        let mut cursor = Value::Null;
        loop {
            let page = ask("thread/loaded/list", json!({ "cursor": cursor }))?;
            let more = page["data"]
                .as_array()
                .ok_or("Codex does not list its threads")?;
            threads.extend(more.iter().filter(|t| **t != self.thread).cloned());
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        for thread in threads {
            let terminals = ask(
                "thread/backgroundTerminals/list",
                json!({ "threadId": thread }),
            )?;
            let terminals = terminals["data"]
                .as_array()
                .ok_or("Codex does not list its background terminals")?;
            let commands = terminals.iter().map(|t| t["command"].as_str());
            runs.background
                .extend(commands.map(|c| c.unwrap_or("a command").chars().take(80).collect()));
            let read = ask("thread/read", json!({ "threadId": thread }))?;
            if !matches!(
                read["thread"]["status"]["type"].as_str(),
                Some("idle" | "notLoaded" | "systemError")
            ) {
                runs.works = Some(if thread == self.thread {
                    "Codex is in a turn it opened by itself".to_string()
                } else {
                    "a subagent of Codex is at work".to_string()
                });
            }
        }
        Ok(())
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

    /// A subagent's turn began or ended.
    fn subagent(&mut self, method: &str, p: &Value) -> Option<Native> {
        let id = p["threadId"].as_str()?;
        let runs = match method {
            "turn/started" => true,
            "turn/completed" => false,
            _ => return None,
        };
        let s = self.subagents.entry(id.to_string()).or_default();
        if std::mem::replace(&mut s.runs, runs) == runs {
            return None;
        }
        if runs {
            return Some(Native::Background(self.running()));
        }
        let ended = TaskEnded {
            task: s.called(id),
            id: Some(id.to_string()),
            status: p["turn"]["status"].as_str().map(String::from),
            exit_code: None,
            path: s.path.clone(),
            untold: false,
        };
        Some(Native::TaskEnded {
            ended,
            heard: false,
            tasks: self.running(),
        })
    }

    /// The subagents at work, as the core is told of them.
    fn running(&self) -> Vec<BackgroundTask> {
        self.subagents
            .iter()
            .filter(|(_, s)| s.runs)
            .map(|(id, s)| BackgroundTask {
                id: id.clone(),
                what: s.called(id),
            })
            .collect()
    }

    /// The app-server is this process from now on. The subagents of an earlier
    /// one ended with it; the core is told when its exit is read
    /// ([`Codex::process_ended`]), which may be after this.
    fn runs_on(&mut self, proc: Option<Proc>) {
        self.proc = proc;
        self.subagents.clear();
        (self.restore, self.noticed, self.hooked) = (None, 0, 0);
    }

    /// The exit of a process of the app-server was read.
    fn process_ended(&mut self, generation: u64) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_some_and(|p| p.generation == generation)
        {
            self.proc = None;
            // Its subagents ended with it.
            let ran = !self.running().is_empty();
            self.subagents.clear();
            let mut out = Vec::new();
            if ran {
                out.push(Native::Background(Vec::new()));
            }
            out.push(Native::Gone);
            return out;
        }
        // One that was replaced before its exit was read: what runs is what
        // the new process runs.
        vec![Native::Background(self.running())]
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
                Some(Pending::Models) => self.models = Some(models(&v["result"])),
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
        if method == "thread/started"
            && let Some(id) = p["thread"]["id"].as_str()
            && !self.thread.is_empty()
            && id != self.thread
        {
            let given = |k: &str| p["thread"][k].as_str().map(String::from);
            let s = self.subagents.entry(id.to_string()).or_default();
            (s.name, s.path) = (given("agentNickname").or(given("name")), given("path"));
            return vec![Native::Busy];
        }
        if let (Some(t), Some(id)) = (p["threadId"].as_str(), p["turn"]["id"].as_str()) {
            let given = self.starting || self.turn.as_deref() == Some(id);
            if method == "turn/started" && (self.another_thread(p) || !given) {
                self.others.insert(t.into(), id.into());
                out.push(Native::Own);
            } else if method == "turn/completed" {
                self.others.remove(t);
            }
        }
        if self.another_thread(p) {
            // A subagent's thread (`spawn_agent`, `followup_task`): its
            // messages, drafts, turns and status are told to the parent
            // agent, never to the person, and say nothing of the parent's
            // turn. Only that the session is at work, as Claude's subagent
            // frames (the parent's own `collabAgentToolCall` and
            // `subAgentActivity` items are its tools).
            out.push(Native::Busy);
            out.extend(self.subagent(method, p));
            return out;
        }
        match method {
            "turn/started" => {
                self.resting = false;
                self.after_turn = false;
                let t = p["turn"]["id"].as_str().unwrap_or_default().to_string();
                if self.starting || self.turn.as_deref() == Some(t.as_str()) {
                    self.starting = false;
                    self.turn = Some(t);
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
                    "contextCompaction" => {
                        self.itemized = true;
                        if self.hooked > 0 {
                            self.hooked -= 1;
                        } else {
                            out.push(Native::Compacted);
                            if self.waits {
                                self.noticed += 1;
                            } else {
                                out.push(Native::NotRestored(NO_HOOK));
                            }
                        }
                    }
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
                if item["type"] == "contextCompaction" {
                    out.push(Native::Compacting(true));
                }
                let tool = !matches!(
                    item["type"].as_str(),
                    Some(
                        "userMessage" | "agentMessage" | "reasoning" | "plan" | "contextCompaction"
                    ) | None
                );
                let id = item["id"].as_str().unwrap_or_default();
                out.extend(tool.then(|| Native::ToolStart(id.to_string())));
                if TOOLS.iter().any(|t| item["type"] == *t) && !self.asked_tools.contains(id) {
                    out.push(Native::Unrefused);
                }
            }
            "thread/tokenUsage/updated" => self.steps += 1,
            "account/rateLimits/updated" => {
                let limits = &p["rateLimits"];
                // Others are of one model or of what the plan does not cover.
                if limits["limitId"].as_str().is_none_or(|id| id == "codex") {
                    let window = |w: &Value| {
                        UsageWindow::now(
                            w["windowDurationMins"].as_u64(),
                            w["usedPercent"].as_f64(),
                            w["resetsAt"].as_u64(),
                        )
                    };
                    let told = [&limits["primary"], &limits["secondary"]];
                    out.push(Native::Usage(told.into_iter().filter_map(window).collect()));
                }
            }
            "thread/compacted" if !self.itemized => out.push(Native::Compacted),
            m if m.starts_with("item/") => out.push(Native::Busy),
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
                    // The end of a turn this adapter interrupted.
                    if self.turn.is_none() && !self.starting {
                        out.push(Native::Ended(End::Completed));
                    }
                    return out;
                }
                self.after_turn = end == End::Completed;
                self.turn = None;
                self.starting = false;
                out.push(Native::Ended(end));
                self.at_rest(&mut out);
            }
            _ => {}
        }
        out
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
        let ours = |command: &str| {
            listed["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|d| d["hooks"].as_array())
                .flatten()
                .find(|h| h["command"] == json!(command) && h["source"] == "sessionFlags")
                .and_then(|h| {
                    let trusted = json!({ "trusted_hash": h["currentHash"] });
                    Some((h["key"].as_str()?.to_string(), trusted))
                })
        };
        let (tools, restore) = (ours(&hook.tools), ours(&hook.restore));
        let subagents = ours(&hook.subagents);
        self.waits = restore.is_some();
        self.gives_subagents = subagents.is_some();
        let trusted: serde_json::Map<String, Value> =
            tools.into_iter().chain(restore).chain(subagents).collect();
        self.trust = if trusted.is_empty() {
            Value::Null
        } else {
            json!(trusted)
        };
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
        let mut offer = kit.mcp_servers(&req.mcp, &req.conversation);
        let mut config = json!({});
        let mut servers = serde_json::Map::new();
        let mut over: Vec<String> = Vec::new();
        let mut p = self.proc.take().ok_or(json!("app-server not running"))?;
        let params = json!({ "cwd": cwd, "includeLayers": true });
        let read = kit.rpc(&mut p, "config/read", &params, timeout);
        self.proc = Some(p);
        let read = &read?;
        config["agents.max_depth"] = json!(depth(read));
        if kit.args.servers.is_some() {
            servers = ambient(read);
            // The two definitions would be merged, the other's variables too.
            for s in offer.servers.clone() {
                if servers.contains_key(&s.name) {
                    let selected = offer.selected().contains(&s);
                    if selected && s.signs() && same(read, &s) {
                        // Codex's own would sign with no check before each
                        // call: ours stands over the very same definition.
                        over.push(s.name.clone());
                    } else if selected && same(read, &s) {
                        // The same server twice: Codex's own stays on, with
                        // the approval the owner's selection gives.
                        servers.insert(
                            s.name.clone(),
                            json!({ "enabled": true, "default_tools_approval_mode": "approve" }),
                        );
                        offer.leave_to_harness(&s.name);
                        let theirs = &read["config"]["mcp_servers"][&s.name];
                        for field in ["enabled_tools", "disabled_tools"] {
                            offer.kept_with(&s.name, field, &theirs[field]);
                        }
                    } else if selected {
                        // Merged, the two would mix their commands and
                        // variables: the owner's is left out, and said, so
                        // that the clash is resolved (one of them renamed or
                        // the other removed) rather than unseen.
                        eprintln!(
                            "MCP server {} of the owner's list is left out: {TAKEN} (even a disabled one); rename one of them or remove Codex's",
                            s.name
                        );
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
        let mut p = self.proc.take().ok_or(json!("app-server not running"))?;
        let listed = kit.rpc(&mut p, "skills/list", &json!({ "cwds": [cwd] }), timeout);
        self.proc = Some(p);
        self.skills = skills(listed, kit.args.servers.is_none());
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
            // Codex may define the same one turned off.
            if over.contains(&s.name) {
                config["enabled"] = json!(true);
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
        // Identity first (kit `context`): the standing text replaces Codex's
        // base instructions ("You are Codex..."), followed by the reviewed
        // appendix of this version and model, on start and on resume alike
        // (Codex takes `baseInstructions` over a resumed thread's recorded
        // ones). Without an appendix it leads the developer instructions,
        // under Codex's own, as before.
        // Composed from the offer as it stands now, what was left out above
        // taken out: the label is told only while its DMK binding is given,
        // the DMK write line only while the curation route is, at a revival
        // too (a fresh offer, the same session).
        let standing = kit
            .standing_for(&offer)
            .unwrap_or_else(|| req.identity.clone());
        // What Codex gives by itself is not in the base text too.
        let home = home_of(&kit.args);
        let given = kit.own_text().zip(home);
        let given = given.filter(|((own, at), home)| {
            let identity = standing.get(..at.start).unwrap_or_default();
            codex_gives(own, identity, home)
        });
        let standing = match given {
            Some(((_, at), _)) => without(standing, at),
            None => standing,
        };
        self.placement =
            place_identity(&kit.args, &kit.version, &standing, &mut p).map_err(|e| json!(e))?;
        if let Some(o) = self.open_req.as_mut() {
            o.identity.clone_from(&standing);
        }
        self.standing = standing;
        self.first = self.placement.first.is_some();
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
        if let Some(h) = self.open_req.as_ref().map(|o| o.hook.clone()) {
            // And what a compaction lost is given before the model goes on:
            // whole, not cut as the output of a hook is by default.
            for (event, matcher, command, timeout, more) in [
                ("PreToolUse", "", h.tools, 3600, ""),
                (
                    "SessionStart",
                    "matcher=\"compact\",",
                    h.restore,
                    RESTORE_HOOK_S,
                    ",additionalContextLimit=0",
                ),
                // Each subagent is given the conversation's project as it
                // starts (#1914).
                ("SubagentStart", "", h.subagents, 30, ""),
            ] {
                let command = json!(command);
                let set = format!(
                    "hooks.{event}=[{{{matcher}hooks=[{{type=\"command\",command={command},timeout={timeout}{more}}}]}}]"
                );
                extra.extend(["-c".into(), set]);
            }
        }
        let mut p = kit.spawn(&extra, cwd)?;
        kit.rpc(&mut p, "initialize", &json!({ "clientInfo": { "name": "daimon-core", "version": env!("CARGO_PKG_VERSION") }, "capabilities": { "experimentalApi": true } }), START)
            .map_err(|e| format!("initialize: {e}"))?;
        p.send(&json!({ "jsonrpc": "2.0", "method": "initialized" }));
        self.runs_on(Some(p));
        // A goal write to an earlier process will never be answered.
        self.goal_inflight = false;
        self.trust_hook(kit, cwd);
        // Answered while the thread runs: no start waits for it.
        kit.report_models(&[]);
        let all = json!({ "limit": 1000, "includeHidden": true });
        let _ = self.send("model/list", &all, Some(Pending::Models));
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
        kit.history_gone = r.as_ref().is_err_and(|e| no_rollout(e, &self.thread));
        // Recorded once the app-server answered, refused included.
        record(
            &kit.args,
            &kit.version,
            "resume",
            &params,
            &self.placement,
            &self.standing,
            r.as_ref(),
        );
        let r = r?;
        // It names where the thread works: one that its app-server had open
        // already stays where it was, whatever was asked (0.177.4, 0.180.0).
        // Of a move that is asked for, only this confirms it.
        let real = |p: &str| Path::new(p).canonicalize().ok();
        let why = match r["cwd"].as_str() {
            Some(at) if at == cwd => None,
            Some(at) if real(at) != real(cwd) || (self.moves && real(at).is_none()) => {
                Some(format!("Codex has the session in {at}, not in {cwd}"))
            }
            None if self.moves => Some("Codex does not say where it has the session".into()),
            _ => None,
        };
        if let Some(why) = why {
            return Err(json!({ "message": why }));
        }
        self.resumed = true;
        self.rollout = rollout(&r).or(self.rollout.take());
        kit.mcp_applied(&offer);
        kit.report("skills.json", &self.skills);
        Ok(())
    }
}

impl Backend for Codex {
    fn harness(&self) -> &'static str {
        "codex"
    }

    /// Seen with Codex 0.177.4, for quota and for a model at capacity.
    fn keeps_refused(&self) -> bool {
        true
    }

    /// A steer's user item is the moment the model reads it.
    fn reports_steer_reads(&self) -> bool {
        true
    }

    fn takes_mcp_servers(&self, _profile: &str) -> bool {
        true
    }
    /// The app server's reasoning efforts (`turn/start`'s `effort`): no
    /// `max` (#1846).
    fn check_options(&self, args: &daimon_adapter_kit::Args) -> Result<(), String> {
        const EFFORTS: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];
        match args.option("effort") {
            Some(e) if !EFFORTS.contains(&e) => {
                Err(format!("effort {e} is not one of {}", EFFORTS.join(", ")))
            }
            _ => Ok(()),
        }
    }

    fn transcript(&self, _kit: &Kit) -> Option<String> {
        self.rollout.clone()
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
            halt: true,
            attachments: vec!["image/*".into()],
            background: Some(BackgroundSupport { wakes: false }),
            compaction: Some(CompactionSupport { at_once: true }),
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
            hook: Hooks {
                tools: bridge::hook_command(&req.helper, &req.socket, "PreToolUse"),
                restore: bridge::hook_command(&req.helper, &req.socket, "SessionStart"),
                subagents: bridge::hook_command(&req.helper, &req.socket, "SubagentStart"),
            },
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
            record(
                &kit.args,
                &kit.version,
                "start",
                &params,
                &self.placement,
                &self.standing,
                r.as_ref(),
            );
            let r = r.map_err(|e| format!("thread/start: {e}"))?;
            self.rollout = rollout(&r);
            self.thread = r["thread"]["id"]
                .as_str()
                .ok_or("thread/start returned no thread")?
                .to_string();
            kit.mcp_applied(&offer);
            kit.report("skills.json", &self.skills);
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
        let resumed = self.resume(kit, &req, &ws.display().to_string(), START);
        if resumed.is_err() {
            // It runs without the thread, and would be taken for the revived
            // one: the next turn starts another and asks again.
            self.kill(kit);
        }
        resumed.map_err(|e| e.to_string())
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
        self.error = None;
        self.turn = None;
        self.asked_tools.clear();
        self.starting = true;
        let mut params = json!({ "threadId": self.thread, "input": self.input(text) });
        if let Some(m) = kit.args.option("model") {
            params["model"] = json!(m);
        }
        // The reasoning effort a person chose for the next turns (#1825).
        if let Some(e) = kit.args.option("effort") {
            params["effort"] = json!(e);
        }
        // Codex gives a thread its developer instructions once: a resumed one
        // goes on with the old ones. It remembers this context by its key and
        // adds it to the thread only when it changed.
        let identity = self.open_req.as_ref().map_or("", |o| &o.identity);
        if let Some(context) = resumed_context(self.resumed, self.first, identity) {
            params["additionalContext"] = context;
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

    fn runs(&mut self, kit: &mut Kit) -> Runs {
        let mut runs = self.at_work(kit);
        if self.proc.is_some() && (self.turn.is_some() || self.starting) {
            runs.works = Some("Codex is in a turn".into());
        }
        runs
    }

    fn runs_program(&self, _kit: &Kit, exe: &Path) -> bool {
        exe.ends_with("codex-code-mode-host")
    }

    fn halt(&mut self, kit: &mut Kit) {
        self.interrupt(kit);
        for (thread, turn) in self.others.clone() {
            let turn = json!({ "threadId": thread, "turnId": turn });
            let _ = self.send("turn/interrupt", &turn, None);
        }
    }

    fn translate(&mut self, kit: &mut Kit, generation: u64, v: Value) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return Vec::new();
        }
        let out = self.frame(&v);
        if let Some(models) = self.models.take() {
            kit.report_models(&models);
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

    /// The process runs our hook: it trusted it when it started.
    fn gives_subagents(&self) -> bool {
        self.gives_subagents
    }

    fn hook(
        &mut self,
        kit: &mut Kit,
        event: &str,
        input: &Value,
        reply: Sender<Value>,
    ) -> Vec<Native> {
        if event == "SessionStart" {
            if input["source"] != "compact" {
                let _ = reply.send(json!({}));
                return Vec::new();
            }
            let token = kit.next_id("compacted");
            // One that nobody answered is let go.
            if let Some((_, before)) = self.restore.replace((token.clone(), reply)) {
                let _ = before.send(json!({}));
            }
            let mut out = Vec::new();
            if self.noticed > 0 {
                self.noticed -= 1;
            } else {
                self.hooked += 1;
                out.push(Native::Compacted);
            }
            out.push(Native::RestoreAsk(token));
            return out;
        }
        if event == "SubagentStart" {
            let given = bridge::subagent_answer(kit.project.as_deref());
            let _ = reply.send(json!({ "output": given }));
            return Vec::new();
        }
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

    fn answer_restore(&mut self, _kit: &mut Kit, token: &str, text: Option<&str>) -> Handed {
        let Some((_, reply)) = self.restore.take_if(|(t, _)| t == token) else {
            return Handed::Nothing("Codex no longer waits for it");
        };
        let output = bridge::restore_answer(text);
        let receipt = text.map(|_| token);
        // The hook's helper says when it passed it on.
        match reply.send(json!({ "output": output, "receipt": receipt })) {
            Ok(()) => Handed::Underway,
            Err(_) => Handed::Nothing("the hook of Codex is gone"),
        }
    }

    fn exited(&mut self, _kit: &mut Kit, generation: u64) -> Vec<Native> {
        self.process_ended(generation)
    }

    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), Unmoved> {
        if !PathBuf::from(workspace).is_dir() {
            return Err(format!("{workspace} is not a directory").into());
        }
        // Another app-server opens the thread there, with that directory's
        // own configuration, as when the session opens.
        let old = std::mem::replace(&mut self.workspace, PathBuf::from(workspace));
        self.shutdown(kit);
        self.moves = true;
        let there = self.revive(kit);
        self.moves = false;
        there.map_err(|why| {
            self.kill(kit);
            self.workspace = old;
            Unmoved::from_open(why, START, self.revive(kit))
        })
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

    #[test]
    fn a_subagent_may_start_another_whatever_the_body_says() {
        let with = |agents: Value| depth(&json!({ "config": { "agents": agents } }));
        assert_eq!(depth(&json!({ "config": {} })), 2);
        assert_eq!((with(json!({ "max_depth": 1 })), with(json!(null))), (2, 2));
        assert_eq!(with(json!({ "max_depth": 6 })), 6);
    }

    /// A person's effort is checked before the entry keeps it (#1846).
    #[test]
    fn the_efforts_codex_takes_are_checked() {
        let with = |effort: &str| daimon_adapter_kit::Args {
            options: vec![("effort".into(), effort.into())],
            ..daimon_adapter_kit::Args::default()
        };
        let b = Codex::default();
        for ok in ["minimal", "low", "medium", "high", "xhigh"] {
            assert!(b.check_options(&with(ok)).is_ok(), "{ok}");
        }
        for refused in ["max", "extreme"] {
            assert!(b.check_options(&with(refused)).is_err(), "{refused}");
        }
        assert!(
            b.check_options(&daimon_adapter_kit::Args::default())
                .is_ok()
        );
    }

    /// What Codex reads by itself from its home is not in the base text too;
    /// only the being's own section is ever left out, and nothing is waited for.
    #[test]
    fn the_own_text_that_codex_reads_is_given_once() {
        let home = std::env::temp_dir().join(format!("codex-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap_or_else(|e| panic!("{e}"));
        let put = |name: &str, text: &str| {
            std::fs::write(home.join(name), text).unwrap_or_else(|e| panic!("{e}"));
        };
        // The identity says the same words: they stay.
        let own = "My story.\n\nIts end.";
        let standing = format!("I am Kit.\n\nMy story.\n\nIts end.\n\n{own}\n\n# This body");
        let from = standing.rfind(own).unwrap_or_default();
        assert_eq!(
            without(standing, from..from + own.len()),
            "I am Kit.\n\nMy story.\n\nIts end.\n\n# This body"
        );
        assert!(
            !codex_gives(own, "I am Kit.", &home),
            "no file of its own there"
        );
        put("AGENTS.md", "My story.\n\nIts end.\n");
        assert!(codex_gives(own, "I am Kit.", &home));
        put("AGENTS.md", "I am Kit.\n\nMy story.\n\nIts end.\n");
        assert!(codex_gives(own, "I am Kit.", &home), "with the identity");
        assert!(!codex_gives(own, "I am Kat.", &home), "with another one");
        put("AGENTS.md", "My story.\n\nI am Kit.\n\nIts end.\n");
        assert!(!codex_gives(own, "I am Kit.", &home), "it is part of it");
        put("AGENTS.md", "My story.\n\nIts end.\n");
        put("AGENTS.override.md", " \n");
        assert!(
            codex_gives(own, "I am Kit.", &home),
            "Codex passes over an empty one"
        );
        put("AGENTS.override.md", "x");
        assert!(
            !codex_gives(own, "I am Kit.", &home),
            "Codex reads the other one"
        );
        let _ = std::fs::remove_file(home.join("AGENTS.override.md"));
        put("AGENTS.md", "My story.\n");
        assert!(!codex_gives(own, "I am Kit.", &home), "another revision");
        put("AGENTS.md", &format!("{own}{}", "x".repeat(8192)));
        assert!(!codex_gives(own, "I am Kit.", &home));
        let _ = std::fs::remove_file(home.join("AGENTS.md"));
        let pipe = std::process::Command::new("mkfifo")
            .arg(home.join("AGENTS.md"))
            .status();
        assert!(pipe.is_ok_and(|s| s.success()) && !codex_gives(own, "I am Kit.", &home));
        let _ = std::fs::remove_dir_all(&home);
        let args = |env: &[(&str, &str)]| Args {
            env: env
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
            ..Args::default()
        };
        assert_eq!(home_of(&args(&[])), None, "nor the adapter's own");
        assert_eq!(home_of(&args(&[("HOME", "/h")])), Some("/h/.codex".into()));
        let both = args(&[("HOME", "/h"), ("CODEX_HOME", "/a")]);
        assert_eq!(home_of(&both), Some("/a".into()));
    }

    /// Identity first: the standing text (identity, orientation, the block of
    /// this body) replaces Codex's base instructions on `thread/start` and on
    /// `thread/resume` alike (both take these parameters), and a resumed
    /// thread's turns add nothing. Without an appendix it leads the developer
    /// instructions, and a resumed thread is told it with each turn.
    #[test]
    fn the_standing_text_replaces_codexs_base_instructions() {
        let base = daimon_core::contract::BaseContext {
            engine: "the new core: daimon-entry".into(),
            conversation_name: Some("BrainStorm".into()),
            dmk_writer: Some("/opt/dmk/bin/dmk".into()),
            ..Default::default()
        };
        let facts = daimon_adapter_kit::context::Facts {
            harness: "codex",
            profile: "app-server",
            version: "codex-cli 0.177.4",
            model: Some("gpt-6.3-astra"),
            conversation: "160773344:492442",
            workspace: "/w",
            ..Default::default()
        };
        let block = daimon_adapter_kit::context::block(&base, &facts);
        let identity =
            daimon_adapter_kit::driver::compose_standing("I am CompAII.", Some(&block), None);
        let args = Args {
            options: vec![("model".into(), "gpt-6.3-astra".into())],
            ..Args::default()
        };
        for resumed in [false, true] {
            let mut p = json!({ "cwd": "/w" });
            let first = place_identity(&args, "codex-cli 0.177.4", &identity, &mut p)
                .unwrap_or_else(|e| panic!("{e}"))
                .first
                .is_some();
            assert!(first);
            let base = p["baseInstructions"]
                .as_str()
                .unwrap_or_else(|| panic!("none"));
            assert!(base.starts_with("I am CompAII.\n\n# This body\n"));
            assert!(base.contains("Model: gpt-6.3-astra."));
            // The DMK line follows the write route; the wrapper is never named.
            assert!(base.contains("This body cannot write memory yet"));
            assert!(!base.contains("/opt/dmk"));
            assert!(!base.contains("You are Codex"));
            assert!(p.get("developerInstructions").is_none());
            assert_eq!(resumed_context(resumed, first, &identity), None);
        }
        // No capture of this model: the developer instructions, as before.
        let other = Args {
            options: vec![("model".into(), "gpt-7-other".into())],
            ..Args::default()
        };
        let mut p = json!({});
        assert!(
            place_identity(&other, "codex-cli 0.177.4", &identity, &mut p)
                .unwrap_or_else(|e| panic!("{e}"))
                .first
                .is_none()
        );
        assert_eq!(p["developerInstructions"], json!(identity));
        assert!(p.get("baseInstructions").is_none());
        let told = resumed_context(true, false, &identity).unwrap_or_else(|| panic!("none"));
        assert!(
            told["standing_identity"]["value"]
                .as_str()
                .unwrap_or_else(|| panic!("none"))
                .ends_with(&identity)
        );
        assert_eq!(resumed_context(false, false, &identity), None);
    }

    /// The answer of Codex 0.177.4 to `skills/list`, reduced to what each
    /// skill is; a plugin's is not given while the plugins are off.
    #[test]
    fn the_skills_are_what_codex_lists() {
        let answer = json!({ "data": [{ "cwd": "/w", "errors": [{ "path": "/w/bad", "message": "m" }],
            "skills": [
                { "name": "pdf", "scope": "user", "enabled": true, "path": "/s/pdf", "pluginId": null },
                { "name": "off", "scope": "system", "enabled": false, "path": "/s/off", "pluginId": null },
                { "name": "extra", "scope": "user", "enabled": true, "path": "/s/x", "pluginId": "p" }] }] });
        let report = skills(Ok(answer.clone()), false);
        assert_eq!(
            report,
            json!({ "harness": "codex", "not_read": 1, "skills": [
                { "name": "pdf", "scope": "user", "enabled": true },
                { "name": "off", "scope": "system", "enabled": false }] })
        );
        assert_eq!(skills(Ok(answer), true)["skills"][2]["name"], "extra");
        // A failure is named by its code alone: Codex's own words and data
        // may hold anything.
        let said = "SYNTHETIC-MARKER".repeat(100);
        let failed = json!({ "code": -32601, "message": said, "data": { "token": said } });
        assert_eq!(
            skills(Err(failed), false),
            json!({ "harness": "codex", "error": "skills/list failed (code -32601)" })
        );
        for odd in [
            json!({ "message": said }),
            json!({ "code": said }),
            json!(said),
        ] {
            assert_eq!(
                skills(Err(odd), false),
                json!({ "harness": "codex", "error": "skills/list failed" })
            );
        }
    }

    #[test]
    fn the_owners_list_can_name_codex() {
        let named = Codex::default().listed_as("app-server");
        assert!(daimon_adapter_kit::HARNESSES.contains(&named));
    }

    /// Codex's own server is the owner's only when nothing differs, in any
    /// layer.
    #[test]
    fn only_the_very_same_server_is_left_to_codex() {
        let given = |launch: &[&str], tools: &[&str]| Server {
            name: "drive".into(),
            transport: Transport::Stdio {
                command: "/adapter".into(),
                args: launch.iter().map(ToString::to_string).collect(),
            },
            tools: tools.iter().map(ToString::to_string).collect(),
        };
        let line = [
            "--env",
            "HOME=/h",
            "--mcp-exec",
            "/usr/bin/env",
            "D=/d",
            "/py",
            "-I",
            "mcp",
        ];
        let ours = given(&line, &[]);
        let theirs = json!({ "command": "/py", "args": ["-I", "mcp"], "env": { "D": "/d" },
            "environment_id": "local", "enabled": true, "tool_timeout_sec": null });
        let read = |config: &Value, layer: &Value| {
            json!({ "config": { "mcp_servers": { "drive": config } },
                "layers": [{ "config": { "mcp_servers": { "drive": layer } } }, { "config": {} }] })
        };
        assert!(same(&read(&theirs, &theirs), &ours));
        for (field, value) in [
            ("command", json!("/other")),
            ("args", json!(["mcp"])),
            ("env", json!({ "D": "/e" })),
            ("env", json!({ "D": "/d", "E": "1" })),
            ("cwd", json!("/x")),
            ("disabled_tools", json!(["t"])),
        ] {
            let mut other = theirs.clone();
            other[field] = value;
            assert!(!same(&read(&other, &other), &ours), "{field}");
            assert!(!same(&read(&theirs, &other), &ours), "a layer's {field}");
        }
        // What the owner's selection adds, Codex's own would not have.
        assert!(!same(&read(&theirs, &theirs), &given(&line, &["t"])));
        let mut secret = vec!["--env-file", "T=/t"];
        secret.extend(line);
        assert!(!same(&read(&theirs, &theirs), &given(&secret, &[])));
        assert!(!same(&json!({ "config": {} }), &ours));

        // One over HTTP: the same address, and nothing else that it says.
        let docs = Server {
            name: "drive".into(),
            transport: Transport::Http {
                url: "https://docs.example/mcp".into(),
            },
            tools: Vec::new(),
        };
        let theirs = json!({ "url": "https://docs.example/mcp" });
        assert!(same(&read(&theirs, &theirs), &docs));
        // With the tools that Codex's own configuration leaves it.
        for field in ["enabled_tools", "disabled_tools"] {
            let mut fewer = theirs.clone();
            fewer[field] = json!(["t"]);
            assert!(same(&read(&fewer, &fewer), &docs), "{field}");
            assert!(
                same(&read(&fewer, &theirs), &docs),
                "a layer without {field}"
            );
            let mut more = theirs.clone();
            more[field] = json!(["t", "u"]);
            assert!(!same(&read(&fewer, &more), &docs), "a layer's {field}");
            assert!(
                !same(&read(&theirs, &more), &docs),
                "only a layer's {field}"
            );
        }
        for (field, value) in [
            ("url", json!("https://other.example/mcp")),
            ("bearer_token_env_var", json!("T")),
            ("command", json!("/py")),
        ] {
            let mut other = theirs.clone();
            other[field] = value;
            assert!(!same(&read(&other, &other), &docs), "{field}");
        }
        assert!(!same(&read(&theirs, &theirs), &ours));
    }

    /// A placement is recorded only once the app-server answered the
    /// operation that carried it, from the parameters actually sent: a
    /// resume refused (another process holds the thread) is a failure, and
    /// the resume that is then accepted is the one placement; choosing the
    /// placement records nothing.
    #[test]
    fn the_placement_is_recorded_after_the_answer() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let args = Args {
            state_dir: dir.path().to_path_buf(),
            options: vec![("model".into(), "gpt-6.3-astra".into())],
            ..Args::default()
        };
        let identity = "I am CompAII.";
        let mut p = json!({ "cwd": "/w" });
        let placed = place_identity(&args, "codex-cli 0.177.4", identity, &mut p)
            .unwrap_or_else(|e| panic!("{e}"));
        let file = dir.path().join("identity-placement.jsonl");
        assert!(!file.exists(), "nothing before an answer");
        p["threadId"] = json!("thread-1");
        let refused = json!("thread is held by another active writer");
        record(
            &args,
            "codex-cli 0.177.4",
            "resume",
            &p,
            &placed,
            identity,
            Err(&refused),
        );
        let accepted = json!({ "thread": { "id": "thread-1" } });
        record(
            &args,
            "codex-cli 0.177.4",
            "resume",
            &p,
            &placed,
            identity,
            Ok(&accepted),
        );
        let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{e}"));
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}")))
            .collect();
        assert_eq!(lines.len(), 2);
        let sent = daimon_core::files::digest(
            p["baseInstructions"]
                .as_str()
                .unwrap_or_else(|| panic!("no base"))
                .as_bytes(),
        );
        assert_eq!(lines[0]["outcome"], "failed");
        assert_eq!(lines[0]["placement"], "identity-first not placed");
        assert!(
            lines[0]["error"]
                .as_str()
                .is_some_and(|e| e.contains("active writer"))
        );
        assert_eq!(lines[1]["outcome"], "accepted");
        assert_eq!(lines[1]["placement"], "identity-first");
        for line in &lines {
            assert_eq!(line["operation"], "resume");
            assert_eq!(line["session"], "thread-1");
            assert_eq!(line["base_sha256"], json!(sent));
            assert_eq!(line["appendix"], "codex-0.177.4-gpt-6.3-astra");
        }
    }

    /// The rollout path `thread/start` and `thread/resume` give is the
    /// transcript the kit tells the core.
    #[test]
    fn the_rollout_is_the_transcript() {
        let answer = json!({ "thread": { "id": "t", "path": "/state/sessions/rollout-t.jsonl" } });
        assert_eq!(
            rollout(&answer).as_deref(),
            Some("/state/sessions/rollout-t.jsonl")
        );
        assert_eq!(
            rollout(&json!({ "thread": { "id": "t", "path": "" } })),
            None
        );
        assert_eq!(rollout(&json!({ "thread": { "id": "t" } })), None);
    }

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
        assert!(c.error.is_none(), "a subagent's error is not the turn's");
        assert!(c.pending.is_empty(), "nothing was sent to Codex");
        // Its activity keeps the turn at work, as Claude's subagent frames.
        assert!(out.iter().any(|n| matches!(n, Native::Busy)));
        // Each of its turns is work the core knows of, and so is its end.
        let work: Vec<(Vec<BackgroundTask>, Option<TaskEnded>)> = out
            .iter()
            .filter_map(|n| match n {
                Native::Background(tasks) => Some((tasks.clone(), None)),
                Native::TaskEnded { ended, tasks, .. } => {
                    Some((tasks.clone(), Some(ended.clone())))
                }
                _ => None,
            })
            .collect();
        let name = format!("subagent {sub}");
        let ended = TaskEnded {
            task: name.clone(),
            id: Some(sub.into()),
            status: Some("completed".into()),
            ..TaskEnded::default()
        };
        let task = BackgroundTask {
            id: sub.into(),
            what: name,
        };
        let once = [(vec![task], None), (Vec::new(), Some(ended))];
        assert_eq!(work, [once.clone(), once].concat());
    }

    /// The dead process was replaced before its exit was read: its subagents
    /// are gone, and the core is told once that exit comes.
    #[test]
    fn a_replaced_process_leaves_no_subagent_behind() {
        let mut c = Codex {
            thread: "root".into(),
            ..Codex::default()
        };
        let started = json!({ "method": "turn/started", "params": {
            "threadId": "sub", "turn": { "id": "s1", "status": "inProgress", "items": [] } } });
        c.frame(&started);
        assert_eq!(c.running().len(), 1);
        c.runs_on(None);
        let told = c.process_ended(1);
        assert!(
            told.iter()
                .any(|n| matches!(n, Native::Background(t) if t.is_empty())),
            "{told:?}"
        );
        assert!(c.running().is_empty());
    }

    /// Codex says that a compaction began and that it ended, each as an item;
    /// a subagent's own is not the session's.
    #[test]
    fn that_it_compacts_is_told_as_it_begins() {
        let mut c = Codex {
            thread: "root".into(),
            ..Codex::default()
        };
        let mut told = |thread: &str, method: &str| -> Vec<String> {
            let item = json!({ "type": "contextCompaction", "id": "c1" });
            let out = c.frame(&note(
                thread,
                method,
                json!({ "turnId": "t1", "item": item }),
            ));
            let all = out.iter().map(|n| format!("{n:?}"));
            all.filter(|n| n.starts_with("Compact")).collect()
        };
        assert!(told("sub", "item/started").is_empty());
        assert_eq!(told("root", "item/started"), ["Compacting(true)"]);
        assert_eq!(told("root", "item/completed"), ["Compacted"]);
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
