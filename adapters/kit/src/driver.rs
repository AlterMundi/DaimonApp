//! The contract loop shared by every production adapter.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use daimon_core::contract::{
    AdapterConfig, AdapterEvent, CONTRACT_VERSION, Capabilities, ContinuationDecision,
    ControllerOp, ControllerReply, Descriptor, GoalView, IdentityCheck, ProbeResult, RecoveredTurn,
    Request, SteerAck, TurnInput,
};
use daimon_core::files::Root;
use daimon_core::ids::{AttemptId, ConversationId, RequestId, SessionId, TurnId};
use daimon_core::lease::Kept;
use daimon_core::model::{
    ConsultScope, EarlyStop, GoalStatus, InterruptCause, RefusalReason, ResultPart, Spend,
    TurnFile, TurnResult, Visibility,
};
use daimon_core::process::ProcessId;
use serde_json::{Value, json};

use crate::args::{self, Args, Mode};
use crate::files::Picture;
use crate::journal::{JAttempt, JLate, JTurn, Journal};
use crate::words::{Asked, Words};
use crate::{bridge, launch, mcp, render};

mod owner;

const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// After the core went away, what the session writes outside any turn has
/// this long to end; a running turn is kept until it ends (`owner`).
const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// A journal that could not be written is tried again after this, then after
/// twice that, up to the longest wait.
const SAVE_AGAIN: Duration = Duration::from_millis(200);
const SAVE_AGAIN_MAX: Duration = Duration::from_secs(5);
/// How long a harness that outlived its worker may show nothing before the
/// turn it ran is given up (`--option recover-wait-ms`): its end may have
/// come while nobody listened. Once it shows anything its end will too, and
/// only the core's deadline bounds the turn.
const RECOVER_WAIT: Duration = Duration::from_secs(120);
/// How often a turn that works in silence is told to the core as alive
/// (`--option alive-every-ms`): well below any turn deadline.
const ALIVE_EVERY: Duration = Duration::from_secs(30);

/// A message to the adapter loop.
pub enum Msg {
    /// A contract request from the core.
    Request(Request),
    /// The core closed the contract pipe.
    Closed,
    /// A frame from a native process.
    Native {
        /// Its generation.
        generation: u64,
        /// The frame.
        value: Value,
    },
    /// A native process's output closed.
    NativeExit {
        /// Its generation.
        generation: u64,
    },
    /// A helper's request on the bridge socket.
    Bridge {
        /// The request.
        request: Value,
        /// Where its reply goes.
        reply: Sender<Value>,
    },
}

/// How a native turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// It completed; its text came as parts and drafts.
    Completed,
    /// It completed, but the harness stopped the answer before its end (an
    /// output or request limit, a refusal): what it produced is kept as it
    /// is, and this status goes to the core beside it (#1637).
    Incomplete(EarlyStop),
    /// It stopped on the adapter's interrupt.
    Interrupted,
    /// A quota refused it; `worked` when a tool ran or text came first.
    Quota {
        /// Reset time in milliseconds since the epoch, if known.
        reset: Option<u64>,
        /// Work happened before the refusal.
        worked: bool,
    },
    /// The harness refused it as busy.
    Busy,
    /// The harness could not take it.
    Unavailable,
    /// The result is unknown.
    Failed(String),
}

/// What became of a steer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerAnswer {
    /// It joined the running native turn: that turn's end is its end, even
    /// when the end was seen before this answer.
    Joined,
    /// It reached the model as a queued prompt, which brings its own end.
    Queued,
    /// Proven not sent.
    Declined,
}

/// Normalized native events.
#[derive(Debug, Clone)]
pub enum Native {
    /// A prompt reached the model (an echo or a prompt hook), by its text.
    Prompted(String),
    /// The committed prompt reached the model, named by the harness itself
    /// (not matched by its text).
    Echoed,
    /// The committed prompt is proven never to have run: a Stop took it back.
    NeverRan,
    /// The drafts so far were provisional: only the parts are the answer.
    DraftsOver,
    /// The answer to a steer, by its attempt: equal texts are different
    /// messages.
    SteerAck {
        /// The steer.
        attempt: AttemptId,
        /// What became of it.
        answer: SteerAnswer,
    },
    /// A draft of the current answer (the text so far).
    Text(String),
    /// A complete message of the answer.
    Part(String),
    /// A complete message the harness keeps out of its answer (Codex's
    /// commentary).
    Aside(String),
    /// A complete message in a turn that is not proven to be its answer: it
    /// goes to the turn that started this tool, and is kept without one.
    Elsewhere {
        /// The tool whose work wrote it, when known.
        tool: Option<String>,
        /// Text.
        text: String,
    },
    /// The turn made a file for whoever asked (#1555), named by its path in
    /// the workspace and, where it is known, its digest.
    File {
        /// Where it is.
        path: PathBuf,
        /// The name the person sees.
        name: String,
        /// `sha256:` and the hexadecimal digest it must have.
        digest: Option<String>,
    },
    /// The harness holds a tool call until [`Backend::answer_tool`].
    ToolAsk {
        /// The backend's name for it.
        token: String,
        /// The model step that made it, when known.
        step: Option<String>,
    },
    /// A tool started that the harness let nobody refuse.
    Unrefused,
    /// Work happened (a tool ran) with this spend. Every backend reports it:
    /// a turn without it is told to the core as one that ran no tool.
    Work(Spend),
    /// A tool started: until its end, its turn is at work however silent.
    ToolStart(String),
    /// That tool ended.
    ToolEnd(String),
    /// The model or a tool is at work, with nothing to show for it yet.
    Busy,
    /// Background work woke the native session: the tool that started it,
    /// where the harness names it.
    Woken(Option<String>),
    /// The native turn ended.
    Ended(End),
    /// Nothing came of the turn's prompt and a new harness process is to run
    /// it: this is the prompt, given once the session's lock names that
    /// process.
    Again(String),
    /// The native turn is ending and asks whether to continue; answer with
    /// [`Backend::answer_stop`].
    StopHook(String),
    /// The native process went away.
    Gone,
    /// The harness changed its own goal (a model tool): the session's
    /// controller call for it.
    Controller(ControllerOp),
    /// The harness confirmed (`ok`) or refused the native goal state asked
    /// for this core goal revision by [`Backend::goal_sync`] (or left it on
    /// its own: not ok).
    GoalSync {
        /// The core goal revision the answer is for.
        revision: u64,
        /// Confirmed.
        ok: bool,
    },
}

/// What `open` gets.
pub struct OpenReq {
    /// Session.
    pub session: SessionId,
    /// Conversation.
    pub conversation: ConversationId,
    /// Workspace.
    pub workspace: String,
    /// Standing identity.
    pub identity: String,
    /// The native session to resume, if any.
    pub native: Option<String>,
    /// The bridge socket for helpers.
    pub socket: PathBuf,
    /// The MCP helper's command line.
    pub mcp: Vec<String>,
    /// This executable (hook helpers run it with `--hook SOCKET EVENT`).
    pub helper: String,
    /// The native session already holds turns (resume it, do not create it).
    pub started: bool,
    /// The native transcript as the journal names it.
    pub transcript: Option<String>,
    /// For a new session, the id the backend chose in advance (see
    /// [`Backend::new_native_id`]).
    pub fresh: Option<String>,
}

