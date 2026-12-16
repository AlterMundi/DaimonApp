//! Muse Code behind the contract (#1631): one `muse serve` per session over
//! standard input and output. It speaks its own protocol there (MSP v1,
//! JSON-RPC lines), which has what `muse acp` lacks: the standing identity at
//! system rank, a steer with its own receipt, images, the account behind the
//! turn and the reset of a quota.
//!
//! A turn runs only on the Contributor subscription: the model is fixed, and
//! the account is asked before every turn. An API key is a billing lane nobody
//! selected, so it refuses the turn before work.
//!
//! Muse also wakes by itself, for work it left in the background. That turn
//! has its own id and end; a prompt committed meanwhile waits in Muse's queue.
//! But Muse gives the result of such work to the model in whatever turn runs
//! then, so while another asker has any, the text of a prompt is kept and not
//! taken for its answer (the rule of Antigravity, #1629).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use daimon_adapter_kit::journal::safe;
use daimon_adapter_kit::{
    Backend, End, Journal, Kit, Msg, Native, Offer, OpenReq, Proc, SteerAnswer, Transport,
};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ControllerOp, ControllerReply, GoalView, InterruptSupport, Request,
    TurnInput,
};
use daimon_core::ids::{AttemptId, ConversationId, RequestId};
use daimon_core::model::Spend;
use serde_json::{Value, json};

use crate::antigravity::{Asker, IMAGES, images};

mod lean;
mod log;
mod models;
mod own;

const START: Duration = Duration::from_secs(30);
const RELOCATE: Duration = Duration::from_secs(3);
/// How long a session that another Muse process holds is waited for.
const WRITER_WAIT: Duration = Duration::from_secs(10);
/// The kind of Muse's error for a session it does not have.
const NOT_FOUND: &str = "\"sessionNotFound\"";
/// How long Muse may take to put away a turn that just ended.
const SETTLE: Duration = Duration::from_secs(2);
const GOAL_WAIT: Duration = Duration::from_secs(2);
/// The one model of the Contributor subscription.
const MODEL: &str = "muse-wonder-1.0-contributor";
const MAX_IDENTITY_BYTES: usize = 16 * 1024;
const PAGE: usize = 500;
const MAX_PAGES: usize = 200;

#[derive(Default)]
pub(crate) struct Muse {
    proc: Option<Proc>,
    /// The session Muse runs, its durable log and its last user message.
    session: String,
    /// Whether no prompt was sent to it, and the session it goes on from.
    unused: bool,
    before: Option<String>,
    /// A session without a turn that this one took the place of.
    replaced: Option<String>,
    log: PathBuf,
    last_user: Option<String>,
    /// The id the core knows, and the file that says which session is in use
    /// for it.
    named: String,
    alias: PathBuf,
    workspace: PathBuf,
    conversation: String,
    identity: String,
    mcp: Vec<String>,
    /// The only MCP servers Muse may run, when the owner listed them.
    granted: Option<Vec<String>>,
    seq: u64,
    pending: HashMap<String, Pending>,
    ours: Option<Ours>,
    /// The turn Muse runs now, ours or its own.
    running: Option<String>,
    /// The message being written: its item and its text so far.
    draft: (String, String),
    /// The turn and the asker Muse works for now.
    of: Whose,
    /// The tools that run, and those that outlived their turn. What these
    /// wrote reaches the model in any later turn, so an entry stays until Muse
    /// says that nothing is left.
    work: HashMap<String, Work>,
    /// The model has spoken in this process. What became of the work of an
    /// earlier one is told to it in the first turn, and Muse counts only live
    /// work, so before that its word settles nothing.
    spoke: bool,
    /// What the file says, and whether that is less than it should.
    kept: Option<lean::InUse>,
    unsaved: bool,
    /// Those of `work` that Muse was done with before the prompt in hand.
    settled: Vec<String>,
    /// Who asks for the prompt in hand.
    asker: Option<Asker>,
    /// The committed prompt could not be sent, which is still to be told.
    unsent: bool,
    images: Vec<Value>,
    image_note: String,
    /// How much of the ledger of generation jobs was read.
    ledger: u64,
    /// The continuity block of a lean resume, until a prompt with it runs.
    seed: Option<String>,
}

/// The native turn that started something, and its asker where known.
#[derive(Clone, Default, PartialEq)]
struct Whose {
    turn: String,
    asker: Option<Asker>,
}

struct Work {
    of: Whose,
    /// It went to the background, or its turn ended before it.
    background: bool,
    over: bool,
}

impl Work {
    fn unknown() -> Self {
        Self::left(None)
    }

    /// Of a process that is gone.
    fn left(asker: Option<Asker>) -> Self {
        Self {
            of: Whose {
                turn: String::new(),
                asker,
            },
            background: true,
            over: true,
        }
    }
}

/// The turn of the committed prompt.
struct Ours {
    /// Its id; the command's own until Muse names another.
    turn: String,
    command: String,
    asker: Option<Asker>,
    /// No prompt was sent to this session before.
    first: bool,
    started: bool,
    stop: bool,
    /// Taken back from the queue, while Muse still runs another turn.
    withdrawn: bool,
    /// Steers that wait for its start.
    held: Vec<(AttemptId, String)>,
}

enum Pending {
    Start(String),
    Steer(AttemptId),
}

