//! One native session of localharness, through the relay: its start and
//! resume, its prompts, steers, hooks and halts, and the translation of its
//! events into the kit's.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use daimon_adapter_kit::{
    BackgroundTask, End, Kit, Native, OpenReq, Picture, Proc, Runs, SteerAnswer,
};
use daimon_core::contract::TaskEnded;
use daimon_core::ids::{AttemptId, ConversationId};
use daimon_core::model::{EarlyStop, RefusalReason, Spend};
use serde_json::{Value, json};

use crate::config::{self, Continuation, Setup};

/// The most picture bytes one message carries.
const MAX_PICTURE_BYTES: u64 = 4 * 1024 * 1024;

/// The fields of a model step that make it a tool call.
const ACTIONS: [&str; 17] = [
    "listDirectory",
    "findFile",
    "searchDirectory",
    "viewFile",
    "createFile",
    "editFile",
    "runCommand",
    "compaction",
    "invokeSubagent",
    "generateImage",
    "finish",
    "mcpTool",
    "searchWeb",
    "readUrlContent",
    "customTool",
    "skillLookup",
    "runWorkflow",
];

/// What localharness writes in the step of a tool call its hook denied.
const HELD: &str = "denied by pre-tool hook";

/// Why a tool is refused once the turn is being stopped.
const STOPPED: &str = "The person stopped this turn.";

/// Why a tool is refused when no turn of the core runs.
const NO_TURN: &str = "No turn is running: nothing runs outside one.";

/// The kit's name for the stop of a run that waits for its tasks: localharness
/// asks no STOP hook there, and goes on only by a message.
const WAITING: &str = "waiting";

/// What it is told when it wrote its first words and stopped there.
const GO_ON: &str = "You wrote to the person. Now go on and do what you said, \
                     calling the tool again.";

/// How often the processes of a session that waits for ever are looked at.
const LOOK: Duration = Duration::from_secs(5);

/// The longest a task is called.
const LABEL: usize = 100;

/// What a command, a workflow or another tool that goes on is called.
fn label(s: &Value) -> String {
    let named = [
        &s["runCommand"]["commandLine"],
        &s["runWorkflow"]["description"],
        &s["text"],
    ];
    let named = named.iter().find_map(|v| v.as_str().map(str::trim));
    let mut lines = named.filter(|n| !n.is_empty()).unwrap_or("a task").lines();
    let first = lines.next().unwrap_or_default();
    let more = lines.next().is_some() || first.chars().count() > LABEL;
    let short: String = first.chars().take(LABEL).collect();
    format!("{}{}", short.trim_end(), if more { "…" } else { "" })
}

/// A new native session id, as localharness names its own (32 hexadecimal digits).
pub fn new_id() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = std::io::Read::read_exact(&mut f, &mut b);
    }
    b.iter().fold(String::new(), |mut s, x| {
        let _ = std::fmt::Write::write_fmt(&mut s, format_args!("{x:02x}"));
        s
    })
}

/// The status localharness names in an error's text (`Error 429, ...`).
fn status_in(error: &str) -> Option<u64> {
    let at = error.find("Error ")?;
    error[at + 6..].get(..3)?.parse().ok()
}

/// The most refusals of Code Assist one model call is told in: the call and
/// localharness's retries (`retryConfig`).
const CALL_TRIES: usize = 3;

/// The refusals of Code Assist kept for attribution within a turn.
const MAX_FAILURES: usize = 32;

/// How a turn that ended with an error ends for the kit: the error's text from
/// localharness and what the bridge saw of Code Assist.
pub fn classify(error: &str, upstream: Option<&Value>) -> End {
    // The bridge says that it dropped this request: Code Assist got nothing.
    if status_in(error) == Some(400)
        && let Some(why) = upstream.and_then(|u| u["not_sent"].as_str())
    {
        return End::Refused(why.into());
    }
    let status = upstream
        .and_then(|u| u["status"].as_u64())
        .or_else(|| status_in(error))
        .unwrap_or(0);
    match status {
        429 => End::Quota {
            reset: upstream.and_then(|u| u["reset"].as_u64()),
            worked: false,
        },
        503 | 529 => End::Busy,
        401 | 403 => End::Unavailable,
        _ => End::Failed(error.chars().take(500).collect()),
    }
}

/// localharness's own limits of a turn.
fn early(reason: &str) -> Option<End> {
    match reason {
        "" | "STOP_REASON_UNSPECIFIED" => None,
        "STOP_REASON_QUOTA_EXHAUSTED" => Some(End::Quota {
            reset: None,
            worked: true,
        }),
        other => Some(End::Incomplete(EarlyStop {
            reason: other.trim_start_matches("STOP_REASON_").to_lowercase(),
            can_continue: true,
            deadline: false,
        })),
    }
}