/// A harness's native protocol.
pub trait Backend {
    /// Harness name (informative).
    fn harness(&self) -> &'static str;
    /// The capabilities of a profile, or `None` for an unknown profile.
    fn capabilities(&self, profile: &str) -> Option<Capabilities>;
    /// The profile's harness runs the owner's MCP servers (#1630) and, with
    /// their list, none of its own configuration. A profile that cannot
    /// promise that refuses to start with a list.
    fn takes_mcp_servers(&self, _profile: &str) -> bool {
        false
    }
    /// The standing identity goes into the first prompt (no instruction channel).
    fn identity_in_prompt(&self) -> bool {
        false
    }
    /// Chooses the id of a new native session before it opens, for
    /// harnesses that take the id from the client (the bridge socket is
    /// then stable across workers).
    fn new_native_id(&mut self) -> Option<String> {
        None
    }
    /// Opens or resumes the native session; returns its id.
    fn open(&mut self, kit: &mut Kit, req: &OpenReq) -> Result<String, String>;
    /// What a harness that outlived its worker recorded since this turn was
    /// given to it, and whether that point is proven: otherwise it is read
    /// from the start.
    fn record(&mut self, _turn: &JTurn) -> (Vec<Native>, bool) {
        (Vec::new(), true)
    }
    /// That harness runs with another standing identity than the one `open`
    /// was given.
    fn stale(&self, _identity: &str) -> bool {
        false
    }
    /// The native session is running a turn started before this worker.
    fn busy(&mut self, _kit: &mut Kit) -> bool {
        false
    }
    /// Restarts a native process that went away.
    fn revive(&mut self, kit: &mut Kit) -> Result<(), String>;
    /// Why the last [`Backend::revive`] failed: the turn is refused for it,
    /// until then (milliseconds since the epoch) where that is known.
    fn refusal(&self) -> (RefusalReason, Option<u64>) {
        (RefusalReason::Unavailable, None)
    }
    /// Contract 1.3 (core M4): where the backend has an external writer (a
    /// console a human can type into). With a handover id: make the writer
    /// yield the native session and keep it from writing again until
    /// reclaimed, then return the evidence that none can write now (a quiet
    /// console is not evidence; `None` keeps the conversation on its
    /// engine). With `None`: reclaim (the handover was aborted).
    fn yield_writer(&mut self, _kit: &mut Kit, _handover: Option<&str>) -> Option<String> {
        None
    }
    /// Takes the files of the next prompt, before anything is promised about
    /// it: an error refuses the turn before work.
    fn attach(&mut self, _kit: &mut Kit, _inputs: &[TurnInput]) -> Result<(), String> {
        Ok(())
    }
    /// Whether the model opens a file by its path. Its files are then named in
    /// the text of their message, also in a steer, and not given to `attach`.
    fn opens_files(&self) -> bool {
        false
    }
    /// The pictures of those files, before their prompt or steer is written:
    /// they go with exactly this text, whenever it is written. A new prompt
    /// ends what earlier texts had. An error means that nothing is sent.
    fn show(&mut self, _text: &str, _pictures: Vec<Picture>, _steer: bool) -> Result<(), String> {
        Ok(())
    }
    /// Writes a committed prompt.
    fn submit(&mut self, kit: &mut Kit, text: &str) -> Result<(), String>;
    /// Writes a steer; `Err` means proven not sent.
    fn steer(&mut self, _kit: &mut Kit, _text: &str) -> Result<(), String> {
        Err("no steer".into())
    }
    /// Writes a steer under its attempt, for backends whose answers name it
    /// (see [`Backend::answers_steers`]).
    fn steer_attempt(
        &mut self,
        kit: &mut Kit,
        _attempt: &AttemptId,
        text: &str,
    ) -> Result<(), String> {
        self.steer(kit, text)
    }
    /// The harness answers each steer ([`Native::SteerAck`]): an echo of a
    /// user message then never credits one. Otherwise the echo of its text
    /// is the only answer.
    fn answers_steers(&self) -> bool {
        false
    }
    /// True when the harness reports each turn's result after its stop
    /// hook: the turn then ends there, unless the hook must decide a goal's
    /// continuation first.
    fn result_follows_stop(&self) -> bool {
        false
    }
    /// Asks the native turn to stop.
    fn interrupt(&mut self, kit: &mut Kit);
    /// Translates one native frame.
    fn translate(&mut self, kit: &mut Kit, generation: u64, value: Value) -> Vec<Native>;
    /// A native process's output closed.
    fn exited(&mut self, kit: &mut Kit, generation: u64) -> Vec<Native>;
    /// A hook helper's call (harnesses with command hooks); the backend
    /// replies on `reply`, now or later.
    fn hook(
        &mut self,
        _kit: &mut Kit,
        _event: &str,
        _input: &Value,
        reply: Sender<Value>,
    ) -> Vec<Native> {
        let _ = reply.send(json!({}));
        Vec::new()
    }
    /// Answers a stop hook: continue with `prompt`, or let the turn end.
    fn answer_stop(&mut self, _kit: &mut Kit, _token: &str, _prompt: Option<&str>) {}
    /// Answers a tool call the harness holds ([`Native::ToolAsk`]): refused
    /// with this reason, or allowed.
    fn answer_tool(&mut self, _kit: &mut Kit, _token: &str, _refuse: Option<&str>) {}
    /// How much later than a tool call its message's own text may be seen.
    fn words_lag(&self) -> Duration {
        Duration::ZERO
    }
    /// Moves the session to another workspace; `Ok` once it serves there.
    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String>;
    /// The native history's current position (a transcript line, a count of
    /// user messages): evidence for an attempt must come after it. None when
    /// the history cannot be read now.
    fn anchor(&mut self, _kit: &mut Kit) -> Option<u64> {
        Some(0)
    }
    /// An identifiable native entry the last [`Backend::anchor`] stands
    /// after (Claude Code: the last entry's uuid), where the history has
    /// one. Recovery then places the anchor by this entry, not by the
    /// number it recorded, so a history rewritten in between cannot move an
    /// earlier entry after it.
    fn anchor_id(&mut self, _kit: &mut Kit) -> Option<String> {
        None
    }
    /// True when anchors are placed only by their reference
    /// ([`Backend::anchor_id`]): an attempt recorded without one (an old
    /// journal, a boundary that could not be identified) has no known
    /// position and stays unconfirmed.
    fn anchors_by_reference(&self) -> bool {
        false
    }
    /// The native history and the position now of each anchor reference
    /// (same scale; None when it cannot be verified), from one read.
    fn history_with_anchors(
        &mut self,
        kit: &mut Kit,
        journal: &Journal,
        refs: &[String],
    ) -> (Vec<(u64, String)>, Vec<Option<u64>>) {
        (
            self.history(kit, journal),
            refs.iter().map(|_| None).collect(),
        )
    }
    /// The prompts the native history shows as received, with their
    /// positions (same scale as [`Backend::anchor`]).
    fn history(&mut self, _kit: &mut Kit, _journal: &Journal) -> Vec<(u64, String)> {
        Vec::new()
    }
    /// Ends the native process (orderly).
    fn shutdown(&mut self, kit: &mut Kit);
    /// Kills the native session (a crash of the whole worker).
    fn kill(&mut self, kit: &mut Kit);
    /// The native transcript, once known.
    fn transcript(&self) -> Option<String> {
        None
    }
    /// Mirrors the core's goal into the harness (`goal_sync`).
    /// Mirrors the core goal natively. True when it is in effect now; false
    /// when the harness must confirm it first ([`Native::GoalSync`]).
    fn goal_sync(&mut self, _kit: &mut Kit, _goal: &GoalView) -> bool {
        true
    }
    /// A message of the native session outside any turn is new text, to be
    /// published (#1680). False where it may be old text read again.
    fn late_text(&self) -> bool {
        true
    }
    /// Called about every 100 ms (harnesses observed by polling).
    fn tick(&mut self, _kit: &mut Kit) -> Vec<Native> {
        Vec::new()
    }
    /// The native session is wedged (a turn the core gave up on, or one
    /// that never ended while being recovered): start it again.
    fn reset(&mut self, _kit: &mut Kit) {}
}

/// The runtime the backend works with.
pub struct Kit {
    /// The adapter's configuration.
    pub args: Args,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    backlog: VecDeque<Msg>,
    /// Native processes started and not yet written down (`owner`).
    started: Vec<u32>,
    /// What outlives the worker, and not yet written down; where that is.
    kept: Option<Kept>,
    lease: Option<PathBuf>,
    generation: u64,
    seq: u64,
    /// Harness version.
    pub version: String,
    /// The latest turn answers a person.
    pub from_person: bool,
}

impl Kit {
    /// A sender for helper threads and native readers.
    pub fn sender(&self) -> Sender<Msg> {
        self.tx.clone()
    }

    /// A fresh id with a prefix.
    pub fn next_id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        format!("{prefix}-{}-{}-{nanos}", std::process::id(), self.seq)
    }

    /// Starts the native program with `extra` arguments after the
    /// configured ones, in `cwd`, with exactly the configured environment.
    pub fn spawn(&mut self, extra: &[String], cwd: &Path) -> Result<crate::Proc, String> {
        self.start(extra, cwd, false)
    }

    /// The same, for a program that runs the harness as its own child: the
    /// end of one takes the other, and its tools, with it.
    pub fn spawn_tree(&mut self, extra: &[String], cwd: &Path) -> Result<crate::Proc, String> {
        self.start(extra, cwd, true)
    }

    fn start(&mut self, extra: &[String], cwd: &Path, tree: bool) -> Result<crate::Proc, String> {
        let program = self.args.native.clone().ok_or("no --native program")?;
        let mut argv = self.args.native_args.clone();
        argv.extend_from_slice(extra);
        self.generation += 1;
        crate::Proc::spawn(
            &program,
            &argv,
            &self.args.env,
            cwd,
            &self.args.state_dir.join("native-stderr.log"),
            self.tx.clone(),
            self.generation,
            tree,
        )
        .inspect(|p| self.started.push(p.id()))
        .map_err(|e| format!("cannot start {program} in {}: {e}", cwd.display()))
    }

    /// How long what outlives the worker lives with no owner
    /// (`--option lease-ms`).
    pub(crate) fn term(&self) -> Duration {
        self.args
            .option("lease-ms")
            .and_then(|v| v.parse().ok())
            .map_or(daimon_core::lease::TERM, Duration::from_millis)
    }

    /// This process is to go on without the worker.
    pub fn keep(&mut self, process: ProcessId, purpose: &str) {
        self.kept = Some(Kept {
            process,
            purpose: purpose.into(),
            term_ms: u64::try_from(self.term().as_millis()).unwrap_or(u64::MAX),
        });
    }

    /// The command line that runs `end` when the term of what was kept is over,
    /// or its record is gone; it ends with its parent.
    pub fn guard(&self, end: &[&str]) -> Option<Vec<String>> {
        let exe = std::env::current_exe().ok()?.display().to_string();
        let lease = self.lease.as_ref()?.display().to_string();
        let term = self.term().as_millis().to_string();
        let guard = [exe, "--lease".into(), lease, term].into_iter();
        Some(guard.chain(end.iter().map(ToString::to_string)).collect())
    }

    /// Emits a contract event.
    pub fn emit(event: &AdapterEvent) {
        use std::io::Write as _;
        if let Ok(line) = serde_json::to_string(event) {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }

    fn recv(&mut self, timeout: Duration) -> Option<Msg> {
        if let Some(m) = self.backlog.pop_front() {
            return Some(m);
        }
        match self.rx.recv_timeout(timeout) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Msg::Closed),
        }
    }

    /// Waits for a message `pick` accepts; other messages keep their order.
    pub fn wait_msg(
        &mut self,
        timeout: Duration,
        mut pick: impl FnMut(&Msg) -> bool,
    ) -> Option<Msg> {
        let deadline = Instant::now() + timeout;
        let mut kept: VecDeque<Msg> = VecDeque::new();
        let mut found = None;
        for m in std::mem::take(&mut self.backlog) {
            if found.is_none() && pick(&m) {
                found = Some(m);
            } else {
                kept.push_back(m);
            }
        }
        while found.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match self.rx.recv_timeout(left) {
                Ok(m) if pick(&m) => found = Some(m),
                Ok(m) => kept.push_back(m),
                Err(_) => break,
            }
        }
        self.backlog = kept;
        found
    }

    /// Waits for a native frame of `generation` that `pick` accepts; other
    /// messages keep their order for the main loop. `None` on timeout or
    /// when the process ends (its end stays queued).
    pub fn wait_for(
        &mut self,
        generation: u64,
        timeout: Duration,
        mut pick: impl FnMut(&Value) -> bool,
    ) -> Option<Value> {
        let got = self.wait_msg(timeout, |m| match m {
            Msg::Native {
                generation: g,
                value,
            } => *g == generation && pick(value),
            Msg::NativeExit { generation: g } => *g == generation,
            _ => false,
        });
        match got {
            Some(Msg::Native { value, .. }) => Some(value),
            Some(exit) => {
                self.backlog.push_front(exit);
                None
            }
            None => None,
        }
    }

    /// A JSON-RPC request to a native process: `Ok(result)` or `Err(error)`.
    pub fn rpc(
        &mut self,
        proc: &mut crate::Proc,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Value, Value> {
        self.seq += 1;
        let id = self.seq;
        if !proc.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })) {
            return Err(json!({ "message": "the native process does not read" }));
        }
        let generation = proc.generation;
        match self.wait_for(generation, timeout, |v| {
            v.get("id").and_then(Value::as_u64) == Some(id) && v.get("method").is_none()
        }) {
            Some(v) if v.get("error").is_some() => Err(v["error"].clone()),
            Some(v) => Ok(v["result"].clone()),
            None => Err(json!({ "message": format!("no answer to {method}") })),
        }
    }

    /// The harness version, asked of the executable once per executable
    /// and configuration (cross-check a6): a worker start reuses the answer
    /// while the executable file (device, inode, size, modification time),
    /// its version arguments (and the files they name) and its environment
    /// are the same. The key holds a hash of the environment, never its
    /// values. Measured on ITACA: `claude --version` 10 ms, `codex
    /// --version` 30 ms, so the gain is that much per worker start.
    fn run_version(&self) -> String {
        let Some(program) = &self.args.native else {
            return "unknown".into();
        };
        let cache = self.args.state_dir.join("version-cache.json");
        let key = version_key(program, &self.args.version_args, &self.args.env);
        let mut known: std::collections::BTreeMap<String, String> = std::fs::read(&cache)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Some(v) = key.as_ref().and_then(|k| known.get(k)) {
            return v.clone();
        }
        let version = self.ask_version(program);
        if let Some(k) = key.filter(|_| version != "unknown") {
            known.insert(k, version.clone());
            // Bounded: only the latest few executables are remembered.
            while known.len() > 16 {
                let Some(first) = known.keys().next().cloned() else {
                    break;
                };
                known.remove(&first);
            }
            let tmp = cache.with_extension("tmp");
            if serde_json::to_vec(&known)
                .ok()
                .is_some_and(|b| std::fs::write(&tmp, b).is_ok())
            {
                let _ = std::fs::rename(&tmp, &cache);
            }
        }
        version
    }

    fn ask_version(&self, program: &str) -> String {
        Command::new(program)
            .args(&self.args.version_args)
            .env_clear()
            .envs(self.args.env.iter().map(|(k, v)| (k, v)))
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "unknown".into())
    }
}