/// A `UUIDv7`, as Muse wants every command named.
fn command() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn text_input(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn kind(error: &Value) -> &str {
    error["data"]["kind"].as_str().unwrap_or_default()
}

/// The harness refused to take a prompt: it never ran. Any other error leaves
/// the result unknown.
fn start_refused(error: &Value) -> End {
    match kind(error) {
        "overloaded" => End::Busy,
        "commandRejected" | "invalidParams" => End::Unavailable,
        _ => End::Failed(format!("turn/start: {error}")),
    }
}

/// The items that are work of a turn. Reasoning, notices, compactions and the
/// reminders Muse adds to each turn by itself are only signs of life.
fn is_tool(item: &Value) -> bool {
    matches!(
        item["kind"].as_str(),
        Some("toolCall" | "userShell" | "subagent" | "workflow" | "skillRead" | "webSearch")
    )
}

impl Muse {
    fn meta(kit: &Kit) -> bool {
        kit.args.option("provider") != Some("echo")
    }

    /// The command line of `muse serve`, as the old engine gives it: MCP
    /// servers and the identity are settings of the process, and Muse starts
    /// those servers only in a trusted workspace.
    fn serve_args(&self, kit: &Kit, offer: &mut Offer) -> Result<Vec<String>, String> {
        let provider = match kit.args.option("provider") {
            None | Some("meta") => "meta",
            Some("echo") => "echo",
            Some(other) => return Err(format!("provider {other} is neither meta nor echo")),
        };
        let mut args = [
            "serve",
            "--provider",
            provider,
            "--disable-request-user-input",
        ]
        .map(String::from)
        .to_vec();
        for s in offer.servers.clone() {
            let server = match s.transport {
                Transport::Stdio { command, args } => json!({ "command": command, "args": args }),
                Transport::Http { url } => json!({ "url": url }),
            };
            args.extend(["-c".into(), format!("mcpServers.{}={server}", s.name)]);
        }
        if provider == "meta" {
            if !self.identity.trim().is_empty() {
                let text = json!(self.identity);
                args.extend(["-c".into(), format!("run.system_prompt_append={text}")]);
            }
            args.extend(["--model", MODEL, "--contributor-mode", "on"].map(String::from));
        }
        args.extend(["--disable-sandbox", "--trust-workspace"].map(String::from));
        Ok(args)
    }

    /// Starts Muse in `cwd` with `session`, or a new one. It takes the place of
    /// the running process, which must be gone: one at a time holds a session.
    fn launch(
        &mut self,
        kit: &mut Kit,
        cwd: &Path,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<(), String> {
        if let Some(path) = kit
            .args
            .servers
            .as_ref()
            .and_then(|_| own::servers(&kit.args, cwd))
        {
            return Err(format!(
                "the owner selected the MCP servers, and Muse would start others too: {}",
                path.display()
            ));
        }
        self.shutdown(kit);
        let conversation = ConversationId::new(&self.conversation);
        let mut offer = kit.mcp_servers("muse", &self.mcp, &conversation);
        let args = self.serve_args(kit, &mut offer)?;
        let mut p = kit.spawn_tree(&args, cwd)?;
        let hello = kit
            .rpc(
                &mut p,
                "initialize",
                &json!({
                    "clientInfo": { "name": "daimon_core", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "experimentalApi": true, "userInputDialogs": false },
                }),
                START,
            )
            .map_err(|e| format!("initialize: {e}"))?;
        if hello["schema"]["version"] != 1
            || hello["sessionDurability"] != "durable"
            || hello["experimentalApi"] != true
        {
            return Err("a durable MSP v1 host with its experimental methods is required".into());
        }
        p.send(&json!({ "jsonrpc": "2.0", "method": "initialized" }));
        let mut session = session.map(str::to_string);
        let mut opened = Self::open_session(kit, &mut p, cwd, session.as_deref(), timeout);
        if self.unused && opened.as_ref().is_err_and(|e| e.contains(NOT_FOUND)) {
            // Muse removes a session that never had a turn.
            self.replaced = session;
            session = self.before.take();
            if session.is_some() {
                (self.unused, self.seed) = (false, None);
            }
            opened = Self::open_session(kit, &mut p, cwd, session.as_deref(), timeout);
        }
        let opened = opened?;
        let id = opened["sessionId"].as_str().unwrap_or_default();
        if id.is_empty() || session.as_ref().is_some_and(|s| s != id) || opened["status"] != "idle"
        {
            return Err(format!("Muse did not open the session at rest: {opened}"));
        }
        if opened["approvalMode"]["mode"] != "allowAll" {
            let set = json!({ "sessionId": id, "commandId": command(), "mode": "allowAll" });
            let set = kit
                .rpc(&mut p, "session/setApprovalMode", &set, START)
                .map_err(|e| format!("session/setApprovalMode: {e}"))?;
            if set["effectiveMode"]["mode"] != "allowAll" {
                return Err("Muse keeps asking for approvals".into());
            }
        }
        self.session = id.to_string();
        self.log = PathBuf::from(opened["path"].as_str().unwrap_or_default());
        self.proc = Some(p);
        let names = offer.servers.iter().map(|s| s.name.clone());
        self.granted = kit.args.servers.is_some().then(|| names.collect());
        if session.is_none() {
            self.unused = true;
            self.work.clear();
        }
        if opened["quiescent"] == false {
            // Left by a process that is gone; whose it is, is not known.
            self.work.insert(String::new(), Work::unknown());
        }
        if let Err(e) = self.check_servers(kit).and_then(|()| self.keep(kit)) {
            self.kill(kit);
            return Err(e);
        }
        kit.mcp_applied(&offer);
        Ok(())
    }

    /// Writes down which session is in use, when that changed.
    fn keep(&mut self, kit: &Kit) -> Result<(), String> {
        if self.named.is_empty() {
            self.named.clone_from(&self.session);
        }
        self.alias = self.alias(kit);
        self.kept = None;
        self.save()
    }

    /// Where it fails the last file stays. It names the asker of the prompt
    /// that is open, so it says no less than there is; `tick` tries again.
    fn save(&mut self) -> Result<(), String> {
        let now = self.in_use();
        if self.kept.as_ref() == Some(&now) {
            self.unsaved = false;
            return Ok(());
        }
        let saved = now
            .write(&self.alias)
            .map_err(|e| format!("the session in use cannot be written down: {e}"));
        match &saved {
            Ok(()) => self.kept = Some(now),
            Err(e) if !self.unsaved => eprintln!("{e}"),
            Err(_) => {}
        }
        self.unsaved = saved.is_err();
        saved
    }

    /// Who may have work in the session.
    fn left(&self) -> Vec<Option<Asker>> {
        let open = self.ours.iter().map(|o| &o.asker);
        let mut left = Vec::new();
        for asker in self.work.values().map(|w| &w.of.asker).chain(open) {
            if !left.contains(asker) {
                left.push(asker.clone());
            }
        }
        left.sort();
        left
    }

    fn set_left(&mut self, left: Vec<Option<Asker>>) {
        let left = left.into_iter().enumerate();
        self.work = left
            .map(|(n, asker)| (format!("left-{n}"), Work::left(asker)))
            .collect();
    }

    fn in_use(&self) -> lean::InUse {
        lean::InUse {
            session: self.session.clone(),
            before: self.before.clone(),
            unused: self.unused,
            left: self.left(),
        }
    }

    /// Opens the session and gives its description. A resumed one gets its
    /// workspace every time: Muse keeps the first one as the session's own.
    fn open_session(
        kit: &mut Kit,
        p: &mut Proc,
        cwd: &Path,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let end = Instant::now() + WRITER_WAIT;
        loop {
            let mut params = json!({ "commandId": command(), "recoveryMode": "off",
                                     "workspaceRoot": cwd, "workspaceRoots": [cwd] });
            let method = if let Some(id) = session {
                params["sessionId"] = json!(id);
                params["autoRecover"] = json!(false);
                params["excludeItems"] = json!(true);
                "session/resume"
            } else {
                params["approvalMode"] = json!("allowAll");
                "session/start"
            };
            match kit.rpc(p, method, &params, timeout) {
                // The process of a worker that died may still be ending.
                Err(e) if kind(&e) == "sessionInUse" && Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(200));
                }
                r => {
                    return r
                        .map(|r| r["session"].clone())
                        .map_err(|e| format!("{method}: {e}"));
                }
            }
        }
    }

    fn call(&mut self, kit: &mut Kit, method: &str, params: &Value) -> Result<Value, String> {
        let p = self.proc.as_mut().ok_or("muse serve is not running")?;
        kit.rpc(p, method, params, START)
            .map_err(|e| format!("{method}: {e}"))
    }

    /// With an owner's list, what Muse itself says it runs must be in it.
    fn check_servers(&mut self, kit: &mut Kit) -> Result<(), String> {
        let Some(granted) = self.granted.clone() else {
            return Ok(());
        };
        let params = json!({ "sessionId": self.session });
        let inventory = self.call(kit, "mcpServer/readInventory", &params)?;
        let running = inventory["servers"]
            .as_array()
            .ok_or("mcpServer/readInventory named no servers")?;
        match running
            .iter()
            .find(|s| !granted.iter().any(|g| s["name"] == *g))
        {
            Some(s) => Err(format!(
                "Muse runs an MCP server outside the owner's list: {}",
                s["name"]
            )),
            None => Ok(()),
        }
    }

    /// The turn runs on the subscription, or not at all.
    fn check_account(&mut self, kit: &mut Kit) -> Result<(), String> {
        if !Self::meta(kit) {
            return Ok(());
        }
        let account = self.call(kit, "account/read", &json!({}))?;
        if account["state"] == "accountLogin" && account["credentialRequired"] == true {
            Ok(())
        } else {
            Err("Muse is not signed in with the subscription account".into())
        }
    }

    fn send(&mut self, method: &str, params: &Value, pending: Option<Pending>) -> bool {
        self.seq += 1;
        let id = format!("a{}", self.seq);
        if let Some(p) = pending {
            self.pending.insert(id.clone(), p);
        }
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.proc.as_mut().is_some_and(|p| p.send(&msg))
    }

    fn steer_now(&mut self, attempt: &AttemptId, turn: &str, text: &str) -> bool {
        let params = json!({ "commandId": command(), "sessionId": self.session,
                             "expectedTurnId": turn, "input": [text_input(text)] });
        self.send("turn/steer", &params, Some(Pending::Steer(attempt.clone())))
    }

    /// Stops what Muse runs, and takes our prompt back where it still waits.
    fn stop(&mut self) {
        let turns = [
            (
                "turn/unqueue",
                self.ours
                    .as_ref()
                    .filter(|o| !o.started)
                    .map(|o| o.turn.clone()),
            ),
            ("turn/interrupt", self.running.clone()),
        ];
        for (method, turn) in turns {
            if let Some(turn) = turn {
                let params =
                    json!({ "commandId": command(), "sessionId": self.session, "turnId": turn });
                self.send(method, &params, None);
            }
        }
    }

    /// The session's events, newest first, until `each` has enough. False when
    /// the beginning was not reached.
    fn events(
        &mut self,
        kit: &mut Kit,
        mut each: impl FnMut(&Value) -> bool,
    ) -> Result<bool, String> {
        let mut params =
            json!({ "sessionId": self.session, "direction": "backward", "limit": PAGE });
        for _ in 0..MAX_PAGES {
            let page = self.call(kit, "view/page", &params)?;
            for event in page["events"].as_array().into_iter().flatten().rev() {
                if !each(event) {
                    return Ok(false);
                }
            }
            if page["nextCursor"].is_null() {
                return Ok(true);
            }
            params["cursor"] = page["nextCursor"].clone();
        }
        Ok(false)
    }

    /// Reads the session's last user message; an empty session has none.
    fn read_last_user(&mut self, kit: &mut Kit) -> Result<(), String> {
        let mut last = None;
        self.events(kit, |e| {
            last = user_message(e).map(|(id, _)| id);
            last.is_none()
        })?;
        self.last_user = last;
        Ok(())
    }

    fn resume(&mut self, kit: &mut Kit, id: &str) -> Result<(), String> {
        let ws = self.workspace.clone();
        self.launch(kit, &ws, Some(id), START)?;
        self.read_last_user(kit)?;
        if self.last_user.is_some() || self.before.is_none() {
            return Ok(());
        }
        // Muse did find the session, but its first prompt, with the account of
        // the topic, never arrived: the one before it goes on.
        let (before, unused) = (self.before.take(), self.unused);
        (self.unused, self.seed) = (false, None);
        if let Err(e) = self.launch(kit, &ws, before.as_deref(), START) {
            (self.unused, self.before) = (unused, before);
            return Err(e);
        }
        self.read_last_user(kit)
    }

    /// Asks Muse whether anything is left of the work it had in the background.
    /// It counts a result that the model has not been told yet.
    fn settle(&mut self, kit: &mut Kit) -> Result<(), String> {
        self.settled.clear();
        let end = Instant::now() + SETTLE;
        while !self.work.is_empty() {
            let params = json!({ "sessionId": self.session });
            let read = self.call(kit, "session/read", &params)?;
            if read["session"]["quiescent"] == true {
                if self.spoke {
                    self.settled = self.work.keys().cloned().collect();
                }
                return Ok(());
            }
            // It may still be putting away the turn that just ended.
            let over = self.running.is_none() && self.work.values().all(|w| w.over);
            if !over || Instant::now() > end {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Nothing of this session can still report, now or on a schedule. With
    /// work not yet put away, its report may be among what Muse wrote and
    /// nobody read, so it is for the next turn to see.
    fn at_rest(&mut self, kit: &mut Kit) -> bool {
        if self.running.is_some() || !self.work.is_empty() {
            return false;
        }
        let params = json!({ "sessionId": self.session });
        let planned = self.call(kit, "schedule/list", &params);
        planned.is_ok_and(|p| p["schedules"].as_array().is_some_and(Vec::is_empty))
    }

    /// The one turn all the work in the background is of, if it is one.
    fn origin(&self) -> Option<(&String, &Work)> {
        let first = self.work.iter().next()?;
        let one = self.work.values().all(|w| w.of == first.1.of);
        Some(first).filter(|_| one)
    }

    /// Whether another asker has work in the session whose result the model
    /// may be told, and repeat, in our turn.
    fn doubt(&self) -> bool {
        let Some(ours) = self.ours.as_ref().filter(|o| o.started) else {
            return false;
        };
        self.work
            .values()
            .any(|w| w.of.turn != ours.turn && (w.of.asker.is_none() || w.of.asker != ours.asker))
    }

    /// A message of the turn that runs: its answer, unless that is in doubt.
    fn told(&self, text: String, native: fn(String) -> Native) -> Option<Native> {
        if text.trim().is_empty() {
            None
        } else if self.doubt() {
            Some(Native::Elsewhere { tool: None, text })
        } else {
            Some(native(text))
        }
    }

    /// A message cut by the end of its turn. The kit has it as a draft, unless
    /// it was in doubt.
    fn cut(&mut self, out: &mut Vec<Native>) {
        let (_, text) = std::mem::take(&mut self.draft);
        if self.doubt() {
            out.extend(self.told(text, Native::Part));
        }
    }

    /// Follows a tool of the turn that runs, or of an earlier one.
    fn track(&mut self, id: &str, item: &Value, over: bool) {
        if self.running.is_some() && item["turnId"] == json!(self.running) {
            let of = self.of.clone();
            self.work.entry(id.into()).or_insert(Work {
                of,
                background: false,
                over: false,
            });
        }
        let Some(work) = self.work.get_mut(id) else {
            return;
        };
        work.background |= item["background"] == true
            || item["backgroundStatus"].is_object()
            || item["releaseCause"].is_string();
        work.over |= over;
        if work.over && !work.background {
            self.work.remove(id);
        }
    }

    /// A session past the owner's threshold is left as history, and a new one
    /// goes on from a short account of the topic.
    fn renew(&mut self, kit: &mut Kit) -> Result<(), String> {
        let goal = ask_goal(kit);
        let mut exchanges = lean::Exchanges::default();
        self.events(kit, |e| exchanges.take(e))?;
        let checkpoint = std::fs::read_to_string(self.workspace.join("CONTINUITY.md")).ok();
        let seed = lean::seed(checkpoint.as_deref(), goal.as_ref(), &exchanges);
        let (old, old_log) = (self.session.clone(), self.log.clone());
        let ws = self.workspace.clone();
        let before = self.before.replace(old.clone());
        if let Err(e) = self.launch(kit, &ws, None, START) {
            // The next turn resumes the session that is left.
            (self.session, self.log, self.before) = (old, old_log, before);
            self.unused = false;
            return Err(format!("lean resume: {e}"));
        }
        eprintln!("lean resume: {old} is history, {} goes on", self.session);
        self.last_user = None;
        self.seed = Some(seed);
        Ok(())
    }

    /// Where the session of a lean resume is written down.
    fn alias(&self, kit: &Kit) -> PathBuf {
        kit.args
            .state_dir
            .join(format!("muse-session-{}.json", safe(&self.named)))
    }

    /// The images of the prompt: for the model, and as files of the workspace
    /// for the tools that take a path.
    fn take_images(&mut self, kit: &Kit, inputs: &[TurnInput]) -> Result<(), String> {
        let attached = || inputs.iter().flat_map(|i| &i.attachments);
        let read = images(&kit.args, attached())?;
        let mut paths = Vec::new();
        self.images.clear();
        let kept = attached().filter(|a| IMAGES.contains(&a.media_type.as_str()));
        for (a, image) in kept.zip(read) {
            let hex = a.digest.strip_prefix("sha256:").unwrap_or(&a.digest);
            let end = if a.media_type == "image/png" {
                "png"
            } else {
                "jpg"
            };
            let path = format!("telegram_images/{}.{end}", hex.to_ascii_lowercase());
            save_image(&self.workspace.join(&path), &image["data"])
                .map_err(|e| format!("{path}: {e}"))?;
            paths.push(path);
            self.images
                .push(json!({ "type": "image", "mediaType": image["mimeType"],
                                     "base64Data": image["data"] }));
        }
        self.image_note = if paths.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n[Gateway: the human attached {} picture(s) to this message. They are shown above and saved in this workspace as {}. For a 3D model of what one shows, pass its path as image_path to generate_3d_model.]",
                paths.len(),
                paths.join(", ")
            )
        };
        Ok(())
    }

    /// How the turn ended, from Muse's own report and its durable log.
    fn ended(&self, kit: &Kit, p: &Value) -> End {
        let turn = p["turnId"].as_str().unwrap_or_default();
        let terminal = p["terminal"].as_str().unwrap_or_default();
        if terminal == "cancelled" {
            return End::Interrupted;
        }
        let limit = log::limit(&p["error"]);
        if terminal != "completed" && limit.is_none() {
            return End::Failed(format!("{terminal}: {}", p["error"]));
        }
        let identity = self.identity.trim();
        if Self::meta(kit)
            && !identity.is_empty()
            && log::identity(&self.log, turn).as_deref().map(str::trim) != Some(identity)
        {
            return End::Failed("Muse did not record the standing identity for this turn".into());
        }
        match limit {
            Some(limit) => {
                let worked = !log::refused_before_work(&self.log, turn);
                End::Quota {
                    reset: limit.reset.filter(|_| !worked),
                    worked,
                }
            }
            None => End::Completed,
        }
    }

    fn item(&mut self, method: &str, item: &Value, out: &mut Vec<Native>) {
        let id = item["itemId"].as_str().unwrap_or_default();
        let over = method == "item/completed";
        if item["kind"] == "userMessage" {
            if over {
                self.last_user = Some(id.to_string());
            }
            return;
        }
        if is_tool(item) {
            self.track(id, item, over);
        }
        if self.running.is_none() || item["turnId"] != json!(self.running) {
            // The rest of an earlier turn's tool.
            out.extend((over && is_tool(item)).then(|| Native::ToolEnd(id.to_string())));
            return;
        }
        if item["kind"] == "agentMessage" {
            if !over {
                if self.draft.0 != id {
                    self.draft = (id.to_string(), String::new());
                }
                return;
            }
            self.draft = Default::default();
            let text = item["text"].as_str().unwrap_or_default().to_string();
            self.spoke = true;
            let aside = item["messagePhase"] == "commentary";
            out.extend(self.told(text, if aside { Native::Aside } else { Native::Part }));
        } else if matches!(item["kind"].as_str(), Some("scheduledFire" | "peerMessage")) {
            // It brings what somebody asked for another time, or elsewhere.
            self.work.insert(id.into(), Work::unknown());
            let _ = self.save();
            out.push(if self.ours.as_ref().is_some_and(|o| o.started) {
                Native::DraftsOver
            } else {
                Native::Woken(None)
            });
        } else if is_tool(item) {
            out.push(Native::Work(Spend::default()));
            if method == "item/started" {
                // Muse asks nobody before a tool.
                out.extend([Native::ToolStart(id.to_string()), Native::Unrefused]);
            } else if over {
                out.push(Native::ToolEnd(id.to_string()));
            }
        } else {
            out.push(Native::Busy);
        }
    }

    fn turn_started(&mut self, p: &Value, out: &mut Vec<Native>) {
        let turn = p["turnId"].as_str().unwrap_or_default().to_string();
        self.running = Some(turn.clone());
        self.draft = Default::default();
        let ours = self
            .ours
            .as_mut()
            .filter(|o| o.turn == turn || p["commandId"] == o.command);
        let Some(ours) = ours else {
            // Work in the background woke Muse; whose it is, is known only
            // when all of it is of one turn.
            let of = self.origin().map(|(id, w)| (id.clone(), w.of.clone()));
            let (tool, of) = of.unzip();
            self.of = of.unwrap_or_default();
            let tool = tool.filter(|_| !self.of.turn.is_empty());
            out.push(Native::Woken(tool));
            return;
        };
        ours.turn.clone_from(&turn);
        ours.started = true;
        self.of = Whose {
            turn: turn.clone(),
            asker: ours.asker.clone(),
        };
        self.seed = None;
        for id in self.settled.drain(..) {
            self.work.remove(&id);
        }
        let (stop, held) = (ours.stop, std::mem::take(&mut ours.held));
        out.push(Native::Echoed);
        for (attempt, text) in held {
            if !self.steer_now(&attempt, &turn, &text) {
                let answer = SteerAnswer::Declined;
                out.push(Native::SteerAck { attempt, answer });
            }
        }
        if stop {
            self.stop();
        }
    }

    /// Our prompt is proven not to have run: where it was the first one, the
    /// session is still without a turn.
    fn never_ran(&mut self) {
        if self.ours.as_ref().is_some_and(|o| o.first) {
            self.unused = true;
        }
    }

    /// Our turn is over, or never was: no steer waits for it any more.
    fn close(&mut self, end: Native, out: &mut Vec<Native>) {
        let held = self.ours.take().map(|o| o.held).unwrap_or_default();
        out.extend(held.into_iter().map(|(attempt, _)| Native::SteerAck {
            attempt,
            answer: SteerAnswer::Declined,
        }));
        out.push(end);
        let _ = self.save();
    }

    fn turn_completed(&mut self, kit: &Kit, p: &Value, out: &mut Vec<Native>) {
        self.cut(out);
        // While another asker has work here a file may be theirs, as a text may.
        let doubt = self.doubt();
        for made in models::since(&self.workspace, &mut self.ledger) {
            let (path, name, digest) = (made.path, made.name, made.digest);
            out.push(if doubt {
                let text = daimon_adapter_kit::files::ready(&name, &path);
                Native::Elsewhere { tool: None, text }
            } else {
                Native::File { path, name, digest }
            });
        }
        self.running = None;
        for work in self.work.values_mut() {
            work.background = true;
        }
        if self.ours.as_ref().is_some_and(|o| p["turnId"] == o.turn) {
            let end = self.ended(kit, p);
            if let End::Failed(reason) = &end {
                eprintln!("turn: {reason}");
            }
            self.close(Native::Ended(end), out);
        } else {
            out.push(Native::Ended(End::Completed));
            if self.ours.as_ref().is_some_and(|o| o.withdrawn) {
                self.close(Native::NeverRan, out);
            }
        }
    }

    fn answer(&mut self, v: &Value, out: &mut Vec<Native>) {
        let error = v.get("error");
        match self.pending.remove(v["id"].as_str().unwrap_or_default()) {
            Some(Pending::Start(command)) => {
                let Some(ours) = self.ours.as_mut().filter(|o| o.command == command) else {
                    return;
                };
                if let Some(e) = error {
                    eprintln!("turn/start: {e}");
                    let end = start_refused(e);
                    if matches!(end, End::Busy | End::Unavailable) {
                        self.never_ran();
                    }
                    self.close(Native::Ended(end), out);
                    return;
                }
                if let Some(turn) = v["result"]["turnId"].as_str() {
                    ours.turn = turn.to_string();
                }
                if ours.stop && !ours.started {
                    self.stop();
                }
            }
            Some(Pending::Steer(attempt)) => out.push(Native::SteerAck {
                attempt,
                answer: if error.is_none() {
                    SteerAnswer::Joined
                } else {
                    SteerAnswer::Declined
                },
            }),
            None => {}
        }
    }

    /// Muse asks something. Nobody is here to approve: an approval, which
    /// `allowAll` leaves only to a few protected writes, is denied.
    fn asked(&mut self, v: &Value) {
        let p = &v["params"];
        let approval = v["method"] == "approval/request";
        let mut reply = json!({ "jsonrpc": "2.0", "id": v["id"] });
        if approval {
            reply["result"] = json!({});
        } else {
            reply["error"] = json!({ "code": -32601, "message": "not offered" });
        }
        if let Some(proc) = self.proc.as_mut() {
            proc.send(&reply);
        }
        let mut choices = p["availableChoices"].as_array().into_iter().flatten();
        if approval && let Some(no) = choices.find(|c| c["decision"] == "denied") {
            let params = json!({ "commandId": command(), "sessionId": p["sessionId"],
                                 "approvalId": p["approvalId"], "choiceId": no["choiceId"],
                                 "requirementId": p["currentRequirementId"] });
            self.send("approval/decide", &params, None);
        }
    }
}

/// The id and the text of a user message.
fn user_message(event: &Value) -> Option<(String, String)> {
    let item = &event["params"]["item"];
    let user = event["method"] == "item/completed" && item["kind"] == "userMessage";
    let text = item["text"].as_str().unwrap_or_default();
    user.then(|| Some((item["itemId"].as_str()?.into(), text.into())))?
}

fn save_image(path: &Path, data: &Value) -> std::io::Result<()> {
    use base64::Engine as _;
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_str().unwrap_or_default())
        .map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let mut new = std::fs::OpenOptions::new();
    match new.write(true).create_new(true).mode(0o600).open(path) {
        // The name is the digest of the content.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        file => file?.write_all(&bytes),
    }
}