#[derive(Default)]
pub struct Session {
    proc: Option<Proc>,
    native: String,
    workspace: PathBuf,
    identity: String,
    mcp: Option<(Vec<String>, ConversationId)>,
    /// The native session took a turn: its history exists.
    started: bool,
    model: String,
    /// The committed prompt, and whether localharness took it.
    prompt: Option<String>,
    echoed: bool,
    /// Steers written and not yet taken, in order, with their texts:
    /// localharness takes them in that order, each as a user step with the
    /// steer's text. No two have the same text, so a step names its steer.
    steers: VecDeque<(AttemptId, String)>,
    /// The turn's native run went idle once: what is taken after that runs
    /// on its own (a queued prompt).
    idle_seen: bool,
    /// The run of now is one that localharness opened by itself, for the end
    /// of a task; a prompt written meanwhile is not in it yet.
    own: bool,
    /// A stop hook was given and its run has not gone idle yet.
    stop_open: bool,
    /// A tool was held for the first words and none ran since.
    held: bool,
    interrupting: bool,
    /// A Stop was asked and no prompt came since: no native work of any
    /// trajectory is authorized, after the halt resolved and across a
    /// restart of localharness, until the core commits a fresh prompt.
    stopped: bool,
    error: Option<String>,
    /// The last run failed: localharness may close its connection.
    failed: bool,
    /// Code Assist's refusals told by the bridge in this turn, oldest first,
    /// not yet attributed to a subagent's failure.
    failures: VecDeque<Value>,
    /// The subagents' trajectories whose failure took its refusals.
    failed_children: HashSet<String>,
    /// The process whose steps the keys below name: a new one (a revival,
    /// a move) numbers its trajectory again, so its keys are its own.
    incarnation: Option<u64>,
    users: HashSet<String>,
    tools: BTreeMap<String, String>,
    started_tools: HashSet<String>,
    texts: HashMap<String, String>,
    parted: HashSet<String>,
    /// The trajectories that are not at rest, the main one and those of the
    /// subagents, each in the state that localharness told last. It says
    /// that one is fully idle only once no task nor subagent of it is left.
    at_work: HashMap<String, String>,
    /// The tools of the main agent that went on after a run of it, by their
    /// step, and what each is called. One that it cancelled stays: nothing
    /// says that it ended.
    left: BTreeMap<String, String>,
    /// The steps of `left` and `tools` that are commands.
    commands: HashSet<String>,
    /// The lines of the commands that were asked for as daemons, and the
    /// steps of those that run.
    daemon_lines: HashSet<String>,
    daemons: HashSet<String>,
    /// Its process was killed once while it waited: localharness says ever
    /// since that it waits, at rest and to a halt too, however it is closed
    /// and resumed. Supposed of one resumed with a step that never ended,
    /// until it says that it is idle.
    waits_for_ever: bool,
    /// The last look at its processes, and whether there was none.
    looked: Option<(Instant, bool)>,
    /// The work in the background as the core was told of it: what the main
    /// agent waits for, by its own word. A daemon it does not wait for.
    listed: Vec<BackgroundTask>,
    /// Those tools that ended, until the model is given their end.
    ends: VecDeque<String>,
    /// Those of `listed` whose process ended, still to be told.
    lost: Vec<BackgroundTask>,
    /// The step that started subagents last, and the main agent's subagents
    /// at work, each with the step that started it.
    invoked: Option<String>,
    children: BTreeMap<String, Option<String>>,
    /// The model step written last.
    step: Option<String>,
    /// The first and the last step of the tools that its last message called.
    called: Option<(u64, u64)>,
    spend: u64,
    pictures: HashMap<String, Vec<Value>>,
    pub refusal: Option<(RefusalReason, Option<u64>)>,
    health: serde_json::Map<String, Value>,
    /// What `works` of the health file says.
    told_work: Option<String>,
    /// How long a move waits for localharness to confirm the new workspace.
    confirm: Option<Duration>,
    /// Why the bridge does not send agy's own `User-Agent`, when it does not.
    ua_error: Option<String>,
}