pub(crate) struct Active {
    pub(crate) id: TurnId,
    inputs: Vec<TurnInput>,
    prompt: String,
    committed: bool,
    echoed: bool,
    accepted: bool,
    steers: Vec<TurnInput>,
    /// The native turn completed while steers were unanswered.
    ended: bool,
    /// Its stop hook, which came before those answers.
    stop: Option<String>,
    parts: Vec<String>,
    /// With what is told of each where the turn does not complete.
    files: Vec<(String, TurnFile)>,
    draft: String,
    worked: bool,
    spend: Spend,
    progress_at: Option<Instant>,
    progress_pending: bool,
    pub(crate) recovering: bool,
    continuation: bool,
    stopped_early: Option<EarlyStop>,
    pub(crate) words: Words,
}

impl Active {
    fn new(id: TurnId, continuation: bool) -> Self {
        Self {
            id,
            inputs: Vec::new(),
            prompt: String::new(),
            committed: continuation,
            echoed: continuation,
            accepted: continuation,
            steers: Vec::new(),
            ended: false,
            stop: None,
            parts: Vec::new(),
            files: Vec::new(),
            draft: String::new(),
            worked: false,
            spend: Spend {
                tokens: 0,
                seconds: 0,
            },
            progress_at: None,
            progress_pending: false,
            recovering: false,
            continuation,
            stopped_early: None,
            words: Words::default(),
        }
    }

    /// What it had written when it was stopped: the complete messages and
    /// the unfinished one (a draft may repeat the message it continues).
    fn written(&self) -> Vec<ResultPart> {
        let last = self.parts.last().map_or("", String::as_str);
        let rest = self.draft.strip_prefix(last).unwrap_or(&self.draft);
        result_parts(
            self.parts
                .iter()
                .map(String::as_str)
                .chain((!rest.trim().is_empty()).then_some(rest)),
        )
    }
}

/// The first or the last prompt with this text.
fn prompt_at(events: &[Native], text: &str, first: bool) -> Option<usize> {
    let this = |e: &Native| matches!(e, Native::Prompted(p) if render::norm(p).contains(text));
    if first {
        events.iter().position(this)
    } else {
        events.iter().rposition(this)
    }
}

fn result_parts<'a>(texts: impl Iterator<Item = &'a str>) -> Vec<ResultPart> {
    texts
        .map(|text| ResultPart {
            text: text.to_string(),
            audience: None,
        })
        .collect()
}

pub(crate) struct Driver<B: Backend> {
    pub(crate) b: B,
    pub(crate) kit: Kit,
    pub(crate) caps: Capabilities,
    journal: Journal,
    jpath: Option<PathBuf>,
    lock: Option<owner::Lock>,
    session: Option<SessionId>,
    /// The turns a session that did not open was to recover.
    unsettled: Vec<TurnId>,
    identity: String,
    config: AdapterConfig,
    /// The directories of the turn's files, held since the session opened.
    workspace: Option<Root>,
    output_root: Option<Root>,
    goal: GoalView,
    rev_seen: u64,
    active_seen: bool,
    /// A goal revision the harness has not confirmed yet, and when to ask
    /// again: no `goal_synced` and no continuation until it confirms.
    sync_pending: Option<(u64, Option<Instant>)>,
    pub(crate) turn: Option<Active>,
    /// Tool calls the harness holds (#1687).
    pub(crate) asked: Vec<Asked>,
    calls: HashMap<RequestId, Sender<Value>>,
    hook: Option<(String, RequestId)>,
    /// A stop hook whose question to the core waits (test faults only).
    asking: Option<(String, Instant)>,
    pub(crate) closing: Option<Instant>,
    /// When the harness, asked to stop the turn, is ended instead.
    stop_by: Option<Instant>,
    /// The last sign of the turn, or of a core that waits for it.
    sign_at: Instant,
    /// When the term of what outlives this worker began.
    renewed: Instant,
    /// The harness showed something since `follow` began.
    shown: bool,
    /// Where the record of a harness that outlived its worker is read again:
    /// the prompt that what is wanted of it comes after, until it is seen. It
    /// is the first one with its text where the record is read from a proven
    /// point, else the last.
    sought: Option<(String, bool)>,
    /// The prompts after that one that are known: the turn's corrections, and
    /// what a person typed and the core was told of.
    known: Vec<String>,
    /// The journal could not be written: when to try again, and the wait
    /// after that.
    unsaved: Option<(Instant, Duration)>,
    /// Tools the harness runs now, and whether it showed other activity
    /// since the core was last told (`alive`).
    tools: HashSet<String>,
    busy: bool,
    alive_at: Instant,
    /// The turn that started each tool, for the work it leaves behind.
    started_by: HashMap<String, TurnId>,
    /// The native session works outside any turn (its own background work
    /// woke it), and what it writes there.
    outside: bool,
    outside_draft: String,
    /// The turn behind each wake since the last native result outside a turn
    /// (None: not known).
    woken: Vec<Option<TurnId>>,
    /// The turn ended before the native result it is due (at its last message
    /// or its stop hook).
    result_due: bool,
}

/// Runs an adapter (or one of its helpers) with this backend; returns the
/// process exit status.
pub fn main_with<B: Backend>(backend: B) -> i32 {
    let cli: Vec<String> = std::env::args().skip(1).collect();
    match args::parse(&cli) {
        Ok(Mode::Mcp {
            socket,
            placeholders,
        }) => mcp::main(&socket, &placeholders),
        Ok(Mode::McpExec {
            command,
            env,
            secrets,
            tools,
        }) => launch::main(&command, &env, &secrets, &tools),
        Ok(Mode::Hook { socket, event }) => bridge::hook_main(&socket, &event),
        Ok(Mode::Supervise(program)) => crate::child::supervise(&program),
        Ok(Mode::Lease { file, term, end }) => guard(&file, term, &end),
        Ok(Mode::Adapter(args))
            if args.servers.is_some() && !backend.takes_mcp_servers(&args.profile) =>
        {
            eprintln!(
                "profile {} takes no MCP server list: its harness is not proven to start only the listed servers",
                args.profile
            );
            2
        }
        Ok(Mode::Adapter(args)) if args.check => 0,
        Ok(Mode::Adapter(args)) => run(backend, args),
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

/// Ends what outlived its worker, once its term is over.
fn guard(file: &Path, term: Duration, end: &[String]) -> i32 {
    let parent = std::os::unix::process::parent_id();
    let over =
        daimon_core::lease::expire(file, term, || std::os::unix::process::parent_id() == parent);
    if over && let Some((program, args)) = end.split_first() {
        let _ = Command::new(program).args(args).status();
    }
    0
}

fn run<B: Backend>(b: B, args: Args) -> i32 {
    let Some(caps) = b.capabilities(&args.profile) else {
        eprintln!("unknown profile {}", args.profile);
        return 2;
    };
    let _ = std::fs::create_dir_all(&args.state_dir);
    let (tx, rx) = mpsc::channel();
    let mut kit = Kit {
        args,
        tx: tx.clone(),
        rx,
        backlog: VecDeque::new(),
        started: Vec::new(),
        kept: None,
        lease: None,
        generation: 0,
        seq: 0,
        version: String::new(),
        from_person: false,
    };
    kit.version = kit.run_version();
    Kit::emit(&AdapterEvent::Descriptor {
        descriptor: Descriptor {
            contract: CONTRACT_VERSION,
            harness: kit
                .args
                .harness
                .clone()
                .unwrap_or_else(|| b.harness().into()),
            version: kit.version.clone(),
            profile: kit.args.profile.clone(),
            capabilities: caps.clone(),
        },
    });
    std::thread::spawn(move || {
        use std::io::BufRead as _;
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str(&line) {
                Ok(r) => {
                    if tx.send(Msg::Request(r)).is_err() {
                        return;
                    }
                }
                Err(e) => eprintln!("malformed request: {e}"),
            }
        }
        let _ = tx.send(Msg::Closed);
    });
    let mut d = Driver {
        b,
        kit,
        caps,
        journal: Journal::default(),
        jpath: None,
        lock: None,
        session: None,
        unsettled: Vec::new(),
        identity: String::new(),
        config: AdapterConfig::default(),
        workspace: None,
        output_root: None,
        goal: GoalView {
            objective: String::new(),
            revision: 0,
            status: None,
        },
        rev_seen: 0,
        active_seen: false,
        sync_pending: None,
        turn: None,
        asked: Vec::new(),
        calls: HashMap::new(),
        hook: None,
        asking: None,
        closing: None,
        stop_by: None,
        sign_at: Instant::now(),
        renewed: Instant::now(),
        shown: false,
        sought: None,
        known: Vec::new(),
        unsaved: None,
        tools: HashSet::new(),
        busy: false,
        alive_at: Instant::now(),
        started_by: HashMap::new(),
        outside: false,
        outside_draft: String::new(),
        woken: Vec::new(),
        result_due: false,
    };
    d.run()
}

/// Credits unacknowledged attempts from the native history. An entry counts
/// only after the attempt's anchor (an unknown anchor never counts). A steer
/// needs an entry with exactly its text, and is credited only when the
/// entries after its anchor are enough for every attempt that could claim
/// them: identical attempts sent later, attempts with an unknown anchor, and
/// earlier identical attempts with no entry before this anchor (confirmed or
/// not). Anything ambiguous stays unconfirmed, for reconciliation. A
/// submitted prompt carries all of its turn's inputs; it is used once for
/// that turn.
pub fn credit(
    history: &[(u64, String)],
    used: &mut [bool],
    claims: &[(String, Option<u64>, AttemptId)],
    attempts: &mut [JAttempt],
) {
    let mut turn_prompt = None;
    for a in attempts.iter_mut().filter(|a| a.ack.is_none()) {
        let Some(k) = a.anchor else { continue };
        let want = render::norm(&a.text);
        let same = |t: &str| render::norm(t) == want;
        if a.steer {
            let after: Vec<usize> = history
                .iter()
                .enumerate()
                .filter(|(_, (pos, t))| *pos >= k && same(t))
                .map(|(i, _)| i)
                .collect();
            let others = claims
                .iter()
                .filter(|(t, _, id)| *id != a.attempt && *t == want);
            let later = others
                .clone()
                .filter(|(_, an, _)| an.is_none_or(|x| x >= k))
                .count();
            // An earlier identical attempt is accounted for only by its own
            // entry: one after its own anchor and before this one's, each
            // entry serving one attempt (oldest first). The rest may own an
            // entry after this anchor.
            let mut earlier: Vec<u64> = others
                .filter_map(|(_, an, _)| *an)
                .filter(|x| *x < k)
                .collect();
            earlier.sort_unstable();
            let mut taken = vec![false; history.len()];
            let mut unaccounted = 0;
            for b in earlier {
                let own = history
                    .iter()
                    .enumerate()
                    .position(|(i, (pos, t))| !taken[i] && *pos >= b && *pos < k && same(t));
                match own {
                    Some(i) => taken[i] = true,
                    None => unaccounted += 1,
                }
            }
            let claimants = 1 + later + unaccounted;
            let free = after.iter().find(|&&i| !used[i]);
            if after.len() >= claimants
                && let Some(&i) = free
            {
                used[i] = true;
                a.ack = Some(SteerAck::Incorporated);
            }
            continue;
        }
        let hit = history.iter().enumerate().position(|(i, (pos, text))| {
            *pos >= k && (turn_prompt == Some(i) || !used[i]) && render::norm(text).contains(&want)
        });
        if let Some(i) = hit {
            used[i] = true;
            turn_prompt = Some(i);
            a.ack = Some(SteerAck::Incorporated);
        }
    }
}

/// The answer to a controller call nobody will answer.
fn core_away() -> Value {
    json!({ "ok": false, "text": "the core is restarting and did not answer: it may or may not have done this; check, or ask again later" })
}

fn emit_late(late: &JLate) {
    Kit::emit(&AdapterEvent::LateText {
        id: late.id.clone(),
        turn: late.turn.clone(),
        text: late.text.clone(),
    });
}

/// The version cache's key for an executable and its configuration: None
/// when the executable cannot be identified (then the version is asked).
fn version_key(program: &str, args: &[String], env: &[(String, String)]) -> Option<String> {
    use std::hash::{Hash as _, Hasher as _};
    use std::os::unix::fs::MetadataExt as _;
    let path = if program.contains('/') {
        PathBuf::from(program)
    } else {
        let search = env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.as_str())?;
        std::env::split_paths(search)
            .map(|d| d.join(program))
            .find(|p| p.is_file())?
    };
    let path = std::fs::canonicalize(path).ok()?;
    let m = std::fs::metadata(&path).ok()?;
    let mut h = std::hash::DefaultHasher::new();
    args.hash(&mut h);
    env.hash(&mut h);
    // A path the version command is given is part of its configuration:
    // its identity is in the key too (a changed file asks again).
    for a in args {
        if let Ok(am) = std::fs::metadata(a) {
            (am.dev(), am.ino(), am.len(), am.mtime(), am.mtime_nsec()).hash(&mut h);
        }
    }
    Some(format!(
        "{}|{}:{}:{}:{}.{}|{:016x}",
        path.display(),
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        h.finish()
    ))
}