/// The topic's goal, which the core holds. Without an answer, the new session
/// can still ask for it with its own tool.
fn ask_goal(kit: &mut Kit) -> Option<GoalView> {
    let call = RequestId::new(kit.next_id("goal"));
    Kit::emit(&AdapterEvent::ControllerCall {
        call: call.clone(),
        turn: None,
        op: ControllerOp::GoalGet,
    });
    match kit.wait_msg(
        GOAL_WAIT,
        |m| matches!(m, Msg::Request(Request::Controller { call: c, .. }) if *c == call),
    ) {
        Some(Msg::Request(Request::Controller {
            reply: ControllerReply::Ok { goal, .. },
            ..
        })) => goal,
        _ => None,
    }
}

impl Backend for Muse {
    fn harness(&self) -> &'static str {
        "muse"
    }

    fn capabilities(&self, profile: &str) -> Option<Capabilities> {
        (profile == "muse").then(|| Capabilities {
            resume: true,
            steer: true,
            interrupt: Some(InterruptSupport::Native),
            acceptance_receipt: true,
            work_receipt: true,
            controller_tools: true,
            attachments: IMAGES.map(String::from).to_vec(),
            ..Capabilities::default()
        })
    }

    fn takes_mcp_servers(&self, _profile: &str) -> bool {
        true
    }

    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String> {
        if req.identity.len() > MAX_IDENTITY_BYTES || req.identity.contains('\0') {
            return Err(format!(
                "the standing identity is over {MAX_IDENTITY_BYTES} bytes or holds a NUL"
            ));
        }
        lean::threshold(&kit.args)?;
        self.workspace = PathBuf::from(&req.workspace);
        self.ledger = models::length(&self.workspace);
        self.conversation.clone_from(&req.conversation.0);
        self.identity.clone_from(&req.identity);
        self.mcp.clone_from(&req.mcp);
        self.named = req.native.clone().unwrap_or_default();
        if self.named.is_empty() {
            let ws = self.workspace.clone();
            self.launch(kit, &ws, None, START)?;
        } else {
            let now = lean::InUse::read(&self.alias(kit), &self.named)?;
            (self.before, self.unused) = (now.before, now.unused);
            self.set_left(now.left);
            self.resume(kit, &now.session)?;
        }
        Ok(self.named.clone())
    }

    fn revive(&mut self, kit: &mut Kit) -> Result<(), String> {
        if self.proc.as_mut().is_some_and(Proc::alive) {
            return Ok(());
        }
        let session = self.session.clone();
        self.resume(kit, &session)
    }

    fn attach(&mut self, kit: &mut Kit, inputs: &[TurnInput]) -> Result<(), String> {
        let command = inputs.iter().any(|i| i.text.starts_with('/'));
        if let Some(most) = lean::threshold(&kit.args)?
            && self.last_user.is_some()
            && !command
            && log::prompt_tokens(&self.log) >= most
            && self.at_rest(kit)
        {
            self.renew(kit)?;
        }
        self.settle(kit)?;
        self.asker = Asker::of(inputs);
        self.check_account(kit)?;
        self.check_servers(kit)?;
        self.take_images(kit, inputs)
    }

    fn submit(&mut self, _kit: &mut Kit, text: &str) -> Result<(), String> {
        let command = command();
        let first = std::mem::take(&mut self.unused);
        self.ours = Some(Ours {
            turn: command.clone(),
            command: command.clone(),
            asker: self.asker.take(),
            first,
            started: false,
            stop: false,
            withdrawn: false,
            held: Vec::new(),
        });
        // From here on a turn may run, and leave work behind, whatever becomes
        // of this process.
        if self.save().is_err() {
            self.ours = None;
            (self.unused, self.unsent) = (first, true);
            return Ok(());
        }
        let text = format!(
            "{}{text}{}",
            self.seed.as_deref().unwrap_or_default(),
            std::mem::take(&mut self.image_note)
        );
        let mut input = vec![text_input(&text)];
        input.append(&mut self.images);
        let params = json!({ "commandId": command, "sessionId": self.session, "input": input });
        if self.send("turn/start", &params, Some(Pending::Start(command))) {
            Ok(())
        } else {
            Err("Muse does not read".into())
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
        let ours = self.ours.as_mut().ok_or("the native turn already ended")?;
        if !ours.started {
            ours.held.push((attempt.clone(), text.to_string()));
            return Ok(());
        }
        let turn = ours.turn.clone();
        if self.steer_now(attempt, &turn, text) {
            Ok(())
        } else {
            Err("Muse does not read".into())
        }
    }

    fn interrupt(&mut self, _kit: &mut Kit) {
        if let Some(ours) = self.ours.as_mut() {
            ours.stop = true;
        }
        self.stop();
    }

    fn translate(&mut self, kit: &mut Kit, generation: u64, v: Value) -> Vec<Native> {
        let mut out = Vec::new();
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return out;
        }
        let Some(method) = v["method"].as_str() else {
            self.answer(&v, &mut out);
            return out;
        };
        if v.get("id").is_some() {
            self.asked(&v);
            return out;
        }
        let p = &v["params"];
        if p["sessionId"] != self.session {
            return out;
        }
        match method {
            "turn/started" => self.turn_started(p, &mut out),
            "turn/completed" => self.turn_completed(kit, p, &mut out),
            "turn/unqueued" if self.ours.as_ref().is_some_and(|o| p["turnId"] == o.turn) => {
                self.never_ran();
                if let Some(ours) = self.ours.as_mut().filter(|_| self.running.is_some()) {
                    // The stop is done when that turn is over too.
                    ours.withdrawn = true;
                } else {
                    self.close(Native::NeverRan, &mut out);
                }
            }
            "item/delta" if p["itemId"] == self.draft.0 && !self.draft.0.is_empty() => {
                self.draft
                    .1
                    .push_str(p["delta"].as_str().unwrap_or_default());
                out.push(if self.doubt() {
                    Native::Busy
                } else {
                    Native::Text(self.draft.1.clone())
                });
            }
            "item/started" | "item/updated" | "item/completed" => {
                self.item(method, &p["item"], &mut out);
            }
            "item/delta" | "turn/retryScheduled" | "turn/modelRetryScheduled" => {
                out.push(Native::Busy);
            }
            _ => {}
        }
        out
    }

    fn exited(&mut self, _kit: &mut Kit, generation: u64) -> Vec<Native> {
        if self
            .proc
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.cut(&mut out);
        self.forget();
        out.push(Native::Gone);
        out
    }

    fn tick(&mut self, _kit: &mut Kit) -> Vec<Native> {
        if self.unsaved {
            let _ = self.save();
        }
        let unsent = std::mem::take(&mut self.unsent);
        unsent
            .then_some(Native::Ended(End::Unavailable))
            .into_iter()
            .collect()
    }

    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String> {
        let to = PathBuf::from(workspace);
        if !to.is_dir() {
            return Err(format!("{workspace} is not a directory"));
        }
        if self.running.is_some() {
            return Err("Muse is at work; try again when it is done".into());
        }
        // Muse moves a session only while no process has it open. When it does
        // not, the next turn resumes it where it was.
        let session = self.session.clone();
        self.launch(kit, &to, Some(&session), RELOCATE)?;
        self.workspace = to;
        self.ledger = models::length(&self.workspace);
        Ok(())
    }

    /// The anchor is the last user message itself, or the empty session.
    fn anchor_id(&mut self, _kit: &mut Kit) -> Option<String> {
        self.last_user
            .clone()
            .or_else(|| Some(self.session.clone()))
    }

    fn anchors_by_reference(&self) -> bool {
        true
    }

    fn history_with_anchors(
        &mut self,
        kit: &mut Kit,
        _journal: &Journal,
        refs: &[String],
    ) -> (Vec<(u64, String)>, Vec<Option<u64>>) {
        let mut missing: Vec<&String> = refs.iter().collect();
        let mut found = Vec::new();
        let whole = !missing.is_empty()
            && self
                .events(kit, |e| {
                    if let Some((id, text)) = user_message(e) {
                        missing.retain(|r| **r != id);
                        found.push((id, text));
                    }
                    !missing.is_empty()
                })
                .unwrap_or_else(|e| {
                    eprintln!("history: {e}");
                    found.clear();
                    false
                });
        found.reverse();
        let mut known: BTreeMap<&str, u64> = (1..)
            .zip(&found)
            .map(|(n, (id, _))| (id.as_str(), n))
            .collect();
        if whole {
            known.insert(&self.session, 0);
            if let Some(empty) = &self.replaced {
                known.insert(empty, found.len() as u64);
            }
        }
        let placed = refs
            .iter()
            .map(|r| known.get(r.as_str()).copied())
            .collect();
        let history = (0..)
            .zip(found.iter().map(|(_, text)| text.clone()))
            .collect();
        (history, placed)
    }

    fn shutdown(&mut self, _kit: &mut Kit) {
        if let Some(mut p) = self.proc.take() {
            p.finish(1_000);
        }
        self.forget();
    }

    fn kill(&mut self, _kit: &mut Kit) {
        if let Some(mut p) = self.proc.take() {
            p.kill();
        }
        self.forget();
    }
}

impl Muse {
    /// What was known of a process that is gone, but for who had work in it.
    fn forget(&mut self) {
        self.set_left(self.left());
        self.spoke = false;
        self.proc = None;
        self.ours = None;
        self.running = None;
        self.pending.clear();
        self.settled.clear();
    }
}

#[cfg(test)]
#[path = "../tests/unit/muse.rs"]
mod tests;