impl Session {
    fn option<'a>(kit: &'a Kit, key: &str) -> Option<&'a str> {
        kit.args.option(key).filter(|v| !v.is_empty())
    }

    fn dirs(kit: &Kit) -> Result<(PathBuf, PathBuf), String> {
        let root = Self::option(kit, "storage-dir")
            .map_or_else(|| kit.args.state_dir.join("agy-sdk"), PathBuf::from);
        let (store, app) = (root.join("store"), root.join("app"));
        for d in [&store, &app] {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        Ok((store, app))
    }

    /// The HOME of agy's account (its token, its built-in skills):
    /// `--option agy-home=PATH`, or else the harness's HOME. With
    /// `agy-home`, localharness and the commands it runs keep the HOME of
    /// the adapter's environment (the user's own: git, gh, ssh, cargo and
    /// the CLIs of `~/.config` work there).
    pub fn agy_home(kit: &Kit) -> Option<PathBuf> {
        Self::option(kit, "agy-home")
            .map(PathBuf::from)
            .or_else(|| {
                kit.native_args()
                    .env
                    .iter()
                    .rev()
                    .find(|(k, _)| k == "HOME")
                    .map(|(_, v)| PathBuf::from(v))
            })
    }

    /// The skills: the `skills` of each plugin directory the owner selected
    /// (the shared catalog among them), and agy's own built-in ones given.
    fn skills(kit: &Kit, plugins: &[PathBuf]) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = plugins
            .iter()
            .map(|d| d.join("skills"))
            .filter(|d| d.is_dir())
            .collect();
        let builtin = Self::option(kit, "agy-skills")
            .map(PathBuf::from)
            .or_else(|| {
                Self::agy_home(kit).map(|h| h.join(".gemini/antigravity-cli/builtin/skills"))
            });
        if let Some(b) = builtin.filter(|b| b.is_dir()) {
            let at = kit.args.state_dir.join("agy-sdk").join("builtin-skills");
            match config::link_builtin(&b, &at) {
                Ok(Some(dir)) => out.push(dir),
                Ok(None) => {}
                Err(e) => eprintln!("agy's built-in skills: {e}"),
            }
        }
        out
    }

    fn start(&mut self, kit: &mut Kit, workspace: &Path, how: Continuation) -> Result<(), String> {
        self.proc = None;
        self.forget();
        self.interrupting = false;
        self.stop_open = false;
        let (store, app) = Self::dirs(kit)?;
        let mut extra = vec!["--storage".to_string(), store.display().to_string()];
        for (option, flag) in [
            ("oauth-client", "--oauth-client"),
            ("agy-home", "--agy-home"),
            ("project", "--project"),
            ("agy", "--agy"),
            ("user-agent", "--user-agent"),
            ("upstream", "--upstream"),
            ("token-url", "--token-url"),
        ] {
            if let Some(v) = Self::option(kit, option) {
                extra.extend([flag.to_string(), v.to_string()]);
            }
        }
        let wait = Duration::from_millis(
            Self::option(kit, "start-timeout-ms")
                .and_then(|v| v.parse().ok())
                .unwrap_or(60_000),
        );
        let mut p = kit.spawn_tree(&extra, workspace)?;
        let g = p.generation;
        let ready = kit.wait_for(g, wait, |v| {
            matches!(v["relay"].as_str(), Some("ready" | "failed"))
        });
        let bridge = match ready {
            Some(v) if v["relay"] == "ready" => {
                // Which User-Agent the bridge sends (agy's, or why not).
                if v["user_agent"].is_object() {
                    self.ua_error = v["user_agent"]["error"].as_str().map(String::from);
                    self.report(kit, "user_agent", &v["user_agent"]);
                }
                v["bridge"].as_str().unwrap_or_default().to_string()
            }
            Some(v) => {
                p.kill();
                return Err(format!(
                    "the relay failed: {}",
                    v["reason"].as_str().unwrap_or("no reason given")
                ));
            }
            None => {
                p.kill();
                return Err("localharness did not start".into());
            }
        };
        let (controller, conversation) = self.mcp.clone().ok_or("the session is not open")?;
        let offer = kit.mcp_servers(&controller, &conversation);
        let plugins = kit.plugins(&self.native);
        let skills = Self::skills(kit, &plugins.directories);
        self.model = Self::option(kit, "model")
            .unwrap_or(config::DEFAULT_MODEL)
            .to_string();
        let (specialists, errors) = config::specialists(&kit.args.options);
        for e in &errors {
            eprintln!("subagents: {e}");
        }
        let names: Vec<Value> = specialists
            .iter()
            .map(|s| json!({ "name": s.name, "model": s.model }))
            .collect();
        // Subagents only when asked for (`subagents=on`); native schedules
        // never, whatever the options say.
        let subagents = config::subagents_on(&kit.args.options);
        let schedule = config::schedule_refused(&kit.args.options);
        if let Some(why) = &schedule {
            eprintln!("{why}");
        }
        self.report(
            kit,
            "subagents",
            &json!({ "ok": errors.is_empty(), "enabled": subagents,
            "custom": names, "errors": errors }),
        );
        self.report(
            kit,
            "schedule",
            &json!({ "enabled": false, "refused": schedule }),
        );
        // `image-model=off` makes no images.
        let image = match Self::option(kit, "image-model") {
            Some("off" | "none") => None,
            Some(m) => Some(m),
            None => Some(config::DEFAULT_IMAGE_MODEL),
        };
        let init = config::initialize(&Setup {
            cascade: &self.native,
            continuation: how,
            identity: &self.identity,
            model: &self.model,
            effort: Self::option(kit, "effort"),
            bridge: &bridge,
            workspace: &workspace.display().to_string(),
            app_data: &app.display().to_string(),
            servers: &offer.servers,
            skills: &skills,
            image_model: image,
            specialists: &specialists,
            subagents,
        });
        if !p.send(&init) {
            p.kill();
            return Err("localharness does not read".into());
        }
        let opened = match kit.wait_for_or_end(g, self.confirm.unwrap_or(wait), |v| {
            v.get("initializeConversationResponse").is_some()
        }) {
            Ok(opened) => opened,
            Err(ended) => {
                // Started and silent for the whole window, or ended (a
                // refused workspace): read from its output, not raced
                // against its exit, which left a refused move unsettled.
                let silent = !ended && p.alive();
                p.kill();
                return Err(if silent {
                    "unconfirmed".into()
                } else {
                    format!(
                        "localharness did not open session {} ({how:?})",
                        self.native
                    )
                });
            }
        };
        let id = opened["initializeConversationResponse"]["cascadeId"]
            .as_str()
            .unwrap_or_default();
        if id != self.native {
            p.kill();
            return Err(format!("localharness opened {id:?}, not {}", self.native));
        }
        let history = opened["initializeConversationResponse"]["history"].as_array();
        self.started |= history.is_some_and(|h| !h.is_empty());
        self.waits_for_ever =
            history.is_some_and(|h| h.iter().any(|s| s["state"] == "STATE_ACTIVE"));
        kit.mcp_applied(&offer);
        kit.plugins_applied(&plugins);
        self.proc = Some(p);
        self.workspace = workspace.to_path_buf();
        Ok(())
    }

    pub fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        let how = match (&req.native, req.started) {
            (None, _) => Continuation::Create,
            (Some(_), true) => Continuation::Resume,
            (Some(_), false) => Continuation::CreateOrResume,
        };
        self.native = req
            .native
            .clone()
            .or_else(|| req.fresh.clone())
            .unwrap_or_else(new_id);
        self.identity.clone_from(&req.identity);
        self.mcp = Some((req.mcp.clone(), req.conversation.clone()));
        self.started = req.started;
        self.start(kit, &PathBuf::from(&req.workspace), how)?;
        Ok(self.native.clone())
    }

    fn again(&self) -> Continuation {
        if self.started {
            Continuation::Resume
        } else {
            Continuation::CreateOrResume
        }
    }

    pub fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        self.refusal = None;
        // A newer model, once nothing runs: a new process ends its tasks.
        let runs = self.runs();
        let wanted = Self::option(kit, "model").unwrap_or(config::DEFAULT_MODEL);
        if runs.works.is_none()
            && runs.background.is_empty()
            && wanted != self.model
            && let Some(mut p) = self.proc.take()
        {
            p.finish(2_000);
        }
        // After a failed run localharness closes its connection some moments
        // later, and does not read what is written meanwhile. One that is not
        // seen to close goes on, with its tasks.
        if std::mem::take(&mut self.failed)
            && let Some(p) = self.proc.as_mut()
        {
            let closed = |v: &Value| v["relay"] == "closed";
            let seen = kit.wait_for_or_end(p.generation, Duration::from_secs(2), closed);
            if !matches!(seen, Err(false)) {
                p.finish(5_000);
            }
        }
        if self.proc.as_mut().is_some_and(Proc::alive) {
            return Ok(());
        }
        let ws = self.workspace.clone();
        let how = self.again();
        self.start(kit, &ws, how).inspect_err(|_| {
            self.refusal = Some((RefusalReason::Unavailable, None));
        })
    }

    fn send(&mut self, v: &Value) -> bool {
        self.proc.as_mut().is_some_and(|p| p.send(v))
    }

    fn input(&self, text: &str) -> Value {
        let mut parts = vec![json!({ "text": text })];
        parts.extend(self.pictures.get(text).into_iter().flatten().cloned());
        json!({ "userInput": { "parts": parts } })
    }

    pub fn show(&mut self, text: &str, pictures: &[Picture], steer: bool) -> Result<(), String> {
        if !steer {
            self.pictures.clear();
        }
        let mut left = MAX_PICTURE_BYTES;
        let mut media = Vec::new();
        for p in pictures {
            let Some(data) = p.read(left)? else { continue };
            left -= data.len() as u64;
            media.push(
                json!({ "media": { "mimeType": p.media_type, "data": STANDARD.encode(data) } }),
            );
        }
        if !media.is_empty() {
            self.pictures.insert(text.into(), media);
        }
        Ok(())
    }

    pub fn submit(&mut self, text: &str) -> Result<(), String> {
        // The core's fresh prompt: the one authority after a Stop.
        self.stopped = false;
        self.interrupting = false;
        self.error = None;
        self.failures.clear();
        self.failed_children.clear();
        self.echoed = false;
        self.idle_seen = false;
        self.steers.clear();
        self.held = false;
        // Step indices are the trajectory's; a turn's messages are its own.
        self.texts.clear();
        self.parted.clear();
        self.step = None;
        self.prompt = Some(text.to_string());
        let input = self.input(text);
        if self.send(&input) {
            Ok(())
        } else {
            self.prompt = None;
            Err("localharness does not read".into())
        }
    }

    pub fn steer(&mut self, attempt: &AttemptId, text: &str) -> Result<(), String> {
        if self.interrupting {
            return Err("the turn is being stopped".into());
        }
        // localharness's step of a user input carries its text and nothing
        // else: two unanswered steers with one text could not be told apart.
        if self.steers.iter().any(|(_, t)| t == text) {
            return Err("an equal steer is still unanswered".into());
        }
        // A real user input: no framing, the model reads it as it reads a prompt.
        let input = self.input(text);
        if !self.send(&input) {
            return Err("localharness does not read".into());
        }
        self.steers.push_back((attempt.clone(), text.to_string()));
        Ok(())
    }

    pub fn interrupt(&mut self) {
        self.stopped = true;
        if self.prompt.is_some() || !self.steers.is_empty() || !self.at_work.is_empty() {
            self.interrupting = true;
            self.send(&json!({ "haltRequest": true }));
        }
    }

    pub fn answer_stop(&mut self, token: &str, prompt: Option<&str>) {
        let result = match prompt {
            Some(p) => {
                // The continuation answers for itself.
                self.error = None;
                self.failures.clear();
                self.failed_children.clear();
                self.prompt = Some(p.to_string());
                self.echoed = true;
                if token == WAITING {
                    self.send(&json!({ "automatedTrigger": p }));
                }
                json!({ "decision": "CONTINUE", "reason": p })
            }
            None => json!({ "decision": "ALLOW_STOP" }),
        };
        if token == WAITING {
            return; // localharness asked nothing
        }
        self.send(&json!({ "callHookResponse": { "requestId": token, "stopResult": result } }));
    }

    /// Why no native work may run now, if it may not: a Stop was asked
    /// since the last prompt, or nothing is at work that a turn of the core
    /// started (its subagents, the run that the end of its task opens): a
    /// Stop reaches all of that (`halt`).
    fn gate(&self) -> Option<&'static str> {
        if self.stopped || self.interrupting {
            Some(STOPPED)
        } else if self.prompt.is_none() && self.at_work.is_empty() {
            Some(NO_TURN)
        } else {
            None
        }
    }

    pub fn answer_tool(&mut self, token: &str, refuse: Option<&str>) {
        // After a Stop, or outside a turn, nothing is authorized, whatever
        // was decided before.
        let gate = self.gate();
        self.held |= refuse.is_some() && gate.is_none();
        let refuse = gate.or(refuse);
        let result = match refuse {
            Some(r) => json!({ "decision": "DENY", "reason": r }),
            None => json!({ "decision": "ALLOW" }),
        };
        self.send(&json!({ "callHookResponse": { "requestId": token, "preToolResult": result } }));
    }

    fn hook_reply(&mut self, id: &Value, result: &Value) {
        let mut reply = json!({ "requestId": id });
        if let (Some(r), Some(o)) = (reply.as_object_mut(), result.as_object()) {
            r.extend(o.clone());
        }
        self.send(&json!({ "callHookResponse": reply }));
    }

    fn report(&mut self, kit: &Kit, key: &str, v: &Value) {
        let mut v = v.clone();
        if let Some(o) = v.as_object_mut() {
            o.remove("relay");
            o.insert("at".into(), json!(crate::token::now_ms()));
        }
        self.health.insert(key.into(), v);
        // What needs a person, at the top of the file (an update of agy
        // whose User-Agent cannot be read, a login revoked, a subagent
        // misconfigured), so a watcher reads one field.
        let mut alerts = Vec::new();
        if let Some(e) = self
            .health
            .get("user_agent")
            .and_then(|u| u["error"].as_str())
        {
            alerts.push(format!("user_agent: {e}; Gemini 4 models will be refused"));
        }
        if let Some(t) = self.health.get("token").filter(|t| t["ok"] == false) {
            alerts.push(format!(
                "token: {}",
                t["error"].as_str().unwrap_or("not usable")
            ));
        }
        if let Some(errors) = self
            .health
            .get("subagents")
            .and_then(|s| s["errors"].as_array())
        {
            alerts.extend(
                errors
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|e| format!("subagents: {e}")),
            );
        }
        self.health.insert("ok".into(), json!(alerts.is_empty()));
        self.health.insert("alerts".into(), json!(alerts));
        let path = kit.args.state_dir.join("agy-sdk-health.json");
        let tmp = path.with_extension("json.tmp");
        let body = Value::Object(self.health.clone()).to_string();
        if std::fs::write(&tmp, body)
            .and_then(|()| std::fs::rename(&tmp, &path))
            .is_err()
        {
            eprintln!("cannot write {}", path.display());
            // The gate of a close takes a file that is not there for work.
            let _ = std::fs::remove_file(&path);
        }
    }

    /// Keeps in the health file what goes on, also after a turn: the gate of
    /// a close (`scripts/topic/topic-unfinished.py`) sees no process of a
    /// subagent, and one that thinks writes nothing for minutes.
    pub fn tell_work(&mut self, kit: &Kit) {
        let runs = self.runs();
        let behind = !runs.background.is_empty();
        let now = runs
            .works
            .or_else(|| behind.then(|| "a command in the background".into()));
        if now != self.told_work {
            self.told_work.clone_from(&now);
            self.report(kit, "works", &json!(now));
        }
    }

    /// A text step's text not yet given as a complete message: it is one now
    /// (before a tool call, which the words rule judges on messages).
    fn flush(&mut self) -> Vec<Native> {
        let mut out = Vec::new();
        if let Some(step) = self.step.clone()
            && !self.parted.contains(&step)
            && let Some(t) = self.texts.get(&step).filter(|t| !t.trim().is_empty())
        {
            out.push(Native::Part(t.clone()));
            self.parted.insert(step);
        }
        out
    }

    fn main(&self, trajectory: &str, parent: &str) -> bool {
        parent.is_empty() && (trajectory.is_empty() || trajectory == self.native)
    }

    pub fn translate(&mut self, kit: &mut Kit, generation: u64, v: &Value) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return Vec::new();
        }
        if let Some(kind) = v["relay"].as_str() {
            match kind {
                "upstream" => {
                    self.upstream_seen(v);
                    self.report(kit, "upstream", v);
                }
                "token" => self.report(kit, "token", v),
                "closed" => {
                    // Nothing written to it now is read: it is over.
                    if let Some(p) = self.proc.as_mut() {
                        p.finish(5_000);
                    }
                    return self.exited(generation);
                }
                "bridge_error" | "failed" => {
                    eprintln!("relay: {v}");
                    self.report(kit, "bridge", v);
                }
                _ => {}
            }
            return Vec::new();
        }
        if let Some(s) = v.get("stepUpdate") {
            return self.step_update(s);
        }
        if let Some(r) = v.get("callHookRequest") {
            return self.hook(r);
        }
        if let Some(t) = v.get("trajectoryStateUpdate") {
            return self.trajectory(t);
        }
        if let Some(u) = v.get("usageUpdate") {
            let total = &u["total"]["totalTokenCount"];
            let n = total
                .as_u64()
                .or_else(|| total.as_str().and_then(|s| s.parse().ok()));
            if let Some(n) = n {
                self.spend = n;
            }
        }
        Vec::new()
    }

    /// What Code Assist refused, kept to classify the turn's end. The bridge
    /// tells it before localharness reads the answer, on the same stream, so
    /// it comes before the failure it causes.
    fn upstream_seen(&mut self, v: &Value) {
        if self.failures.len() == MAX_FAILURES {
            self.failures.pop_front();
        }
        self.failures.push_back(v.clone());
    }

    /// A subagent's trajectory failed with this error: the refusals that
    /// caused it are its own (once per trajectory), told to the main agent
    /// as its tool's result, and do not decide how the turn ends. They are
    /// the latest with the error's status, of one model — another model
    /// than the main agent's first, else the main agent's (a specialist on
    /// the same model) — and the retries just before them.
    fn child_failed(&mut self, trajectory: &str, error: &str) {
        if error.trim().is_empty() || !self.failed_children.insert(trajectory.to_string()) {
            return;
        }
        let status = status_in(error);
        let fits = |u: &Value| status.is_none_or(|st| u["status"].as_u64() == Some(st));
        let main = self.model.clone();
        let other = |u: &Value| u["model"].as_str().is_some_and(|m| m != main);
        let Some(last) = self
            .failures
            .iter()
            .rposition(|u| fits(u) && other(u))
            .or_else(|| self.failures.iter().rposition(fits))
        else {
            return;
        };
        let (model, st) = (
            self.failures[last]["model"].clone(),
            self.failures[last]["status"].clone(),
        );
        let mut first = last;
        while first > 0
            && last - first + 1 < CALL_TRIES
            && self.failures[first - 1]["model"] == model
            && self.failures[first - 1]["status"] == st
        {
            first -= 1;
        }
        self.failures.drain(first..=last);
    }

    /// The refusal that explains the main agent's failure: the latest of its
    /// model not taken by a subagent, with the status the error names, if it
    /// names one.
    fn main_upstream(&self, error: &str) -> Option<&Value> {
        let status = status_in(error);
        self.failures.iter().rev().find(|u| {
            u["model"].as_str().is_none_or(|m| m == self.model)
                && status.is_none_or(|st| u["status"].as_u64() == Some(st))
        })
    }

    /// A subagent's step or state that names a failure of its own (not a
    /// tool's result, nor a tool held by the hook).
    fn child_error(&mut self, trajectory: &str, s: &Value) {
        let error = s["errorMessage"]
            .as_str()
            .or_else(|| s["error"].as_str())
            .filter(|e| !e.is_empty())
            .or_else(|| s["text"].as_str())
            .unwrap_or_default()
            .to_string();
        if !error.contains(HELD) {
            self.child_failed(trajectory, &error);
        }
    }

    /// The steps seen are those of the process that runs now: a new one
    /// numbers its steps from wherever it starts, and its steps are new.
    fn incarnation(&mut self) {
        let now = self.proc.as_ref().map(|p| p.generation);
        if self.incarnation != now {
            self.incarnation = now;
            self.users.clear();
            self.started_tools.clear();
            self.tools.clear();
            self.texts.clear();
            self.parted.clear();
            self.forget();
            self.step = None;
        }
    }

    /// The process is another one, or none: what it ran ended with it.
    fn forget(&mut self) {
        self.at_work.clear();
        self.children.clear();
        self.left.clear();
        self.commands.clear();
        self.daemon_lines.clear();
        self.daemons.clear();
        self.ends.clear();
        self.own = false;
        self.lost.append(&mut self.listed);
    }

    /// The tasks that ended with their process: nobody else tells of them.
    pub fn lost(&mut self) -> Vec<Native> {
        let lost = std::mem::take(&mut self.lost);
        lost.into_iter()
            .map(|t| self.cut(t, "ended with its process"))
            .collect()
    }

    /// The commands that the model cancelled in a session that waits for
    /// ever. localharness tells it nowhere, and where it can say that it is
    /// idle that is the word. Here it is that no process is left, seen twice:
    /// one that ends by itself is told meanwhile.
    pub fn cancelled(&mut self, kit: &Kit) -> Vec<Native> {
        let waits = self.listed.iter().any(|t| self.commands.contains(&t.id));
        if !self.waits_for_ever || !waits {
            self.looked = None;
            return Vec::new();
        }
        if self.looked.is_some_and(|(at, _)| at.elapsed() < LOOK) {
            return Vec::new();
        }
        let none = matches!(kit.left_running(true, |_| false), Ok(p) if p.is_empty());
        let before = self.looked.replace((Instant::now(), none));
        if none && before.is_some_and(|(_, none)| none) {
            return self.drop_commands();
        }
        Vec::new()
    }

    fn drop_commands(&mut self) -> Vec<Native> {
        let listed = std::mem::take(&mut self.listed);
        let (gone, stay): (Vec<_>, Vec<_>) = listed
            .into_iter()
            .partition(|t| self.commands.contains(&t.id));
        self.listed = stay;
        gone.into_iter()
            .map(|t| {
                self.left.remove(&t.id);
                Native::TaskEnded {
                    ended: TaskEnded {
                        task: t.what,
                        id: Some(t.id),
                        status: Some("cancelled".into()),
                        ..TaskEnded::default()
                    },
                    heard: true, // the model did it
                    tasks: self.listed.clone(),
                }
            })
            .collect()
    }

    /// A task that was cut, which localharness tells nobody.
    fn cut(&self, task: BackgroundTask, status: &str) -> Native {
        Native::TaskEnded {
            ended: TaskEnded {
                task: task.what,
                id: Some(task.id),
                status: Some(status.into()),
                untold: true,
                ..TaskEnded::default()
            },
            heard: false,
            tasks: self.listed.clone(),
        }
    }

    /// Something that went on after a run ended: the step whose turn it is
    /// of, and its end where the core knows of it.
    fn task_ended(
        &mut self,
        id: &str,
        of: Option<String>,
        status: &str,
        exit_code: Option<i32>,
    ) -> Vec<Native> {
        let mut out = vec![Native::Woken(of)];
        if let Some(at) = self.listed.iter().position(|t| t.id == id) {
            let task = self.listed.remove(at);
            if self.interrupting {
                return vec![self.cut(task, "stopped")];
            }
            out.push(Native::TaskEnded {
                ended: TaskEnded {
                    task: task.what,
                    id: Some(task.id),
                    status: Some(status.into()),
                    exit_code,
                    ..TaskEnded::default()
                },
                heard: false,
                tasks: self.listed.clone(),
            });
        }
        out
    }

    /// The end of a run: what goes on after it. localharness waits for its
    /// tasks and its subagents, and says so; one that rests has none, but for
    /// daemons, whose end it tells the model by itself, as it told it of what
    /// the model cancelled.
    fn goes_on(&mut self, waits: bool, cut: bool) -> Vec<Native> {
        self.left.append(&mut self.tools);
        self.commands.retain(|id| self.left.contains_key(id));
        self.daemons.retain(|id| self.left.contains_key(id));
        let before = std::mem::take(&mut self.listed);
        if cut {
            // A halt ends all of it, and says nothing of each.
            self.left.clear();
            self.ends.clear();
            return before.into_iter().map(|t| self.cut(t, "stopped")).collect();
        }
        if !waits {
            // Nothing of what is left is waited for: a daemon, or a command
            // that the model cancelled, whose end is never told.
            self.daemons.extend(self.left.keys().cloned());
            let told = before.iter().map(|t| Native::Told(t.id.clone()));
            return told.chain([Native::Background(Vec::new())]).collect();
        }
        let task = |(id, what): (&String, String)| BackgroundTask {
            id: id.clone(),
            what,
        };
        let left = self.left.iter();
        let left = left.filter(|(id, _)| !self.daemons.contains(*id));
        let commands = left.map(|(id, what)| (id, what.clone()));
        let children = self.children.keys();
        let children = children.map(|id| (id, format!("subagent {id}")));
        self.listed = commands.chain(children).map(task).collect();
        self.waits_for_ever |= self.listed.is_empty();
        vec![Native::Background(self.listed.clone())]
    }

    /// What localharness gives the model to read by itself: the end of a
    /// task or of a subagent, among other messages.
    fn told(&mut self, text: &str) -> Option<Native> {
        let message = text.strip_prefix("[Message] ")?;
        let (head, content) = message.split_once(" content=")?;
        let subagent = content.strip_prefix("Subagent ");
        if let Some((id, _)) = subagent.and_then(|s| s.split_once(" has gone idle")) {
            return Some(Native::Told(id.into()));
        }
        // It numbers its tasks otherwise than the steps it tells: they come
        // in the order they ended.
        let task = head.contains(&format!("sender={}/task-", self.native));
        (task && content.contains(" finished with result"))
            .then(|| self.ends.pop_front())
            .flatten()
            .map(Native::Told)
    }

    /// A user step with this text: the steer it names is taken. Those
    /// written before it and still unanswered were passed over
    /// (localharness takes user inputs in order): they never ran.
    fn steer_taken(&mut self, text: &str) -> Vec<Native> {
        let Some(at) = self.steers.iter().position(|(_, t)| t == text) else {
            return Vec::new(); // no steer of ours: nothing is answered by it
        };
        let mut out: Vec<Native> = self
            .steers
            .drain(..at)
            .map(|(attempt, _)| Native::SteerAck {
                attempt,
                answer: SteerAnswer::Declined,
            })
            .collect();
        if let Some((attempt, _)) = self.steers.pop_front() {
            let answer = if self.idle_seen {
                SteerAnswer::Queued
            } else {
                SteerAnswer::Joined
            };
            out.push(Native::SteerAck { attempt, answer });
        }
        out
    }

    fn step_update(&mut self, s: &Value) -> Vec<Native> {
        self.incarnation();
        let str_of = |k: &str| s[k].as_str().unwrap_or_default().to_string();
        let (trajectory, state, source) =
            (str_of("trajectoryId"), str_of("state"), str_of("source"));
        let key = format!("{trajectory}#{}", s["stepIndex"].as_u64().unwrap_or(0));
        // A wait for a person's answer is answered on every trajectory: a
        // subagent's too, which would otherwise wait for ever.
        if state == "STATE_WAITING_FOR_USER" && !self.users.contains(&format!("wait-{key}")) {
            self.users.insert(format!("wait-{key}"));
            let (t, i) = (s["trajectoryId"].clone(), s["stepIndex"].clone());
            if s.get("toolConfirmationRequest").is_some() {
                // The PRE_TOOL hook is the gate; confirmations follow it,
                // within a turn that is not being stopped.
                let accepted = self.gate().is_none();
                let c = json!({ "trajectoryId": t, "stepIndex": i, "accepted": accepted });
                self.send(&json!({ "toolConfirmation": c }));
            }
            if s.get("questionsRequest").is_some() {
                let q = json!({ "trajectoryId": t, "stepIndex": i, "cancelled": true });
                self.send(&json!({ "questionResponse": q }));
            }
        }
        if !self.main(&trajectory, &str_of("parentTrajectoryId")) {
            let action =
                ACTIONS.iter().any(|a| s.get(*a).is_some()) || s["target"] == "TARGET_ENVIRONMENT";
            if state == "STATE_ERROR" && !action {
                self.child_error(&trajectory, s);
            }
            return vec![Native::Busy]; // a subagent works
        }
        let mut out = Vec::new();
        if s.get("compaction").is_some() && source == "SOURCE_SYSTEM" {
            // localharness replaces what came before with a summary.
            out.push(Native::Busy);
            if state == "STATE_DONE" && self.users.insert(format!("compaction-{key}")) {
                out.push(Native::Compacted);
            }
            return out;
        }
        match source.as_str() {
            "SOURCE_USER" if state == "STATE_DONE" && self.users.insert(key.clone()) => {
                if self.prompt.is_some() && !self.echoed {
                    self.echoed = true;
                    self.own = false;
                    self.started = true;
                    out.push(Native::Echoed);
                } else {
                    out.extend(self.steer_taken(&str_of("text")));
                }
            }
            "SOURCE_SYSTEM" if state == "STATE_ERROR" => {
                let e = s["errorMessage"].as_str().filter(|e| !e.is_empty());
                self.error = Some(e.map_or_else(|| str_of("text"), String::from));
            }
            "SOURCE_SYSTEM" if state == "STATE_DONE" && self.users.insert(key.clone()) => {
                let told = self.told(&str_of("text"));
                self.own |= told.is_some() && !self.echoed;
                out.extend(told);
            }
            "SOURCE_MODEL" => {
                let action = ACTIONS.iter().any(|a| s.get(*a).is_some())
                    || s["target"] == "TARGET_ENVIRONMENT";
                if action {
                    let over = matches!(state.as_str(), "STATE_DONE" | "STATE_ERROR");
                    if self.left.contains_key(&key) {
                        if !over {
                            return vec![Native::Busy];
                        }
                        self.left.remove(&key);
                        self.ends.push_back(key.clone());
                        let code = &s["runCommand"]["exitCode"];
                        let code = code.as_i64().and_then(|c| i32::try_from(c).ok());
                        let failed = state == "STATE_ERROR" || code.is_some_and(|c| c != 0);
                        let status = if failed { "failed" } else { "completed" };
                        return self.task_ended(&key, Some(key.clone()), status, code);
                    }
                    out.extend(self.flush());
                    if s.get("invokeSubagent").is_some() {
                        self.invoked = Some(key.clone());
                    }
                    if self.started_tools.insert(key.clone()) {
                        self.held = false;
                        out.push(Native::Work(Spend {
                            tokens: self.spend,
                            seconds: 0,
                        }));
                        out.push(Native::ToolStart(key.clone()));
                        if s.get("runCommand").is_some() {
                            self.commands.insert(key.clone());
                            let line = s["runCommand"]["commandLine"].as_str();
                            if line.is_some_and(|l| self.daemon_lines.remove(l)) {
                                self.daemons.insert(key.clone());
                            }
                        }
                        self.tools.insert(key.clone(), label(s));
                    }
                    if over && self.tools.remove(&key).is_some() {
                        out.push(Native::ToolEnd(key));
                    } else {
                        out.push(Native::Busy);
                    }
                    return out;
                }
                let text = str_of("text");
                if state == "STATE_ERROR" && text.contains(HELD) {
                    // The held tool call, as localharness reports it: the
                    // model's to read, not words of the turn nor its failure.
                    return out;
                }
                if state == "STATE_ERROR" {
                    // The harness's words, not the model's.
                    self.error = Some(str_of("errorMessage"));
                    out.push(Native::Busy);
                    return out;
                }
                self.step = Some(key.clone());
                let new = self.texts.get(&key) != Some(&text) && !self.parted.contains(&key);
                if new && !text.trim().is_empty() {
                    // The model goes on: the turn did not end on an error before.
                    self.error = None;
                }
                if text.trim().is_empty() {
                    out.push(Native::Busy); // thinking
                } else if state == "STATE_DONE" {
                    if self.parted.insert(key.clone()) {
                        out.push(Native::Part(text.clone()));
                    }
                } else if new {
                    out.push(Native::Text(text.clone()));
                }
                self.texts.insert(key, text);
            }
            _ => {}
        }
        out
    }

    fn hook(&mut self, r: &Value) -> Vec<Native> {
        let id = r["requestId"].clone();
        match r["type"].as_str().unwrap_or_default() {
            "LIFECYCLE_HOOK_PRE_TOOL" => {
                let a = &r["preToolArgs"];
                let trajectory = a["trajectoryId"].as_str().unwrap_or_default();
                if let Some(why) = self.gate() {
                    // Stopped, or outside a turn: no tool runs, on any
                    // trajectory — a subagent's included.
                    let deny = json!({ "decision": "DENY", "reason": why });
                    self.hook_reply(&id, &json!({ "preToolResult": deny }));
                    return Vec::new();
                }
                if !self.main(trajectory, "") {
                    // A subagent speaks to nobody: its tools are not held.
                    self.hook_reply(&id, &json!({ "preToolResult": { "decision": "ALLOW" } }));
                    return Vec::new();
                }
                let asked = a["argumentsJson"].as_str().unwrap_or_default();
                let asked: Value = serde_json::from_str(asked).unwrap_or_default();
                if asked["IsDaemon"] == true
                    && let Some(line) = asked["CommandLine"].as_str()
                {
                    self.daemon_lines.insert(line.into());
                }
                // A message of the model has a step of its own: the tools with
                // none between them are of one message.
                let n = a["stepIndex"].as_u64().unwrap_or(0);
                let first = match self.called {
                    Some((first, last)) if last + 1 == n => first,
                    _ => n,
                };
                self.called = Some((first, n));
                let mut out = self.flush();
                out.push(Native::ToolAsk {
                    token: id.as_str().unwrap_or_default().into(),
                    step: Some(format!("{trajectory}#{first}")),
                });
                out
            }
            "LIFECYCLE_HOOK_STOP" => {
                let trajectory = r["stopArgs"]["trajectoryId"].as_str().unwrap_or_default();
                if !self.main(trajectory, "") {
                    let trajectory = trajectory.to_string();
                    self.child_error(&trajectory, &r["stopArgs"]);
                    // A subagent ends its own task: its result goes to the
                    // main agent, whose stop alone is the core's to decide
                    // (goal continuations, the first-words rule).
                    self.hook_reply(&id, &json!({ "stopResult": { "decision": "ALLOW_STOP" } }));
                    return Vec::new();
                }
                let failed = r["stopArgs"]["errorMessage"]
                    .as_str()
                    .is_some_and(|e| !e.is_empty());
                if failed && self.error.is_none() {
                    self.error = r["stopArgs"]["errorMessage"].as_str().map(String::from);
                }
                if !failed && self.gate().is_none() && self.held {
                    // It wrote its first words and stopped there: the tool it
                    // was held from is still to call (once per hold).
                    self.held = false;
                    let r = json!({ "stopResult": { "decision": "CONTINUE", "reason": GO_ON } });
                    self.hook_reply(&id, &r);
                    return Vec::new();
                }
                if failed || self.gate().is_some() {
                    // No continuation after an error or a Stop, nor outside a turn.
                    self.hook_reply(&id, &json!({ "stopResult": { "decision": "ALLOW_STOP" } }));
                    return Vec::new();
                }
                let mut out = self.flush();
                self.stop_open = true;
                out.push(Native::StopHook(id.as_str().unwrap_or_default().into()));
                out
            }
            "LIFECYCLE_HOOK_PRE_TURN" => {
                self.hook_reply(&id, &json!({ "preTurnResult": { "decision": "ALLOW" } }));
                Vec::new()
            }
            _ => {
                self.hook_reply(&id, &json!({ "emptyResult": {} }));
                Vec::new()
            }
        }
    }

    fn trajectory(&mut self, t: &Value) -> Vec<Native> {
        self.incarnation();
        let s = |k: &str| t[k].as_str().unwrap_or_default();
        match s("state") {
            "STATE_FULLY_IDLE" | "STATE_CANCELLED" => self.at_work.remove(s("trajectoryId")),
            state => (self.at_work).insert(s("trajectoryId").into(), state.into()),
        };
        if !self.main(s("trajectoryId"), s("parentTrajectoryId")) {
            if !s("error").is_empty() {
                let trajectory = s("trajectoryId").to_string();
                self.child_error(&trajectory, t);
            }
            let id = s("trajectoryId").to_string();
            let failed = !s("error").is_empty();
            match s("state") {
                "STATE_FULLY_IDLE" | "STATE_CANCELLED" => {
                    if let Some(of) = self.children.remove(&id)
                        && self.listed.iter().any(|t| t.id == id)
                    {
                        let status = match s("state") {
                            _ if failed => "failed",
                            "STATE_CANCELLED" => "cancelled",
                            _ => "completed",
                        };
                        return self.task_ended(&id, of, status, None);
                    }
                }
                _ if s("parentTrajectoryId") == self.native => {
                    let of = self.invoked.clone();
                    self.children.entry(id).or_insert(of);
                }
                _ => {} // a subagent's own: its end is told there
            }
            return vec![Native::Busy];
        }
        let waits = s("state").starts_with("STATE_WAITING");
        if matches!(s("state"), "STATE_FULLY_IDLE" | "STATE_CANCELLED") {
            self.waits_for_ever = false;
        }
        match s("state") {
            // The end that a halt gives follows, or this is all it says.
            _ if waits && self.interrupting && !self.waits_for_ever => vec![Native::Busy],
            _ if waits && self.held && self.prompt.is_some() && self.gate().is_none() => {
                // As at the STOP hook, which localharness does not ask here.
                self.held = false;
                self.send(&json!({ "automatedTrigger": GO_ON }));
                vec![Native::Busy]
            }
            "STATE_RUNNING" if self.prompt.is_none() => {
                self.own = true;
                vec![Native::Own]
            }
            state if waits || matches!(state, "STATE_FULLY_IDLE" | "STATE_CANCELLED") => {
                let own = std::mem::take(&mut self.own);
                if own && self.prompt.is_some() && !self.echoed && !self.interrupting {
                    // The end of a run of its own: the prompt sent since is
                    // not in it, and runs next.
                    self.stop_open = false;
                    self.error = None;
                    let mut out = self.flush();
                    out.extend(self.goes_on(waits, false));
                    out.push(Native::Ended(End::Completed));
                    return out;
                }
                if std::mem::take(&mut self.stop_open)
                    && self.prompt.is_some()
                    && !self.echoed
                    && !self.interrupting
                {
                    // The late end of the run whose stop hook the last turn
                    // ended on: the prompt sent since is a run of its own.
                    return Vec::new();
                }
                let mut out = self.flush();
                let error = Some(s("error"))
                    .filter(|e| !e.is_empty())
                    .map(String::from)
                    .or_else(|| self.error.take());
                let end = if self.interrupting || s("state") == "STATE_CANCELLED" {
                    End::Interrupted
                } else if let Some(e) = error {
                    let upstream = self.main_upstream(&e);
                    let end = classify(&e, upstream);
                    match (&end, &self.ua_error) {
                        (End::Failed(text), Some(why))
                            if upstream.is_some_and(|u| u["status"] == 404) =>
                        {
                            // Code Assist serves Gemini 4 only to agy's own
                            // User-Agent: the person sees why, not only "404".
                            End::Failed(format!(
                                "{text} (the bridge could not send agy's User-Agent: {why})"
                            ))
                        }
                        _ => end,
                    }
                } else if let Some(e) = early(s("stopReason")) {
                    e
                } else {
                    End::Completed
                };
                if let End::Quota { reset, .. } = &end {
                    self.refusal = Some((RefusalReason::Quota, *reset));
                }
                self.interrupting = false;
                self.failed = !s("error").is_empty();
                self.error = None;
                self.failures.clear();
                self.failed_children.clear();
                self.idle_seen = true;
                if self.steers.is_empty() {
                    self.prompt = None;
                }
                out.extend(self.goes_on(waits, end == End::Interrupted));
                if waits && end == End::Completed {
                    // A goal is asked for as at the STOP hook.
                    out.push(Native::StopHook(WAITING.into()));
                }
                out.push(Native::Ended(end));
                out
            }
            _ => vec![Native::Busy],
        }
    }

    /// What localharness runs, by what it said of each trajectory.
    pub fn runs(&self) -> Runs {
        let mut runs = Runs::default();
        if self.proc.is_none() {
            return runs;
        }
        // One that waits with nothing left waits for ever: it rests.
        let main = self.at_work.iter().find(|(t, _)| self.main(t, ""));
        let waits = main.is_some_and(|(_, state)| state.starts_with("STATE_WAITING"));
        let subagent = self.at_work.keys().any(|t| !self.main(t, ""));
        runs.works = if subagent {
            Some("a subagent of Antigravity is at work".into())
        } else if waits && self.listed.iter().any(|t| !self.commands.contains(&t.id)) {
            Some("Antigravity has a task in the background".into())
        } else if self.prompt.is_some() || self.stop_open || (main.is_some() && !waits) {
            Some("Antigravity is in a turn".into())
        } else {
            None
        };
        // A command is no turn: a Stop at rest names it and leaves it.
        let commands = self.listed.iter();
        let commands = commands.filter(|t| self.commands.contains(&t.id));
        runs.background = commands.map(|t| t.what.clone()).collect();
        runs
    }

    pub fn exited(&mut self, generation: u64) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_some_and(|p| p.generation == generation)
        {
            self.proc = None;
            self.prompt = None;
            self.forget();
            let mut out = self.lost();
            out.push(Native::Gone);
            return out;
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
        let how = self.again();
        // A move is answered promptly or left unsettled, not awaited for long.
        self.confirm = Some(Duration::from_millis(
            Self::option(kit, "relocate-confirm-ms")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1_500),
        ));
        let moved = self.start(kit, &target, how);
        self.confirm = None;
        match moved {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = self.start(kit, &old, how);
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
            p.finish(3_000);
        }
    }

    pub fn kill(&mut self) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/session.rs"]
mod tests;