fn directive(inputs: &[TurnInput], name: &str) -> Option<String> {
    inputs
        .iter()
        .find(|i| {
            i.text.split("[fixture:").skip(1).any(|d| {
                d.split(']')
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .any(|k| k.split('=').next().map(str::trim) == Some(name))
            })
        })
        .map(|i| format!("{name}@{}", i.original.0))
}

/// The value of the suite's `hook_delay` directive, in milliseconds.
fn hook_delay(inputs: &[TurnInput]) -> Option<Duration> {
    inputs
        .iter()
        .flat_map(|i| i.text.split("[fixture:").skip(1))
        .filter_map(|d| d.split(']').next())
        .flat_map(|d| d.split(','))
        .find_map(|k| k.trim().strip_prefix("hook_delay=")?.parse().ok())
        .map(Duration::from_millis)
}

impl<B: Backend> Driver<B> {
    fn run(&mut self) -> i32 {
        loop {
            if let Some(status) = self.over() {
                return status;
            }
            let message = self.kit.recv(Duration::from_millis(100));
            self.step(message);
        }
    }

    /// Takes one message, if any, and does what is due.
    fn step(&mut self, message: Option<Msg>) {
        self.renew();
        match message {
            Some(Msg::Request(r)) => self.request(r),
            Some(Msg::Closed) if self.closing.is_none() => self.on_closed(),
            Some(Msg::Native { generation, value }) => {
                self.trace(&value);
                let events = self.b.translate(&mut self.kit, generation, value);
                self.natives(events);
            }
            Some(Msg::NativeExit { generation }) => {
                let events = self.b.exited(&mut self.kit, generation);
                self.natives(events);
            }
            Some(Msg::Bridge { request, reply }) => self.bridge(&request, reply),
            Some(Msg::Closed) | None => {}
        }
        if let Some((token, _)) = self.asking.take_if(|(_, at)| Instant::now() >= *at) {
            self.ask_to_continue(token);
        }
        let ticked = self.b.tick(&mut self.kit);
        self.natives(ticked);
        self.answer_tools();
        self.words_due();
        if let Some((_, Some(at))) = self.sync_pending
            && Instant::now() >= at
        {
            // Ask the harness again for the goal state it refused.
            let goal = self.goal.clone();
            self.sync_pending = Some((goal.revision, None));
            if self.b.goal_sync(&mut self.kit, &goal) {
                self.goal_confirmed();
            }
        }
        self.flush_progress(false);
        self.alive(None);
    }

    /// Tells the core that a silent turn is at work, or waits for the native
    /// session's own: a tool runs, or the harness showed activity since the
    /// last time. A harness that shows neither is left to the core's deadline.
    /// `kept`: the turn another worker still owns.
    fn alive(&mut self, kept: Option<&TurnId>) {
        let every = self
            .kit
            .args
            .option("alive-every-ms")
            .and_then(|v| v.parse().ok())
            .map_or(ALIVE_EVERY, Duration::from_millis);
        if (self.busy || !self.tools.is_empty())
            && self.alive_at.elapsed() >= every
            && let Some(turn) = kept.or(self.turn.as_ref().filter(|a| a.committed).map(|a| &a.id))
        {
            let turn = turn.clone();
            self.busy = false;
            self.alive_at = Instant::now();
            Kit::emit(&AdapterEvent::Work {
                turn,
                spend: Spend::default(),
            });
        }
    }

    /// With `--option trace=1`, native frames are kept in
    /// `native-trace.jsonl` (diagnosis of a real harness).
    fn trace(&self, value: &Value) {
        use std::io::Write as _;
        if self.kit.args.option("trace") == Some("1")
            && let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.kit.args.state_dir.join("native-trace.jsonl"))
        {
            let _ = writeln!(f, "{value}");
        }
    }

    /// Persists the journal; false when it could not be written. It is then
    /// tried again (`over`), and a worker whose core is gone stays for it.
    fn save(&mut self) -> bool {
        if let Some(t) = self.b.transcript() {
            self.journal.transcript = Some(t);
        }
        let recorded = self.record_natives();
        let Some(p) = &self.jpath else { return true };
        match (recorded.and_then(|()| self.journal.save(p)), self.unsaved) {
            (Ok(()), failed) => {
                if failed.is_some() {
                    eprintln!("journal: written again");
                }
                self.unsaved = None;
            }
            (Err(e), failed) => {
                if failed.is_none() {
                    eprintln!("journal: {e}; trying again");
                }
                let wait = failed.map_or(SAVE_AGAIN, |(_, wait)| wait);
                self.unsaved = Some((Instant::now() + wait, (wait * 2).min(SAVE_AGAIN_MAX)));
            }
        }
        self.unsaved.is_none()
    }

    fn on_closed(&mut self) {
        self.closing = Some(Instant::now());
        // Nobody answers the harness any more: what it holds is let go.
        let asking = self.asking.take().map(|(token, _)| token);
        let hook = self.hook.take().map(|(token, _)| token);
        for token in asking.into_iter().chain(hook) {
            self.b.answer_stop(&mut self.kit, &token, None);
        }
        self.answer_tools();
        for (_, waiting) in self.calls.drain() {
            let _ = waiting.send(core_away());
        }
        self.sign_at = Instant::now();
        if let Some(a) = self.turn.as_mut().filter(|a| a.ended) {
            // Only the answers to its steers were missing.
            a.steers.clear();
            match a.stop.take() {
                Some(token) => self.stop_hook(token),
                None => self.ended(&End::Completed),
            }
        }
        if self.turn.as_ref().is_some_and(|a| a.committed) {
            self.journal.busy = self.turn.as_ref().map(|a| a.id.clone());
            self.save();
        }
    }

    /// Leaves in order, once the journal holds everything.
    fn finish_close(&mut self) -> Option<i32> {
        // What the session was still writing outside any turn is kept.
        self.outside_over();
        if !self.save() {
            return None;
        }
        self.b.shutdown(&mut self.kit);
        drop(self.lock.take());
        Some(0)
    }

    fn request(&mut self, r: Request) {
        match r {
            Request::Open {
                session,
                conversation,
                workspace,
                identity,
                native_session,
                seed,
                config,
                recovering,
            } => self.open(
                OpenReq {
                    session,
                    conversation,
                    workspace,
                    identity,
                    native: native_session,
                    socket: PathBuf::new(),
                    mcp: Vec::new(),
                    helper: String::new(),
                    started: false,
                    transcript: None,
                    fresh: None,
                },
                seed,
                *config,
                &recovering,
            ),
            Request::Prepare { turn, inputs } => self.prepare(turn, inputs),
            Request::Commit { turn } => self.commit(&turn),
            Request::Steer { turn, input } => self.steer(&turn, input),
            Request::Interrupt { turn } => {
                if self
                    .turn
                    .as_ref()
                    .is_some_and(|a| a.id == turn && a.committed)
                {
                    self.stop_turn();
                } else {
                    self.settle_unopened(turn);
                }
            }
            Request::GoalSync { goal } => {
                let revision = goal.revision;
                let now = self.b.goal_sync(&mut self.kit, &goal);
                self.goal = goal;
                if now {
                    self.sync_pending = None;
                    Kit::emit(&AdapterEvent::GoalSynced { revision });
                } else {
                    self.sync_pending = Some((revision, None));
                }
            }
            Request::Relocate { workspace } => match self.b.relocate(&mut self.kit, &workspace) {
                Ok(()) => {
                    self.journal.workspace.clone_from(&workspace);
                    self.workspace = Root::of(Path::new(&workspace)).ok();
                    self.save();
                    Kit::emit(&AdapterEvent::Relocated { workspace });
                }
                Err(reason) if reason == "silent" => {}
                Err(reason) => Kit::emit(&AdapterEvent::RelocateFailed {
                    reason,
                    workspace: Some(workspace),
                }),
            },
            Request::Probe => Kit::emit(&AdapterEvent::Probed {
                result: ProbeResult {
                    healthy: self.kit.version != "unknown",
                    version: self.kit.version.clone(),
                    identity: IdentityCheck::Attestation {
                        identity: self.identity.clone(),
                    },
                    quota: None,
                    // Read-only: a health probe never changes who can write.
                    writer_yielded: None,
                },
            }),
            Request::YieldWriter { handover } => {
                let evidence = self.b.yield_writer(&mut self.kit, handover.as_deref());
                Kit::emit(&AdapterEvent::WriterYielded { handover, evidence });
            }
            Request::Continuation { request, decision } => self.continuation(&request, decision),
            Request::Controller { call, reply } => {
                if let ControllerReply::Ok { goal: Some(g), .. } = &reply {
                    self.goal = g.clone();
                }
                if let Some(tx) = self.calls.remove(&call) {
                    let (ok, text) = match &reply {
                        ControllerReply::Ok { .. } => {
                            (true, serde_json::to_string(&reply).unwrap_or_default())
                        }
                        ControllerReply::Refused { reason } => {
                            (false, format!("refused: {reason:?}"))
                        }
                    };
                    let _ = tx.send(json!({ "ok": ok, "text": text }));
                }
            }
        }
    }

    fn open(
        &mut self,
        mut req: OpenReq,
        seed: Option<String>,
        config: AdapterConfig,
        recovering: &[TurnId],
    ) {
        let state = self.kit.args.state_dir.clone();
        if req.native.is_none() {
            req.fresh = self.b.new_native_id();
        }
        let key = req
            .native
            .clone()
            .or_else(|| req.fresh.clone())
            .unwrap_or_else(|| req.session.0.clone());
        self.session = Some(req.session.clone());
        self.unsettled = recovering.to_vec();
        // Exclusivity first: a second worker of the same native session waits
        // here, and only then takes over the socket the hooks reach.
        if let Some(n) = req.native.clone().or_else(|| req.fresh.clone()) {
            match self.take_lock(&n, &req, recovering) {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => {
                    Kit::emit(&AdapterEvent::OpenFailed {
                        reason: format!("lock: {e}"),
                    });
                    return;
                }
            }
        }
        req.socket = bridge::socket_path(&state, &key);
        if let Err(e) =
            bridge::serve(&req.socket, self.kit.sender()).and_then(|()| self.reachable(&req.socket))
        {
            Kit::emit(&AdapterEvent::OpenFailed {
                reason: format!("bridge: {e}"),
            });
            return;
        }
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        req.helper.clone_from(&exe);
        req.mcp = vec![exe, "--mcp".into(), req.socket.display().to_string()];
        for (k, v) in &config.placeholders {
            req.mcp.push("--placeholder".into());
            req.mcp.push(format!("{k}={v}"));
        }
        if let Some(n) = &req.native
            && let Some(j) = Journal::load(&Journal::path(&state, n))
        {
            self.journal = j;
        }
        req.started = !self.journal.turns.is_empty();
        req.transcript.clone_from(&self.journal.transcript);
        self.identity.clone_from(&req.identity);
        if self.kit.args.test_faults
            && let Ok(other) = std::fs::read_to_string(state.join("identity-override"))
        {
            // The suite's seam for a worker serving as another identity.
            self.identity = other.trim().to_string();
        }
        self.workspace = Root::of(Path::new(&req.workspace)).ok();
        let outputs = config.outputs.as_ref().and_then(|o| Path::new(o).parent());
        self.output_root = outputs.and_then(|dir| Root::made(dir).ok());
        self.config = config;
        req.identity = self.standing();
        let native = match self.b.open(&mut self.kit, &req) {
            Ok(n) => n,
            Err(reason) => {
                Kit::emit(&AdapterEvent::OpenFailed { reason });
                return;
            }
        };
        if req.native.is_none() {
            if self.lock.is_none() {
                let own = self.take_lock(&native, &req, &[]);
                match own.and_then(|own| self.reachable(&req.socket).map(|()| own)) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(e) => {
                        Kit::emit(&AdapterEvent::OpenFailed {
                            reason: format!("lock: {e}"),
                        });
                        return;
                    }
                }
            }
            self.journal = Journal {
                native: native.clone(),
                workspace: req.workspace.clone(),
                seed_pending: seed,
                ..Journal::default()
            };
        }
        // Not only with the journal: a turn may be followed first.
        if let Err(e) = self.record_natives() {
            eprintln!("lock: {e}");
        }
        self.journal.workspace.clone_from(&req.workspace);
        self.jpath = Some(Journal::path(&state, &native));
        let Some(recovered) = self.recover(recovering) else {
            return; // The core left: this worker keeps the turn it follows.
        };
        self.unsettled.clear();
        self.save();
        Kit::emit(&AdapterEvent::Opened {
            native_session: native,
            identity: IdentityCheck::Attestation {
                identity: self.identity.clone(),
            },
            recovered,
        });
        self.journal.late.iter().for_each(emit_late);
    }

    /// What the harness is told it is: its owner's words, or else its name.
    fn standing(&self) -> String {
        let text = self.config.standing_identity.as_ref();
        text.unwrap_or(&self.identity).clone()
    }

    /// Follows a turn that its harness still runs, whose worker died: to its
    /// end, a Stop, or `RECOVER_WAIT` with no sign of it. False when the core
    /// left first (#1667).
    fn follow(&mut self, id: &TurnId) -> bool {
        let mut a = Active::new(id.clone(), false);
        a.committed = true;
        a.recovering = true;
        self.turn = Some(a);
        self.read_again(id);
        let wait = self
            .kit
            .args
            .option("recover-wait-ms")
            .and_then(|v| v.parse().ok())
            .map_or(RECOVER_WAIT, Duration::from_millis);
        let until = Instant::now() + wait;
        let mut kept = VecDeque::new();
        while self.turn.is_some()
            && (self.shown || !self.tools.is_empty() || Instant::now() < until)
            && self.stop_by.is_none_or(|at| Instant::now() < at)
        {
            match self.kit.recv(Duration::from_millis(100)) {
                // A Stop of this turn, and the reply a call of it waits for.
                Some(Msg::Request(r @ Request::Controller { .. })) => self.request(r),
                Some(Msg::Request(Request::Interrupt { turn })) if turn == *id => {
                    self.request(Request::Interrupt { turn });
                }
                // The rest is for the open session.
                Some(Msg::Request(r)) => kept.push_back(Msg::Request(r)),
                message => self.step(message),
            }
            if self.closing.is_some() {
                return false;
            }
        }
        self.kit.backlog.append(&mut kept);
        self.stop_by = None;
        if self.turn.take().is_some() {
            // The native turn never ended: the session is wedged.
            self.b.reset(&mut self.kit);
        }
        true
    }

    /// Reads what a harness that outlived its worker recorded since this turn
    /// was given to it. True when nothing runs in it by that record.
    fn read_again(&mut self, id: &TurnId) -> bool {
        let Some(turn) = self.journal.turn(id).cloned() else {
            return false;
        };
        let prompt = turn.attempts.iter().find(|a| !a.steer);
        let prompt = prompt.map_or_else(|| render::continuation(""), |a| a.text.clone());
        let steers = turn.attempts.iter();
        let steers = steers.filter(|a| a.steer && a.ack != Some(SteerAck::Declined));
        self.known = steers.map(|a| render::norm(&a.text)).collect();
        self.known.extend(self.journal.typed.iter().cloned());
        let (events, proven) = self.b.record(&turn);
        let prompt = render::norm(&prompt);
        let found = prompt_at(&events, &prompt, proven);
        self.sought = Some((prompt, proven));
        let mut started = false;
        for e in &events {
            match e {
                Native::Prompted(_) => started = true,
                Native::Ended(_) => started = false,
                _ => {}
            }
        }
        if proven || found.is_some() {
            self.natives(events);
        }
        // What was there before is no sign of what it does now.
        self.shown = false;
        !started && self.tools.is_empty()
    }

    /// Late evidence for the turns the core is recovering: a turn the
    /// native session still runs is followed, then the journal and the native
    /// history are read. None when the core left meanwhile.
    fn recover(&mut self, recovering: &[TurnId]) -> Option<Vec<RecoveredTurn>> {
        let busy = self.journal.busy.take();
        if let Some(id) = busy.clone().filter(|id| recovering.contains(id))
            && self
                .journal
                .turns
                .iter()
                .any(|t| t.turn == id && t.outcome.is_none())
            && self.b.busy(&mut self.kit)
        {
            if !self.follow(&id) {
                return None;
            }
        } else if self
            .journal
            .turns
            .iter()
            .any(|t| Some(&t.turn) == busy.as_ref() && t.outcome.is_none())
            || (self.journal.turns.last().is_some_and(JTurn::unproven)
                && self.b.busy(&mut self.kit))
        {
            // A turn the core no longer waits for may still hold the native session.
            self.b.reset(&mut self.kit);
        } else if let Some(last) = self.journal.turns.last().map(|t| t.turn.clone())
            && self.b.busy(&mut self.kit)
        {
            let idle = self.read_again(&last);
            self.sought = None;
            if idle && self.b.stale(&self.standing()) {
                self.b.reset(&mut self.kit);
            }
        }
        let journal = self.journal.clone();
        // The history and every anchor reference from one read: anchors
        // with a reference are placed by it (unknown if it cannot be
        // verified); the recorded numbers are kept as they were.
        let refs: Vec<String> = self
            .journal
            .turns
            .iter()
            .flat_map(|t| &t.attempts)
            .filter_map(|a| a.anchor_id.clone())
            .collect();
        let (history, placed) = self.b.history_with_anchors(&mut self.kit, &journal, &refs);
        let by_reference = self.b.anchors_by_reference();
        let resolved: HashMap<String, Option<u64>> = refs.into_iter().zip(placed).collect();
        let anchor_of = |a: &JAttempt| match &a.anchor_id {
            Some(r) => resolved.get(r).copied().flatten(),
            None if by_reference => None,
            None => a.anchor,
        };
        let mut used = vec![false; history.len()];
        let claims: Vec<(String, Option<u64>, AttemptId)> = self
            .journal
            .turns
            .iter()
            .flat_map(|t| {
                // A prompt of one input is a native entry with that text too.
                let single = t.attempts.iter().filter(|a| !a.steer).count() == 1;
                t.attempts.iter().filter(move |a| a.steer || single)
            })
            .filter(|a| a.ack != Some(SteerAck::Declined))
            .map(|a| (render::norm(&a.text), anchor_of(a), a.attempt.clone()))
            .collect();
        let mut out = Vec::new();
        for t in &mut self.journal.turns {
            if !(recovering.contains(&t.turn) || t.unreported) {
                continue;
            }
            let recorded: Vec<Option<u64>> = t.attempts.iter().map(|a| a.anchor).collect();
            for a in &mut t.attempts {
                a.anchor = anchor_of(a);
            }
            credit(&history, &mut used, &claims, &mut t.attempts);
            for (a, at) in t.attempts.iter_mut().zip(recorded) {
                a.anchor = at;
            }
            t.unreported = false;
            out.push(Journal::evidence(t));
        }
        for id in recovering {
            if !out.iter().any(|r| &r.turn == id) {
                out.push(RecoveredTurn {
                    turn: id.clone(),
                    attempts: Vec::new(),
                    outcome: None,
                    stopped_early: None,
                });
            }
        }
        Some(out)
    }

    /// New input lifts the brake (#1636); the journal is saved with the turn.
    fn new_input(&mut self) {
        self.journal.repeats = 0;
        self.journal.last_answer = None;
        self.journal.braked = None;
    }

    fn prepare(&mut self, turn: TurnId, mut inputs: Vec<TurnInput>) {
        if self.jpath.is_none() {
            // The session never opened: nothing is accepted here.
            Kit::emit(&AdapterEvent::Outcome {
                turn,
                result: TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Unavailable,
                    reset: None,
                },
                ran_tool: None,
                stopped_early: None,
            });
            return;
        }
        if self.kit.args.test_faults
            && let Some(tag) = directive(&inputs, "crash_before_commit_once")
            && !self.journal.faults.contains(&tag)
        {
            // The worker dies at prepare (A.4 fixture vocabulary).
            self.journal.faults.push(tag);
            self.save();
            std::process::exit(3);
        }
        self.kit.from_person = inputs.iter().any(render::from_person);
        let prompt = match self.ready(&mut inputs) {
            Ok(prompt) => prompt,
            Err(e) => {
                eprintln!("native unavailable: {e}");
                let (reason, reset) = self.b.refusal();
                Kit::emit(&AdapterEvent::Outcome {
                    turn,
                    result: TurnResult::RefusedBeforeWork {
                        reason,
                        reset: reset.map(daimon_core::ids::Timestamp),
                    },
                    ran_tool: None,
                    stopped_early: None,
                });
                return;
            }
        };
        self.new_input();
        let mut a = Active::new(turn.clone(), false);
        a.prompt = prompt;
        if inputs.iter().any(render::from_person) {
            a.words.owe();
        }
        a.inputs = inputs;
        self.journal.push(JTurn {
            turn: turn.clone(),
            native: None,
            attempts: a
                .inputs
                .iter()
                .zip(render::inputs(&a.inputs))
                .map(|(i, text)| JAttempt {
                    attempt: i.attempt.clone(),
                    text,
                    steer: false,
                    ack: None,
                    anchor: None,
                    anchor_id: None,
                })
                .collect(),
            outcome: None,
            unreported: false,
            stopped_early: None,
        });
        self.turn = Some(a);
        if !self.save() {
            // Nothing reaches the harness without its journal entry.
            self.turn = None;
            self.journal.turns.pop();
            Kit::emit(&AdapterEvent::Outcome {
                turn,
                result: TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Unavailable,
                    reset: None,
                },
                ran_tool: None,
                stopped_early: None,
            });
            return;
        }
        Kit::emit(&AdapterEvent::Prepared { turn });
    }

    fn commit(&mut self, turn: &TurnId) {
        let Some(a) = self.turn.as_mut().filter(|a| &a.id == turn && !a.committed) else {
            return;
        };
        a.committed = true;
        let prompt = a.prompt.clone();
        self.journal.seed_pending = None;
        if self.b.identity_in_prompt() {
            self.journal.identity_sent = true;
        }
        self.journal.busy = Some(turn.clone());
        let anchor = self.b.anchor(&mut self.kit);
        let anchor_id = anchor.and_then(|_| self.b.anchor_id(&mut self.kit));
        if let Some(t) = self.journal.turn(turn) {
            t.attempts.iter_mut().for_each(|a| {
                a.anchor = anchor;
                a.anchor_id.clone_from(&anchor_id);
            });
        }
        if !self.save() {
            // The journal could not record the exposure: the prompt is not sent.
            self.end_turn(TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Unavailable,
                reset: None,
            });
            return;
        }
        if let Err(e) = self.b.submit(&mut self.kit, &prompt) {
            eprintln!("submit failed: {e}");
            self.end_turn(TurnResult::Uncertain);
        }
    }

    /// Everything a prompt needs is there: its text.
    fn ready(&mut self, inputs: &mut [TurnInput]) -> Result<String, String> {
        let pictures = self.name_files(inputs)?;
        self.b.revive(&mut self.kit)?;
        self.b.attach(&mut self.kit, inputs)?;
        let seed = self.journal.seed_pending.as_deref();
        let identity =
            (self.b.identity_in_prompt() && !self.journal.identity_sent).then(|| self.standing());
        let prompt = render::prompt(inputs, seed, identity.as_deref());
        self.b.show(&prompt, pictures, false)?;
        Ok(prompt)
    }

    /// Names the files of each message in its text, for a model that opens
    /// them. Returns the pictures.
    fn name_files(&self, inputs: &mut [TurnInput]) -> Result<Vec<Picture>, String> {
        let mut pictures = Vec::new();
        for i in inputs.iter_mut().filter(|_| self.b.opens_files()) {
            pictures.extend(crate::files::named(&self.kit.args, i)?);
        }
        Ok(pictures)
    }

    fn steer(&mut self, turn: &TurnId, mut input: TurnInput) {
        let decline = |attempt| {
            Kit::emit(&AdapterEvent::Steered {
                attempt,
                ack: SteerAck::Declined,
            });
        };
        // A steer is text: a file it cannot name waits for a turn, which takes it.
        let pictures = self.name_files(std::slice::from_mut(&mut input));
        let text = render::steer(&input);
        let ok = self.caps.steer
            && input.attachments.is_empty()
            && self
                .turn
                .as_ref()
                .is_some_and(|a| &a.id == turn && a.committed && !a.recovering)
            && pictures.is_ok_and(|p| self.b.show(&text, p, true).is_ok());
        if !ok {
            decline(input.attempt);
            return;
        }
        self.new_input();
        let anchor = self.b.anchor(&mut self.kit);
        let anchor_id = anchor.and_then(|_| self.b.anchor_id(&mut self.kit));
        if let Some(t) = self.journal.turn(turn) {
            t.attempts.push(JAttempt {
                attempt: input.attempt.clone(),
                text: text.clone(),
                steer: true,
                ack: None,
                anchor,
                anchor_id,
            });
        }
        if !self.save() {
            // Not written to the journal, not written to the harness.
            decline(input.attempt);
            return;
        }
        let sent = self.b.steer_attempt(&mut self.kit, &input.attempt, &text);
        if sent.is_ok() {
            if let Some(a) = self.turn.as_mut() {
                a.steers.push(input);
            }
        } else {
            self.ack(&input.attempt, SteerAck::Declined);
            decline(input.attempt);
        }
    }

    fn ack(&mut self, attempt: &AttemptId, ack: SteerAck) {
        for t in &mut self.journal.turns {
            for a in &mut t.attempts {
                if &a.attempt == attempt {
                    a.ack = Some(ack);
                }
            }
        }
        self.save();
    }

    fn accept(&mut self) {
        let Some(a) = self.turn.as_mut().filter(|a| a.committed && !a.accepted) else {
            return;
        };
        a.accepted = true;
        let (turn, attempts): (TurnId, Vec<AttemptId>) = (
            a.id.clone(),
            a.inputs.iter().map(|i| i.attempt.clone()).collect(),
        );
        for attempt in &attempts {
            self.ack(attempt, SteerAck::Incorporated);
            if !self.turn.as_ref().is_some_and(|a| a.recovering) {
                Kit::emit(&AdapterEvent::Accepted {
                    turn: turn.clone(),
                    attempt: attempt.clone(),
                });
            }
        }
        if self.kit.args.test_faults
            && let Some(a) = &self.turn
            && let Some(tag) = directive(&a.inputs, "crash_after_accept_once")
            && !self.journal.faults.contains(&tag)
        {
            // The worker dies after accepting (A.4 fixture vocabulary).
            self.journal.faults.push(tag);
            self.save();
            self.b.kill(&mut self.kit);
            std::process::exit(4);
        }
    }

    /// The goal as the harness knew it at its latest output: a stop hook
    /// asks with that revision, even if the goal changed since (the core
    /// refuses a stale or paused one).
    fn seen(&mut self) {
        self.rev_seen = self.goal.revision;
        self.active_seen =
            self.goal.status == Some(GoalStatus::Active) && !self.goal.objective.is_empty();
    }

    fn goal_confirmed(&mut self) {
        if let Some((revision, _)) = self.sync_pending.take() {
            Kit::emit(&AdapterEvent::GoalSynced { revision });
        }
    }

    /// What comes before the prompt that is sought is not its turn's: only what
    /// a person typed counts.
    fn own(&mut self, mut events: Vec<Native>) -> Vec<Native> {
        let Some((sought, first)) = &self.sought else {
            return events;
        };
        if let Some(i) = prompt_at(&events, sought, *first) {
            events.drain(..=i);
            self.sought = None;
            if let Some(a) = self.turn.as_mut() {
                a.echoed = true;
            }
        } else {
            events.retain(|e| matches!(e, Native::Prompted(_)));
        }
        events
    }

    fn natives(&mut self, events: Vec<Native>) {
        self.shown |= !events.is_empty();
        let events = self.own(events);
        if self.closing.is_some() && !events.is_empty() {
            // Told to whoever asks (`owner`): no core hears the events.
            self.busy = true;
            self.sign_at = Instant::now();
        }
        for e in events {
            self.native(e);
        }
    }

    pub(crate) fn in_turn(&self) -> bool {
        self.turn.as_ref().is_some_and(|a| a.committed && a.echoed)
    }

    /// The one turn whose background work runs outside any turn, if known.
    fn origin(&self) -> Option<TurnId> {
        let first = self.woken.first()?;
        let one = self.woken.iter().all(|t| t == first);
        first.clone().filter(|_| one)
    }

    /// Text outside any turn: it goes to the journal, then to the core.
    fn late(&mut self, turn: Option<TurnId>, text: String) {
        if !self.b.late_text() || text.trim().is_empty() {
            return;
        }
        let late = JLate {
            id: self.kit.next_id("late"),
            turn,
            text,
        };
        self.journal.push_late(late.clone());
        self.save();
        emit_late(&late);
    }

    /// A file goes out with its turn. One made outside any turn is told, as
    /// late text is.
    fn made(&mut self, path: &Path, name: &str, digest: Option<String>) {
        let ready = crate::files::ready(name, path);
        if !self.in_turn() {
            return self.late(self.origin(), ready);
        }
        let outputs = self.config.outputs.as_ref().map(Path::new);
        let outputs = self
            .output_root
            .as_ref()
            .zip(outputs.and_then(Path::file_name));
        let workspace = self.workspace.as_ref();
        if let Some(a) = self.turn.as_mut() {
            let n = a.files.len();
            let file = crate::files::declare(workspace, outputs, n, path, name, digest);
            a.files.push((ready, file));
        }
    }

    /// What the native session did outside any turn is over.
    fn outside_over(&mut self) {
        let draft = std::mem::take(&mut self.outside_draft);
        self.late(self.origin(), draft);
        self.outside = false;
    }

    fn native(&mut self, e: Native) {
        match e {
            Native::Text(draft) if !self.in_turn() => {
                self.seen();
                self.outside = self.b.late_text();
                self.outside_draft = draft;
            }
            Native::Part(text) if !self.in_turn() => {
                self.seen();
                self.outside = self.b.late_text();
                self.outside_draft.clear();
                self.late(self.origin(), text);
            }
            Native::Elsewhere { tool, text } => {
                let turn = tool.and_then(|t| self.started_by.get(&t).cloned());
                self.late(turn, text);
            }
            Native::File { path, name, digest } => self.made(&path, &name, digest),
            Native::ToolStart(id) => {
                self.tools.insert(id.clone());
                let turn = if self.in_turn() {
                    self.turn.as_ref().map(|a| a.id.clone())
                } else {
                    self.outside = self.b.late_text();
                    self.origin()
                };
                if let Some(turn) = turn {
                    self.started_by.insert(id, turn);
                }
            }
            Native::ToolEnd(id) => {
                self.tools.remove(&id);
                self.busy = true;
            }
            Native::Busy => self.busy = true,
            Native::Woken(tool) => {
                let turn = tool.and_then(|t| self.started_by.get(&t).cloned());
                self.woken.push(turn);
            }
            Native::Prompted(text) => self.prompted(&text),
            Native::SteerAck { attempt, answer } => self.steer_answered(&attempt, answer),
            Native::Echoed => {
                if let Some(a) = self.turn.as_mut().filter(|a| a.committed) {
                    a.echoed = true;
                }
            }
            Native::NeverRan => {
                if self.turn.as_ref().is_some_and(|a| !a.echoed) {
                    self.ended(&End::Interrupted);
                }
            }
            Native::DraftsOver => {
                if let Some(a) = self.turn.as_mut().filter(|a| a.committed && a.echoed) {
                    a.draft.clear();
                } else {
                    self.outside_draft.clear();
                }
            }
            Native::Text(draft) => {
                self.seen();
                // An empty chunk is no evidence that the model started.
                if !draft.trim().is_empty()
                    && self.turn.as_ref().is_some_and(|a| a.committed && a.echoed)
                {
                    self.accept();
                    if let Some(a) = self.turn.as_mut() {
                        a.draft = draft;
                        a.progress_pending = true;
                    }
                    self.flush_progress(false);
                }
            }
            Native::Part(text) => {
                self.seen();
                if self.turn.as_ref().is_some_and(|a| a.committed && a.echoed) {
                    self.accept();
                    if let Some(a) = self.turn.as_mut() {
                        a.draft.clone_from(&text);
                        a.parts.push(text.clone());
                    }
                    self.said(text);
                }
            }
            Native::Aside(text) => {
                self.seen();
                if self.in_turn() && !text.trim().is_empty() {
                    self.accept();
                    if let Some(a) = self.turn.as_mut() {
                        a.draft.clone_from(&text);
                    }
                    self.said(text);
                }
            }
            Native::ToolAsk { token, step } => {
                self.asked.push(Asked {
                    token,
                    step,
                    at: Instant::now(),
                });
                self.answer_tools();
            }
            Native::Unrefused => self.unrefused(),
            Native::Work(spend) => {
                if self.turn.as_ref().is_some_and(|a| a.committed && a.echoed) {
                    self.accept();
                    if let Some(a) = self.turn.as_mut() {
                        a.worked = true;
                        a.spend = spend;
                        if !a.recovering {
                            Kit::emit(&AdapterEvent::Work {
                                turn: a.id.clone(),
                                spend,
                            });
                        }
                    }
                }
            }
            Native::Ended(end) => {
                let of_a_turn = self.in_turn() || self.result_due;
                self.ended(&end);
                self.result_due = false;
                if !of_a_turn {
                    self.woken.clear();
                }
            }
            Native::Again(prompt) => {
                let known = self.record_natives().map_err(|e| format!("lock: {e}"));
                if let Err(e) = known.and_then(|()| self.b.submit(&mut self.kit, &prompt)) {
                    eprintln!("the turn's new harness is ended: {e}");
                    self.b.kill(&mut self.kit);
                    self.native(Native::Ended(End::Unavailable));
                }
            }
            Native::StopHook(token) => self.stop_hook(token),
            Native::Gone => {
                if self.turn.as_ref().is_some_and(|a| a.committed) {
                    self.end_turn(TurnResult::Uncertain);
                }
                self.tools.clear();
                self.outside_over();
                self.woken.clear();
                self.result_due = false;
            }
            // An answer for another revision than the current goal's says
            // nothing about it: the current one stays pending.
            Native::GoalSync { revision, .. } if revision != self.goal.revision => {}
            Native::GoalSync { ok: true, .. } => self.goal_confirmed(),
            Native::GoalSync { ok: false, .. } => {
                let retry = Some(Instant::now() + Duration::from_millis(500));
                self.sync_pending = Some((self.goal.revision, retry));
            }
            Native::Controller(op) => {
                let call = RequestId::new(self.kit.next_id("native"));
                let turn = self
                    .turn
                    .as_ref()
                    .filter(|a| a.committed)
                    .map(|a| a.id.clone());
                Kit::emit(&AdapterEvent::ControllerCall { call, turn, op });
            }
        }
    }

    /// A message of the turn is complete: the core may deliver it now.
    fn said(&mut self, text: String) {
        let Some(a) = self.turn.as_mut().filter(|a| !a.recovering) else {
            return;
        };
        a.progress_pending = false;
        let number = a.words.said();
        Kit::emit(&AdapterEvent::Message {
            turn: a.id.clone(),
            number,
            text,
        });
    }

    fn steer_answered(&mut self, attempt: &AttemptId, answer: SteerAnswer) {
        if self.words_steered(attempt, answer != SteerAnswer::Declined) {
            return;
        }
        let Some(a) = self.turn.as_mut() else { return };
        let Some(i) = a.steers.iter().position(|s| &s.attempt == attempt) else {
            return;
        };
        let steer = a.steers.remove(i);
        if answer != SteerAnswer::Declined && render::from_person(&steer) {
            a.words.owe();
        }
        if answer == SteerAnswer::Queued {
            a.ended = false; // it runs next: another end follows
        }
        // With the last answer in, an end already seen is the turn's.
        let over = a.ended && a.steers.is_empty();
        let stop = a.stop.take_if(|_| over);
        let ack = if answer == SteerAnswer::Declined {
            SteerAck::Declined
        } else {
            SteerAck::Incorporated
        };
        self.ack(attempt, ack);
        Kit::emit(&AdapterEvent::Steered {
            attempt: attempt.clone(),
            ack,
        });
        if let Some(token) = stop {
            self.stop_hook(token);
        } else if over {
            self.ended(&End::Completed);
        }
    }

    /// A prompt reached the model: ours (submitted or steered), or someone
    /// else's (the external writer).
    fn prompted(&mut self, text: &str) {
        let key = render::norm(text);
        if let Some(i) = self.known.iter().position(|k| *k == key) {
            self.known.remove(i);
            return;
        }
        if let Some(a) = self.turn.as_mut()
            && a.committed
            && !a.echoed
            && render::norm(&a.prompt) == key
        {
            a.echoed = true;
            return;
        }
        let steered = self.turn.as_ref().and_then(|a| {
            a.steers
                .iter()
                .find(|s| render::norm(&render::steer(s)) == key)
                .map(|s| s.attempt.clone())
        });
        if let Some(attempt) = steered {
            if !self.b.answers_steers() {
                self.steer_answered(&attempt, SteerAnswer::Queued);
            }
            return;
        }
        let ours = self
            .turn
            .as_ref()
            .is_some_and(|a| render::norm(&a.prompt) == key)
            || key.starts_with(&render::norm(&render::continuation("")))
            || key.starts_with("Stop hook feedback");
        if !ours && self.caps.external_writer {
            self.new_input();
            self.journal.typed.push(key);
            self.save();
            Kit::emit(&AdapterEvent::ExternalOriginal {
                label: "console".into(),
                text: text.trim().to_string(),
            });
        }
    }

    fn flush_progress(&mut self, force: bool) {
        let Some(a) = self
            .turn
            .as_mut()
            .filter(|a| a.progress_pending && !a.recovering)
        else {
            return;
        };
        if !force && a.progress_at.is_some_and(|t| t.elapsed() < PROGRESS_EVERY) {
            return;
        }
        a.progress_pending = false;
        a.progress_at = Some(Instant::now());
        Kit::emit(&AdapterEvent::Progress {
            turn: a.id.clone(),
            text: a.draft.clone(),
        });
    }

    fn completed(&self) -> TurnResult {
        let a = self.turn.as_ref();
        let mut parts: Vec<&str> =
            a.map_or_else(Vec::new, |a| a.parts.iter().map(String::as_str).collect());
        if parts.is_empty() {
            // No message: the draft, if any. Nothing at all is zero parts, and
            // the core keeps the obligation open (no answer without a part).
            parts.extend(a.map(|a| a.draft.as_str()).filter(|d| !d.trim().is_empty()));
        }
        TurnResult::Completed {
            files: a.map_or_else(Vec::new, |a| {
                a.files.iter().map(|(_, f)| f.clone()).collect()
            }),
            parts: result_parts(parts.into_iter()),
        }
    }

    fn ended(&mut self, end: &End) {
        if let End::Incomplete(stopped) = end {
            // It completed; the core is told why it is short (#1637).
            if let Some(a) = self.turn.as_mut().filter(|a| a.committed && a.echoed) {
                a.stopped_early = Some(stopped.clone());
            }
            return self.ended(&End::Completed);
        }
        self.tools.clear();
        if !self.in_turn() {
            self.outside_over();
        }
        let Some(a) = self.turn.as_mut() else { return };
        if !a.committed {
            return;
        }
        // A native turn that ended before our prompt reached the model is
        // the previous one (for example the turn a stop hook let end).
        if !a.echoed && *end == End::Completed {
            return;
        }
        if *end == End::Completed && !a.steers.is_empty() && self.closing.is_none() {
            // Kept until every steer is answered (see `steer_answered`): a
            // queued one runs next in the same native session.
            a.ended = true;
            return;
        }
        let worked = a.worked || !a.parts.is_empty() || !a.draft.is_empty();
        let spend = a.spend.tokens;
        let result = match end {
            End::Completed => {
                self.accept();
                self.completed()
            }
            End::Interrupted => TurnResult::Interrupted {
                cause: InterruptCause::Requested,
                parts: a.written(),
            },
            End::Quota { worked: w, .. } if *w || worked => {
                TurnResult::interrupted(InterruptCause::QuotaAfterWork {
                    observed_spend: spend,
                })
            }
            End::Quota { reset, .. } => TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Quota,
                reset: reset.map(daimon_core::ids::Timestamp),
            },
            End::Busy if !worked => TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
            End::Unavailable if !worked => TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Unavailable,
                reset: None,
            },
            End::Busy | End::Unavailable | End::Failed(_) | End::Incomplete(_) => {
                TurnResult::Uncertain
            }
        };
        self.end_turn(result);
    }

    fn end_turn(&mut self, result: TurnResult) {
        let Some(a) = self.turn.take() else { return };
        self.stop_by = None;
        self.closing = self.closing.map(|_| Instant::now());
        self.result_due = a.echoed;
        let silent = a.recovering || self.closing.is_some();
        let stopped_early = a
            .stopped_early
            .filter(|_| matches!(result, TurnResult::Completed { .. }));
        if let Some(t) = self.journal.turn(&a.id) {
            t.outcome = Some(result.clone());
            t.stopped_early.clone_from(&stopped_early);
            t.unreported = silent && !a.recovering;
        }
        if a.continuation
            && let TurnResult::Completed { parts, .. } = &result
        {
            // Progress is a tool that ran or a different answer; the same
            // answer twice with no tool is not.
            let answer = render::norm(
                &parts
                    .iter()
                    .map(|p| p.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            if a.worked {
                self.journal.repeats = 0;
                self.journal.last_answer = None;
            } else if self.journal.last_answer.as_ref() == Some(&answer) {
                self.journal.repeats += 1;
            } else {
                self.journal.repeats = 0;
                self.journal.last_answer = Some(answer);
            }
        }
        self.journal.busy = None;
        self.save();
        // Only a completed turn carries files; the others' are told.
        let completed = matches!(result, TurnResult::Completed { .. });
        if !silent {
            Kit::emit(&AdapterEvent::Outcome {
                turn: a.id.clone(),
                result,
                ran_tool: Some(a.worked),
                stopped_early,
            });
        }
        for (ready, _) in a.files.into_iter().filter(|_| !completed) {
            self.late(Some(a.id.clone()), ready);
        }
    }

    /// The stop hook: the native turn is ending. The outcome is written,
    /// then the core is asked before any native continuation (J5/J7).
    fn stop_hook(&mut self, token: String) {
        // Queued steers run next in this native session: let it stop.
        // Where the harness answers steers, the hook waits for the answers.
        if let Some(a) = self.turn.as_mut().filter(|a| !a.steers.is_empty()) {
            if a.ended && self.b.answers_steers() {
                a.stop = Some(token);
            } else {
                self.b.answer_stop(&mut self.kit, &token, None);
            }
            return;
        }
        // A turn whose prompt has not reached the model yet is the next one;
        // the hook belongs to the turn that already ended. The core is still
        // asked (it refuses while that turn is pending).
        let next_queued = self
            .turn
            .as_ref()
            .is_some_and(|a| !a.committed || !a.echoed);
        // An unconfirmed native goal state grants no continuation.
        let asks = self.closing.is_none()
            && self.caps.native_goal.is_some()
            && self.active_seen
            && self.sync_pending.is_none();
        // Where the turn ends at its stop hook, the suite's hook_delay is the
        // time between the outcome and the question (A.4 fixture vocabulary).
        let later = self
            .turn
            .as_ref()
            .filter(|_| self.kit.args.test_faults && self.b.result_follows_stop())
            .and_then(|a| hook_delay(&a.inputs));
        if self.turn.is_some() && !next_queued && (asks || !self.b.result_follows_stop()) {
            self.accept();
            let r = self.completed();
            self.end_turn(r);
        }
        if !asks {
            self.b.answer_stop(&mut self.kit, &token, None);
            return;
        }
        if let Some(wait) = later {
            self.asking = Some((token, Instant::now() + wait));
            return;
        }
        self.ask_to_continue(token);
    }

    /// Asks the core whether the native session continues its goal, unless
    /// the brake holds.
    fn ask_to_continue(&mut self, token: String) {
        if self.journal.counted_revision != self.rev_seen {
            self.journal.counted_revision = self.rev_seen;
            self.new_input();
        }
        if self.journal.braked == Some(self.rev_seen) {
            self.b.answer_stop(&mut self.kit, &token, None);
            return;
        }
        if self.journal.repeats >= 1 {
            // The adapter's brake (review B4, M3-1): repetition without
            // progress, which only the adapter sees. The core bounds the rest
            // (#1636). Stop asking; the goal keeps its status (only an
            // explicit decision completes it) and the core records why.
            self.journal.braked = Some(self.rev_seen);
            self.save();
            Kit::emit(&AdapterEvent::ContinuationBraked {
                goal_revision: self.rev_seen,
                reason: "two continuations in a row gave the same answer".to_string(),
            });
            self.b.answer_stop(&mut self.kit, &token, None);
            return;
        }
        let request = RequestId::new(self.kit.next_id("continue"));
        self.hook = Some((token, request.clone()));
        Kit::emit(&AdapterEvent::ContinuationRequest {
            request,
            goal_revision: self.rev_seen,
        });
    }

    fn continuation(&mut self, request: &RequestId, decision: ContinuationDecision) {
        let Some((token, _)) = self.hook.take_if(|(_, r)| r == request) else {
            return;
        };
        match decision {
            ContinuationDecision::Continue { turn } if self.turn.is_some() => {
                // Another turn holds the session: this continuation cannot run.
                self.b.answer_stop(&mut self.kit, &token, None);
                Kit::emit(&AdapterEvent::Outcome {
                    turn,
                    result: TurnResult::RefusedBeforeWork {
                        reason: RefusalReason::Busy,
                        reset: None,
                    },
                    ran_tool: None,
                    stopped_early: None,
                });
            }
            ContinuationDecision::Continue { turn } => {
                self.journal.push(JTurn {
                    turn: turn.clone(),
                    native: None,
                    attempts: Vec::new(),
                    outcome: None,
                    unreported: false,
                    stopped_early: None,
                });
                self.journal.busy = Some(turn.clone());
                self.turn = Some(Active::new(turn.clone(), true));
                self.kit.from_person = false;
                if !self.save() {
                    // No continuation reaches the harness without its journal
                    // entry: the hook is released without a prompt.
                    self.turn = None;
                    self.journal.turns.pop();
                    self.journal.busy = None;
                    self.b.answer_stop(&mut self.kit, &token, None);
                    Kit::emit(&AdapterEvent::Outcome {
                        turn,
                        result: TurnResult::RefusedBeforeWork {
                            reason: RefusalReason::Unavailable,
                            reset: None,
                        },
                        ran_tool: None,
                        stopped_early: None,
                    });
                    return;
                }
                let prompt = render::continuation(&self.goal.objective);
                self.b.answer_stop(&mut self.kit, &token, Some(&prompt));
            }
            ContinuationDecision::Refuse { .. } => self.b.answer_stop(&mut self.kit, &token, None),
        }
    }

    fn bridge(&mut self, request: &Value, reply: Sender<Value>) {
        match request["kind"].as_str() {
            Some("hook") => {
                let event = request["event"].as_str().unwrap_or_default().to_string();
                let ev = self.b.hook(&mut self.kit, &event, &request["input"], reply);
                self.natives(ev);
            }
            Some("tool") => self.tool(request, reply),
            Some("writer") => self.writer(request, &reply),
            _ => {
                let _ = reply.send(json!({ "ok": false, "text": "unknown request" }));
            }
        }
    }

    fn tool(&mut self, request: &Value, reply: Sender<Value>) {
        let args = &request["args"];
        let s = |k: &str| args[k].as_str().unwrap_or_default().to_string();
        let op = match request["tool"].as_str().unwrap_or_default() {
            "status" => {
                let _ = reply.send(json!({ "ok": true, "text": "reachable" }));
                return;
            }
            "goal_get" => ControllerOp::GoalGet,
            "goal_set" => ControllerOp::GoalSet {
                objective: s("objective"),
            },
            "goal_clear" => ControllerOp::GoalClear,
            "consult" => ControllerOp::Consult {
                to: ConversationId::new(s("to")),
                question: s("question"),
                scope: if s("scope") == "arbiter" {
                    ConsultScope::Arbiter
                } else {
                    ConsultScope::Conversation
                },
                visibility: if s("visibility") == "shared" {
                    Visibility::Shared
                } else {
                    Visibility::Private
                },
            },
            other => {
                let _ = reply.send(json!({ "ok": false, "text": format!("unknown tool {other}") }));
                return;
            }
        };
        if !self.caps.controller_tools {
            let _ = reply.send(json!({ "ok": false, "text": "controller tools not declared" }));
            return;
        }
        if self.closing.is_some() {
            let _ = reply.send(core_away());
            return;
        }
        let call = RequestId::new(self.kit.next_id("call"));
        self.calls.insert(call.clone(), reply);
        let turn = self
            .turn
            .as_ref()
            .filter(|a| a.committed)
            .map(|a| a.id.clone());
        Kit::emit(&AdapterEvent::ControllerCall { call, turn, op });
    }
}
