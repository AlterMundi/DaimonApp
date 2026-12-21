//! The contract loop shared by every production adapter.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use daimon_core::contract::{
    AdapterConfig, AdapterEvent, CONTRACT_VERSION, Capabilities, ContinuationDecision,
    ControllerOp, ControllerReply, Descriptor, GoalView, IdentityCheck, ProbeResult, RecoveredTurn,
    Request, SteerAck, TurnInput, WaitCondition,
};
use daimon_core::files::Root;
use daimon_core::ids::{AttemptId, ConversationId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    ConsultScope, EarlyStop, GoalStatus, InterruptCause, RefusalReason, ResultPart, Spend,
    TurnFile, TurnResult, Visibility,
};
use serde_json::{Value, json};

use crate::args::{self, Args, Mode};
use crate::files::{Picture, names_in};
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

/// How a wait outside the main loop ended ([`Kit::wait_msg`]).
pub enum Waited {
    /// The message the caller takes.
    Took(Msg),
    /// A message that ends the wait, left in the stream.
    Ended,
    /// Nothing in time.
    Timeout,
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
    /// The committed prompt reached the model.
    Echoed,
    /// The committed prompt is proven never to have run: a Stop took it back.
    NeverRan,
    /// The drafts so far were provisional: only the parts are the answer.
    DraftsOver,
    /// A new top-level native message begins (not a subagent's): a draft
    /// before it is not this message's, nor its evidence (#1846 r7).
    MessageStarted,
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
    /// The model read a steer of its turn, by its text: harnesses that take
    /// a steer at the model's next step say when (Codex's user item).
    SteerRead(String),
    /// Work happened (a tool ran) with this spend. Every backend reports it:
    /// a turn without it is told to the core as one that ran no tool.
    Work(Spend),
    /// A tool started: until its end, its turn is at work however silent.
    ToolStart(String),
    /// That tool ended.
    ToolEnd(String),
    /// The model or a tool is at work, with nothing to show for it yet.
    Busy,
    /// The native session's own top-level work began or goes on (a model
    /// message starts, thinks or writes): unlike [`Native::Busy`], never a
    /// keep-alive or a subagent's frame. Outside any turn it is native work
    /// the core must not cut, before any text or tool shows it (#1846 r3).
    Working,
    /// Background work woke the native session: the tool that started it,
    /// where the harness names it.
    Woken(Option<String>),
    /// The harness's own background work now, as it describes each task;
    /// empty when none is left. The core parks a goal that would continue
    /// while some is pending, and its end wakes the goal.
    Background(Vec<String>),
    /// The native turn ended.
    Ended(End),
    /// The turn's prompt is proven refused before any work. Where the session
    /// can go on on another account ([`Backend::elsewhere`]) the prompt is
    /// given again there; or else this is the turn's end.
    Refused(End),
    /// The native turn is ending and asks whether to continue; answer with
    /// [`Backend::answer_stop`].
    StopHook(String),
    /// The native process went away.
    Gone,
    /// The harness compacted its context by itself (1.13, #1802): earlier
    /// messages are now its own summary.
    Compacted,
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
    /// The harness showed that the native session took a turn: its history
    /// must exist (resume it, do not create it).
    pub started: bool,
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
    /// The profile's harness loads the owner's plugins (`--plugin-dir`).
    fn takes_plugins(&self, _profile: &str) -> bool {
        false
    }
    /// Whether the harness takes the options given (`model`, `effort`):
    /// checked by `--check-config` before an entry keeps a person's choice
    /// (#1846), so that one it would refuse at its next start or turn is
    /// refused at once instead.
    fn check_options(&self, _args: &Args) -> Result<(), String> {
        Ok(())
    }
    /// The standing identity goes into the first prompts (no instruction channel).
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
    /// Before a turn: restarts a native process that went away, or one that
    /// runs another model than the option `model` names now.
    fn revive(&mut self, kit: &mut Kit) -> Result<(), String>;
    /// The account in use refused the prompt: brings the session, and what was
    /// attached to the prompt, to another one. False where there is none.
    fn elsewhere(&mut self, _kit: &mut Kit) -> Result<bool, String> {
        Ok(false)
    }
    /// Why the last [`Backend::revive`] or [`Backend::elsewhere`] failed: the
    /// turn is refused for it, until then (milliseconds since the epoch) where
    /// that is known.
    fn refusal(&self) -> (RefusalReason, Option<u64>) {
        (RefusalReason::Unavailable, None)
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
    /// The harness says when the model reads a steer it joined
    /// ([`Native::SteerRead`]): a person's correction is owed words from that
    /// read, not from the harness taking it.
    fn reports_steer_reads(&self) -> bool {
        false
    }
    /// Writes a steer; `Err` means proven not sent. The harness's answer
    /// names its attempt ([`Native::SteerAck`]).
    fn steer(&mut self, _kit: &mut Kit, _attempt: &AttemptId, _text: &str) -> Result<(), String> {
        Err("no steer".into())
    }
    /// True when the harness reports each turn's result after its stop
    /// hook: the turn then ends there, unless the hook must decide a goal's
    /// continuation first.
    fn result_follows_stop(&self) -> bool {
        false
    }
    /// Asks the native turn to stop.
    fn interrupt(&mut self, kit: &mut Kit);
    /// Nothing the harness runs would be cut by [`Backend::interrupt`] now,
    /// beside the tools the kit sees running (contract 1.11,
    /// `interrupt_at_rest`): no prompt held back, no work in the background.
    fn at_rest(&self) -> bool {
        true
    }
    /// A rule of the standing identity that this profile's harness needs
    /// beside the kit's own, after them.
    fn standing_rule(&self, _profile: &str) -> Option<&'static str> {
        None
    }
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
    /// Whether the process that holds a stop hook may take the continuation
    /// granted there: false where the session's account is another one now,
    /// or cannot be told. What can take long is done here, before the kit
    /// handles what came meanwhile and gives the continuation.
    fn continues_here(&mut self, _kit: &mut Kit) -> bool {
        true
    }
    /// Answers a stop hook: continue with `prompt`, or let the turn end.
    fn answer_stop(&mut self, _kit: &mut Kit, _token: &str, _prompt: Option<&str>) {}
    /// Answers a tool call the harness holds ([`Native::ToolAsk`]): refused
    /// with this reason, or allowed.
    fn answer_tool(&mut self, _kit: &mut Kit, _token: &str, _refuse: Option<&str>) {}
    /// Moves the session to another workspace; `Ok` once it serves there.
    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), String>;
    /// Ends the native process (orderly).
    fn shutdown(&mut self, kit: &mut Kit);
    /// Kills the native session (a crash of the whole worker).
    fn kill(&mut self, kit: &mut Kit);
    /// Mirrors the core's goal into the harness (`goal_sync`).
    /// Mirrors the core goal natively. True when it is in effect now; false
    /// when the harness must confirm it first ([`Native::GoalSync`]).
    fn goal_sync(&mut self, _kit: &mut Kit, _goal: &GoalView) -> bool {
        true
    }
    /// Called about every 100 ms (harnesses observed by polling).
    fn tick(&mut self, _kit: &mut Kit) -> Vec<Native> {
        Vec::new()
    }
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
    generation: u64,
    seq: u64,
    /// Harness version.
    pub version: String,
    /// The latest turn answers a person.
    pub from_person: bool,
    /// The HOME of the harness alone, where it is not the configuration's: an
    /// account's. What else the kit starts stays on that one.
    pub native_home: Option<String>,
    /// The model of the configuration: one, or a family of them.
    wanted_model: Option<String>,
}

impl Kit {
    /// The option `model` is what the registry says now; an error where it has
    /// no such family: nothing is sent to a model nobody chose.
    fn choose_model(&mut self) -> Result<(), String> {
        let Some(wanted) = &self.wanted_model else {
            return Ok(());
        };
        let model = crate::models::resolve(self.args.option("model-registry"), wanted)?;
        self.args.options.retain(|(k, _)| k != "model");
        self.args.options.push(("model".into(), model));
        Ok(())
    }

    /// The configuration as the harness gets it.
    pub fn native_args(&self) -> Args {
        match &self.native_home {
            Some(home) => self.args.at_home(home),
            None => self.args.clone(),
        }
    }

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
        let given = self.native_args();
        let program = given.native.ok_or("no --native program")?;
        let mut argv = given.native_args;
        argv.extend_from_slice(extra);
        self.generation += 1;
        crate::Proc::spawn(
            &program,
            &argv,
            &given.env,
            cwd,
            &self.args.state_dir.join("native-stderr.log"),
            self.tx.clone(),
            self.generation,
            tree,
        )
        .inspect(|p| self.started.push(p.id()))
        .map_err(|e| format!("cannot start {program} in {}: {e}", cwd.display()))
    }

    /// Emits a contract event.
    pub fn emit(event: &AdapterEvent) {
        use std::io::Write as _;
        let Ok(line) = serde_json::to_string(event) else {
            return;
        };
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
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

    /// The one rule of order for a wait outside the main loop: the caller
    /// takes only the message `take` accepts. Every other message, the end of
    /// a process included, stays where it was in the one stream the main loop
    /// reads, once. A message `ends` accepts stops the wait and stays there
    /// too, behind what came before it.
    pub fn wait_msg(
        &mut self,
        timeout: Duration,
        mut take: impl FnMut(&Msg) -> bool,
        mut ends: impl FnMut(&Msg) -> bool,
    ) -> Waited {
        let deadline = Instant::now() + timeout;
        // The first message it takes leaves the backlog in place; the rest
        // stays as it was (review of #1758: rebuilding the whole backlog on
        // every call made draining it quadratic).
        let mut ended = false;
        let mut at = None;
        for (i, m) in self.backlog.iter().enumerate() {
            if take(m) {
                at = Some(i);
                break;
            }
            if ends(m) {
                ended = true;
                break;
            }
        }
        let mut got = at.and_then(|i| self.backlog.remove(i));
        while got.is_none() && !ended {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match self.rx.recv_timeout(left) {
                Ok(m) if take(&m) => got = Some(m),
                Ok(m) => {
                    ended = ends(&m);
                    self.backlog.push_back(m);
                }
                Err(_) => break,
            }
        }
        match got {
            Some(m) => Waited::Took(m),
            None if ended => Waited::Ended,
            None => Waited::Timeout,
        }
    }

    /// Waits for a native frame of `generation` that `pick` accepts. `None`
    /// on timeout or when the process ends (its end stays in the stream).
    pub fn wait_for(
        &mut self,
        generation: u64,
        timeout: Duration,
        pick: impl FnMut(&Value) -> bool,
    ) -> Option<Value> {
        self.wait_for_or_end(generation, timeout, pick).ok()
    }

    /// As [`Self::wait_for`], telling why nothing came: `Err(true)` when the
    /// process ended, `Err(false)` when the time ran out. Its end is read
    /// from its output; [`crate::Proc::alive`] cannot tell, as the output
    /// closes before the process can be waited for, so a harness that just
    /// exited may still look alive.
    pub fn wait_for_or_end(
        &mut self,
        generation: u64,
        timeout: Duration,
        mut pick: impl FnMut(&Value) -> bool,
    ) -> Result<Value, bool> {
        let got = self.wait_msg(
            timeout,
            |m| matches!(m, Msg::Native { generation: g, value } if *g == generation && pick(value)),
            |m| matches!(m, Msg::NativeExit { generation: g } if *g == generation),
        );
        match got {
            Waited::Took(Msg::Native { value, .. }) => Ok(value),
            Waited::Took(_) | Waited::Ended => Err(true),
            Waited::Timeout => Err(false),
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

    /// The harness version, as its executable says it.
    fn ask_version(&self) -> String {
        let Some(program) = &self.args.native else {
            return "unknown".into();
        };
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

/// How the harness gets a prompt that follows a wait.
enum Due {
    /// As a prompt, in the process that was brought for it.
    Submit,
    /// As the answer to this stop hook, where the process that holds it may
    /// take it (`here`); or else in a new process, after the hook let the
    /// native turn end ([`Backend::continues_here`]).
    Hook(String, bool),
}

pub(crate) struct Active {
    pub(crate) id: TurnId,
    inputs: Vec<TurnInput>,
    prompt: String,
    committed: bool,
    /// The harness took the prompt, which was committed before.
    echoed: bool,
    accepted: bool,
    pub(crate) steers: Vec<TurnInput>,
    /// Steers that came before the prompt reached the model. The journal does
    /// not name them: if this worker ends first, they were never sent.
    waiting: Vec<TurnInput>,
    /// The native turn completed while steers were unanswered.
    ended: bool,
    /// Its stop hook, which came before those answers.
    stop: Option<String>,
    parts: Vec<String>,
    /// With what is told of each where the turn does not complete.
    files: Vec<(String, TurnFile)>,
    /// It was asked to stop: it sends no file any more.
    stopped: bool,
    /// It was asked to stop once nothing it started still runs (contract
    /// 1.11): it is stopped then (`rest_due`).
    rest: bool,
    /// Its prompt follows a wait, and is given once nothing that came meanwhile
    /// is left to handle (`give`).
    due: Option<Due>,
    /// A continuation: the goal revision it was granted for, which must still
    /// be the active goal's when it is given.
    granted: Option<u64>,
    draft: String,
    worked: bool,
    spend: Spend,
    progress_at: Option<Instant>,
    progress_pending: bool,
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
            waiting: Vec::new(),
            ended: false,
            stop: None,
            parts: Vec::new(),
            files: Vec::new(),
            stopped: false,
            rest: false,
            due: None,
            granted: None,
            draft: String::new(),
            worked: false,
            spend: Spend {
                tokens: 0,
                seconds: 0,
            },
            progress_at: None,
            progress_pending: false,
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
    /// Nothing that an earlier worker of the session ran is left.
    alone: bool,
    identity: String,
    /// What the core asked to say first in a new native session (`ready`).
    seed: Option<String>,
    config: AdapterConfig,
    /// The directories of the turn's files, held since the session opened.
    workspace: Option<Root>,
    output_root: Option<Root>,
    goal: GoalView,
    /// The goal revision whose objective a continuation of this worker gave
    /// in full; later ones of the same revision name it only (#1802).
    goal_told: Option<u64>,
    /// The harness compacted since: the next continuation gives it in full.
    compacted: bool,
    rev_seen: u64,
    active_seen: bool,
    /// A goal revision the harness has not confirmed yet, and when to ask
    /// again: no `goal_synced` and no continuation until it confirms.
    sync_pending: Option<(u64, Option<Instant>)>,
    pub(crate) turn: Option<Active>,
    /// Tool calls the harness holds (#1687).
    pub(crate) asked: Vec<Asked>,
    calls: HashMap<RequestId, Sender<Value>>,
    hook: Option<(String, RequestId, u64)>,
    /// A stop hook whose question to the core waits (test faults only).
    asking: Option<(String, Instant)>,
    pub(crate) closing: Option<Instant>,
    /// When the harness, asked to stop the turn, is ended instead.
    stop_by: Option<Instant>,
    /// The last sign of the turn, or of a core that waits for it.
    sign_at: Instant,
    /// Journals written (test faults only).
    saves: u32,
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
    /// The background work and outside state last reported to the core.
    reported_background: Option<(Vec<String>, bool)>,
    /// The turn behind each wake since the last native result outside a turn
    /// (None: not known).
    woken: Vec<Option<TurnId>>,
    /// How many of the first `woken` the report text outside any turn has
    /// accounted for: what was written to the journal (`explained`), and
    /// the pending draft (`draft_explains`, the wakes there were when its
    /// text last changed; `draft_from`, when it began). A takeover retires
    /// only those, and the same evidence attributes the draft: a wake after
    /// its last new byte changes neither (#1846 r5, r6).
    explained: usize,
    draft_from: usize,
    draft_explains: usize,
    /// The turn ended before the native result it is due (at its last message
    /// or its stop hook).
    result_due: bool,
    /// The harness's background work as the core was last told.
    background: Vec<String>,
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
        Ok(Mode::Adapter(args))
            if args.servers.is_some() && !backend.takes_mcp_servers(&args.profile) =>
        {
            eprintln!(
                "profile {} takes no MCP server list: its harness is not proven to start only the listed servers",
                args.profile
            );
            2
        }
        Ok(Mode::Adapter(args))
            if !args.plugins.is_empty() && !backend.takes_plugins(&args.profile) =>
        {
            eprintln!("profile {} takes no plugins", args.profile);
            2
        }
        Ok(Mode::Adapter(args)) if args.check => match check_options(&backend, &args) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                2
            }
        },
        Ok(Mode::Adapter(args)) => run(backend, args),
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

/// The model a worker would resolve (its family must be known) and the
/// backend's own check of the options.
fn check_options<B: Backend>(b: &B, args: &Args) -> Result<(), String> {
    // The backend checks what the worker opens with: the concrete model a
    // family or alias resolves to (`Kit::choose_model`), not the alias.
    let mut resolved = args.clone();
    if let Some(model) = args.option("model") {
        let model = crate::models::resolve(args.option("model-registry"), model)?;
        resolved.options.retain(|(k, _)| k != "model");
        resolved.options.push(("model".into(), model));
    }
    b.check_options(&resolved)
}

fn run<B: Backend>(b: B, args: Args) -> i32 {
    let Some(caps) = b.capabilities(&args.profile) else {
        eprintln!("unknown profile {}", args.profile);
        return 2;
    };
    let _ = std::fs::create_dir_all(&args.state_dir);
    let (tx, rx) = mpsc::channel();
    let mut kit = Kit {
        wanted_model: args.option("model").map(String::from),
        native_home: None,
        args,
        tx: tx.clone(),
        rx,
        backlog: VecDeque::new(),
        started: Vec::new(),
        generation: 0,
        seq: 0,
        version: String::new(),
        from_person: false,
    };
    kit.version = kit.ask_version();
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
    let mut d = driver(b, kit, caps);
    d.run()
}

/// A driver in its first state, before any request.
fn driver<B: Backend>(b: B, kit: Kit, caps: Capabilities) -> Driver<B> {
    Driver {
        b,
        kit,
        caps,
        journal: Journal::default(),
        jpath: None,
        lock: None,
        session: None,
        unsettled: Vec::new(),
        alone: false,
        identity: String::new(),
        seed: None,
        config: AdapterConfig::default(),
        workspace: None,
        output_root: None,
        goal: GoalView {
            objective: String::new(),
            revision: 0,
            status: None,
            waiting: None,
        },
        goal_told: None,
        compacted: false,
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
        saves: 0,
        unsaved: None,
        tools: HashSet::new(),
        busy: false,
        alive_at: Instant::now(),
        started_by: HashMap::new(),
        outside: false,
        outside_draft: String::new(),
        // As the core starts: no background work, nothing outside a turn.
        reported_background: Some((Vec::new(), false)),
        woken: Vec::new(),
        explained: 0,
        draft_from: 0,
        draft_explains: 0,
        result_due: false,
        background: Vec::new(),
    }
}

/// The `goal_wait` tool's arguments as a controller call: one condition at
/// most, in seconds as the model gives them.
fn goal_wait(args: &Value) -> Result<ControllerOp, String> {
    // Not offered (v1): a model-chosen program on the host. Said, not
    // ignored, so the call is not taken as a wait for a message only.
    if !args["command"].is_null() {
        return Err("command is not a goal_wait condition: wait on seconds, unit or file".into());
    }
    let secs = |k: &str| args[k].as_u64().map(|s| s.saturating_mul(1000));
    let mut on = Vec::new();
    if let Some(after_ms) = secs("seconds") {
        on.push(WaitCondition::Time { after_ms });
    }
    if let Some(unit) = args["unit"].as_str() {
        on.push(WaitCondition::Unit {
            unit: unit.to_string(),
            user: args["user_unit"].as_bool().unwrap_or(false),
        });
    }
    if let Some(path) = args["file"].as_str() {
        on.push(WaitCondition::File {
            path: path.to_string(),
        });
    }
    if on.len() > 1 {
        return Err("give one condition at most: seconds, unit or file".into());
    }
    Ok(ControllerOp::GoalWait {
        reason: args["reason"].as_str().unwrap_or_default().to_string(),
        on: on.pop().unwrap_or_default(),
        deadline_ms: secs("deadline_seconds"),
        every_ms: secs("every_seconds"),
    })
}

/// The answer to a controller call nobody will answer.
fn core_away() -> Value {
    json!({ "ok": false, "text": "the core is restarting and did not answer: it may or may not have done this; check, or ask again later" })
}

/// Refuses a turn that the harness never got; `reset` in milliseconds.
fn refuse(turn: TurnId, reason: RefusalReason, reset: Option<u64>) {
    Kit::emit(&AdapterEvent::Outcome {
        turn,
        result: TurnResult::RefusedBeforeWork {
            reason,
            reset: reset.map(daimon_core::ids::Timestamp),
        },
        ran_tool: None,
        stopped_early: None,
    });
}

/// A steer that was never written.
fn decline(attempt: AttemptId) {
    Kit::emit(&AdapterEvent::Steered {
        attempt,
        ack: SteerAck::Declined,
        unread: false,
    });
}

fn emit_late(late: &JLate) {
    Kit::emit(&AdapterEvent::LateText {
        id: late.id.clone(),
        turn: late.turn.clone(),
        text: late.text.clone(),
    });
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
            let due = self.turn.as_ref().is_some_and(|a| a.due.is_some());
            let wait = if due { 0 } else { 100 };
            match self.kit.recv(Duration::from_millis(wait)) {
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
                Some(Msg::Closed) => {}
                None => self.give(),
            }
            if let Some((token, _)) = self.asking.take_if(|(_, at)| Instant::now() >= *at) {
                self.ask_to_continue(token);
            }
            let ticked = self.b.tick(&mut self.kit);
            self.natives(ticked);
            self.rest_due();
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
    }

    /// A turn asked to stop at rest is stopped once the harness took its
    /// prompt (accepted: a stop before that may end it before any work, and
    /// the next turn would go on as if it had run, #1791 review r2) and
    /// nothing it started still runs: no tool the harness reports open, and
    /// nothing the backend knows to be at work (contract 1.11). Until then it
    /// goes on as before.
    fn rest_due(&mut self) {
        let due = self
            .turn
            .as_ref()
            .is_some_and(|a| a.rest && a.committed && a.accepted && !a.stopped && a.due.is_none());
        if due && self.tools.is_empty() && self.b.at_rest() {
            self.stop_turn();
        }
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

    /// The worker is gone at this journal write (test faults only).
    fn die_at(&self, option: &str, save: u32) {
        if self.kit.args.test_faults && self.kit.args.option(option) == Some(&save.to_string()) {
            std::process::exit(9);
        }
    }

    /// Persists the journal; false when it could not be written. It is then
    /// tried again (`over`), and a worker whose core is gone stays for it.
    fn save(&mut self) -> bool {
        let recorded = self.record_natives();
        let Some(p) = &self.jpath else { return true };
        self.die_at("die-before-save", self.saves + 1);
        match (recorded.and_then(|()| self.journal.save(p)), self.unsaved) {
            (Ok(()), failed) => {
                if failed.is_some() {
                    eprintln!("journal: written again");
                }
                self.unsaved = None;
                self.saves += 1;
                self.die_at("die-at-save", self.saves);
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
        let hook = self.hook.take().map(|(token, ..)| token);
        for token in asking.into_iter().chain(hook) {
            self.b.answer_stop(&mut self.kit, &token, None);
        }
        self.answer_tools();
        for (_, waiting) in self.calls.drain() {
            let _ = waiting.send(core_away());
        }
        self.sign_at = Instant::now();
        if let Some(a) = self.turn.as_mut() {
            a.waiting.clear();
        }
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
                    fresh: None,
                },
                seed,
                *config,
                &recovering,
            ),
            Request::Prepare {
                turn,
                inputs,
                continuity,
            } => self.prepare(turn, inputs, continuity.as_deref()),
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
            Request::InterruptAtRest { turn } => {
                // Another worker's turn, or one that is over: it ends by itself.
                if let Some(a) = self.turn.as_mut().filter(|a| a.id == turn && a.committed) {
                    a.rest = true;
                    self.rest_due();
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
                    self.outside_over();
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
                // No harness of the kit has another writer to yield.
                Kit::emit(&AdapterEvent::WriterYielded {
                    handover,
                    evidence: None,
                });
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
        self.seed = seed;
        self.unsettled = recovering.to_vec();
        // Exclusivity first: a second worker of the same native session waits
        // here, and only then takes over the socket the hooks reach.
        if let Some(n) = req.native.clone().or_else(|| req.fresh.clone()) {
            match self.take_lock(&n, &req, recovering) {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => {
                    self.open_failed(format!("lock: {e}"));
                    return;
                }
            }
        }
        if let Some(n) = &req.native {
            let (journal, damaged) = match Journal::load(&Journal::path(&state, n)) {
                Ok(j) => (j.unwrap_or_default(), None),
                Err(e) => (Journal::default(), Some(e)),
            };
            self.journal = journal;
            self.journal.native.clone_from(n);
            self.alone = true;
            if let Some(e) = damaged {
                return self.open_failed(format!("journal: {e}"));
            }
        }
        req.socket = bridge::socket_path(&state, &key);
        if let Err(e) =
            bridge::serve(&req.socket, self.kit.sender()).and_then(|()| self.reachable(&req.socket))
        {
            self.open_failed(format!("bridge: {e}"));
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
        req.started = self.journal.taken();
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
        let model = self.kit.choose_model();
        let native = match model.and_then(|()| self.b.open(&mut self.kit, &req)) {
            Ok(n) => n,
            Err(reason) => {
                self.open_failed(reason);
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
                        self.open_failed(format!("lock: {e}"));
                        return;
                    }
                }
            }
            self.journal = Journal {
                native: native.clone(),
                workspace: req.workspace.clone(),
                ..Journal::default()
            };
        }
        self.journal.workspace.clone_from(&req.workspace);
        self.jpath = Some(Journal::path(&state, &native));
        self.journal.busy = None;
        let recovered = self.recover(recovering);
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

    fn open_failed(&self, reason: String) {
        Kit::emit(&AdapterEvent::OpenFailed {
            reason,
            ended: self.alone,
        });
    }

    /// What the harness is told it is, its owner's words or else its name, and
    /// how it sends a file.
    fn standing(&self) -> String {
        let text = self.config.standing_identity.as_ref();
        let text = text.unwrap_or(&self.identity);
        let mut standing = format!("{}\n\n{}", text.trim_end(), crate::files::RULE);
        if let Some(rule) = self.b.standing_rule(&self.kit.args.profile) {
            standing = format!("{standing}\n\n{rule}");
        }
        standing
    }

    /// What the journal shows of the turns the core is recovering.
    fn recover(&mut self, recovering: &[TurnId]) -> Vec<RecoveredTurn> {
        let mut out = Vec::new();
        for t in &mut self.journal.turns {
            if !(recovering.contains(&t.turn) || t.unreported) {
                continue;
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
                    given: None,
                });
            }
        }
        out
    }

    fn prepare(&mut self, turn: TurnId, mut inputs: Vec<TurnInput>, continuity: Option<&str>) {
        if self.jpath.is_none() {
            // The session never opened: nothing is accepted here.
            return refuse(turn, RefusalReason::Unavailable, None);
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
        let prompt = match self.ready(&mut inputs, continuity) {
            Ok(prompt) => prompt,
            Err(e) => {
                eprintln!("native unavailable: {e}");
                let (reason, reset) = self.b.refusal();
                return refuse(turn, reason, reset);
            }
        };
        let mut a = Active::new(turn.clone(), false);
        a.prompt = prompt;
        if inputs.iter().any(render::from_person) {
            a.words.owe();
        }
        a.inputs = inputs;
        self.journal.push(JTurn {
            turn: turn.clone(),
            attempts: a
                .inputs
                .iter()
                .zip(render::inputs(&a.inputs))
                .map(|(i, text)| JAttempt {
                    attempt: i.attempt.clone(),
                    text,
                    steer: false,
                    ack: None,
                })
                .collect(),
            outcome: None,
            given: false,
            unreported: false,
            stopped_early: None,
        });
        self.turn = Some(a);
        if !self.save() {
            // Nothing reaches the harness without its journal entry.
            self.turn = None;
            self.journal.turns.pop();
            return refuse(turn, RefusalReason::Unavailable, None);
        }
        Kit::emit(&AdapterEvent::Prepared { turn });
    }

    fn commit(&mut self, turn: &TurnId) {
        let Some(a) = self.turn.as_mut().filter(|a| &a.id == turn && !a.committed) else {
            return;
        };
        a.committed = true;
        let prompt = a.prompt.clone();
        self.journal.busy = Some(turn.clone());
        if let Some(t) = self.journal.turn(turn) {
            t.given = true;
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

    /// Everything a prompt needs is there: its text. It begins with who the
    /// harness is and what came before this session until the harness showed
    /// that it took a turn, and so has read that: twice is harmless.
    fn ready(
        &mut self,
        inputs: &mut [TurnInput],
        continuity: Option<&str>,
    ) -> Result<String, String> {
        let pictures = self.name_files(inputs)?;
        self.kit.choose_model()?;
        // What waits left in the stream is the old process's, and so before
        // a replacement, as after the calls `revive` makes.
        self.dispatch_left();
        let revived = self.b.revive(&mut self.kit);
        self.dispatch_left();
        revived?;
        self.b.attach(&mut self.kit, inputs)?;
        let owed = !self.journal.taken();
        let seed = self.seed.as_deref().filter(|_| owed);
        let identity = (owed && self.b.identity_in_prompt()).then(|| self.standing());
        let prompt = render::prompt(inputs, seed, identity.as_deref(), continuity);
        self.b.show(&prompt, pictures, false)?;
        Ok(prompt)
    }

    /// Names the files of each message in its text, for a model that opens
    /// them. Returns the pictures.
    fn name_files(&self, inputs: &mut [TurnInput]) -> Result<Vec<Picture>, String> {
        if self.b.opens_files() {
            self.by_reference(inputs);
        }
        let mut pictures = Vec::new();
        for i in inputs.iter_mut().filter(|_| self.b.opens_files()) {
            pictures.extend(crate::files::named(&self.kit.args, i)?);
        }
        Ok(pictures)
    }

    /// A long request of another conversation goes by reference (#1802),
    /// where the model opens files: a harness that cannot read a path gets
    /// the whole text. The files the running turn and these inputs name are
    /// never taken by the cleanup, nor any young enough for a turn to read.
    fn by_reference(&self, inputs: &mut [TurnInput]) {
        let most = self
            .kit
            .args
            .option("inline-request-max")
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::files::INLINE_REQUEST_MAX);
        let dir = self.kit.args.state_dir.join("requests");
        let mut keep: HashSet<PathBuf> = self
            .turn
            .iter()
            .flat_map(|a| a.inputs.iter().chain(&a.steers).chain(&a.waiting))
            .filter_map(|i| crate::files::referenced(&i.text))
            .collect();
        let mut made = false;
        for i in inputs.iter_mut() {
            match crate::files::by_reference(&dir, i, most) {
                Ok(Some(path)) => {
                    keep.insert(path);
                    made = true;
                }
                Ok(None) => {}
                Err(e) => eprintln!("request kept inline: {e}"),
            }
        }
        if made {
            crate::files::prune(
                &dir,
                crate::files::REQUESTS_KEPT,
                crate::files::REQUEST_MIN_AGE,
                &keep,
            );
        }
    }

    fn steer(&mut self, turn: &TurnId, mut input: TurnInput) {
        let running = self.turn.as_mut().filter(|a| &a.id == turn && !a.stopped);
        if let Some(a) = running.filter(|a| a.committed && !a.echoed && self.caps.steer) {
            a.waiting.push(input);
            return;
        }
        // A steer is text: a file it cannot name waits for a turn, which takes it.
        let pictures = self.name_files(std::slice::from_mut(&mut input));
        let text = render::steer(&input);
        let ok = self.caps.steer
            && input.attachments.is_empty()
            && self
                .turn
                .as_ref()
                .is_some_and(|a| &a.id == turn && a.echoed && !a.stopped)
            && pictures.is_ok_and(|p| self.b.show(&text, p, true).is_ok());
        if !ok {
            decline(input.attempt);
            return;
        }
        if let Some(t) = self.journal.turn(turn) {
            t.attempts.push(JAttempt {
                attempt: input.attempt.clone(),
                text: text.clone(),
                steer: true,
                ack: None,
            });
        }
        if !self.save() {
            // Not written to the journal, not written to the harness.
            decline(input.attempt);
            return;
        }
        let sent = self.b.steer(&mut self.kit, &input.attempt, &text);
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
            Kit::emit(&AdapterEvent::Accepted {
                turn: turn.clone(),
                attempt: attempt.clone(),
            });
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

    fn natives(&mut self, events: Vec<Native>) {
        if events.is_empty() {
            return;
        }
        if self.closing.is_some() {
            // Told to whoever asks (`owner`): no core hears the events.
            self.busy = true;
            self.sign_at = Instant::now();
        }
        for e in events {
            self.native(e);
        }
        if let Some(a) = self.turn.as_mut().filter(|a| a.echoed) {
            let turn = a.id.clone();
            for input in std::mem::take(&mut a.waiting) {
                self.steer(&turn, input);
            }
        }
    }

    pub(crate) fn in_turn(&self) -> bool {
        self.turn.as_ref().is_some_and(|a| a.echoed)
    }

    /// The one turn whose background work runs outside any turn, if known.
    fn origin(&self) -> Option<TurnId> {
        self.origin_of(self.woken.len())
    }

    /// The one turn behind the first `n` wakes, if known: none behind no
    /// wake (text with no evidence of its origin stays unattributed).
    fn origin_of(&self, n: usize) -> Option<TurnId> {
        let woken = &self.woken[..n.min(self.woken.len())];
        let first = woken.first()?;
        let one = woken.iter().all(|t| t == first);
        first.clone().filter(|_| one)
    }

    /// How many wakes the pending draft outside any turn accounts for: none
    /// if it has no text, or if it began before any wake (#1846 r6).
    fn draft_evidence(&self) -> usize {
        if self.outside_draft.trim().is_empty() || self.draft_from == 0 {
            0
        } else {
            self.draft_explains.min(self.woken.len())
        }
    }

    fn forget_draft(&mut self) {
        self.outside_draft.clear();
        self.draft_from = 0;
        self.draft_explains = 0;
    }

    /// Text outside any turn: it goes to the journal, then to the core.
    fn late(&mut self, turn: Option<TurnId>, text: &str) {
        if let Some(late) = self.keep_late(turn, text) {
            self.save();
            emit_late(&late);
        }
    }

    /// Puts it in the journal, which is still to be saved. It sends no file:
    /// those it names are told.
    fn keep_late(&mut self, turn: Option<TurnId>, text: &str) -> Option<JLate> {
        let (mut text, named) = names_in(text);
        for named in named {
            let _ = write!(text, "\n{}", self.place(&named).2);
        }
        let late = JLate {
            id: self.kit.next_id("late"),
            turn,
            text: text.trim_start_matches('\n').into(),
        };
        (!late.text.trim().is_empty()).then(|| {
            self.journal.push_late(late.clone());
            late
        })
    }

    /// A file that a text names: its path, its name and what is told of it
    /// where it is not sent.
    fn place(&self, named: &str) -> (PathBuf, String, String) {
        let at = Path::new(&self.journal.workspace);
        // A workspace below a link has another name for the harness.
        let real = at.canonicalize().unwrap_or_default();
        let named = Path::new(named);
        let path = at.join(named.strip_prefix(real).unwrap_or(named));
        let name = path.file_name().unwrap_or(named.as_os_str());
        let name = name.to_string_lossy().into_owned();
        let found = self.workspace.as_ref().map(|w| w.open(&path));
        let told = match found {
            Some(Err(why)) => format!("[Not sent. {name}: {why}. {}]", path.display()),
            _ => crate::files::ready(&name, &path),
        };
        (path, name, told)
    }

    /// The texts that a turn publishes, as the harness gave them: declares the
    /// files they name and takes those lines out. Nothing else names a file.
    fn read(&mut self, mut texts: Vec<ResultPart>) -> Vec<ResultPart> {
        let mut seen = HashSet::new();
        for part in &mut texts {
            let (text, named) = names_in(&part.text);
            part.text = text;
            for named in named {
                let (path, name, told) = self.place(&named);
                if seen.insert(path.clone()) {
                    self.declare(&path, &name, None, told);
                }
            }
        }
        texts.retain(|part| !part.text.trim().is_empty());
        texts
    }

    /// A file goes out with its turn. One made outside any turn is told, as
    /// late text is.
    fn made(&mut self, path: &Path, name: &str, digest: Option<String>) {
        let ready = crate::files::ready(name, path);
        if !self.in_turn() {
            return self.late(self.origin(), &ready);
        }
        self.declare(path, name, digest, ready);
    }

    fn declare(&mut self, path: &Path, name: &str, digest: Option<String>, told: String) {
        let outputs = self.config.outputs.as_ref().map(Path::new);
        let outputs = self
            .output_root
            .as_ref()
            .zip(outputs.and_then(Path::file_name));
        let workspace = self.workspace.as_ref();
        if let Some(a) = self.turn.as_mut() {
            let n = a.files.len();
            let file = crate::files::declare(workspace, outputs, n, path, name, digest);
            a.files.push((told, file));
        }
    }

    /// A turn takes responsibility for the native session (its prompt was
    /// read, or a continuation goes on in the same native turn): what the
    /// session did outside any turn until now is over for the core, its
    /// pending text kept as late text with its attribution, the wakes
    /// behind it retired, and the turn holds the worker from here (#1846 r3,
    /// r4).
    fn take_over_outside(&mut self) {
        if self.outside {
            let explained = self
                .explained
                .max(self.draft_evidence())
                .min(self.woken.len());
            self.outside_over();
            // Only the wakes that text accounted for are consumed: it went
            // to their origin. A wake no text explained yet (the session
            // only thought, wrote nothing, or repeated what it had written
            // before that wake) is still owed and keeps its part in a later
            // report's origin (#1846 r4, r5, r6).
            self.woken.drain(..explained);
            self.explained = 0;
        }
    }

    /// The wakes since the last native result outside a turn are over.
    fn forget_wakes(&mut self) {
        self.woken.clear();
        self.explained = 0;
        self.draft_from = 0;
        self.draft_explains = 0;
    }

    /// What the native session did outside any turn is over.
    fn outside_over(&mut self) {
        let origin = self.origin_of(self.draft_evidence());
        let draft = std::mem::take(&mut self.outside_draft);
        self.forget_draft();
        self.late(origin, &draft);
        self.outside = false;
        self.report_background();
    }

    /// Reports the harness's background work and whether its native session
    /// works outside any turn, when either changed (#1846): until its result
    /// ends that, what the background work found is still being brought back,
    /// and the core replaces no worker meanwhile.
    fn report_background(&mut self) {
        let now = (self.background.clone(), self.outside);
        if self.reported_background.as_ref() != Some(&now) {
            Kit::emit(&AdapterEvent::Background {
                tasks: now.0.clone(),
                outside: now.1,
            });
            self.reported_background = Some(now);
        }
    }

    fn native(&mut self, e: Native) {
        match e {
            Native::Text(draft) if !self.in_turn() => {
                self.seen();
                self.outside = true;
                self.report_background();
                let before = self.outside_draft.trim().to_owned();
                if draft.trim().is_empty() {
                    self.draft_from = 0;
                    self.draft_explains = 0;
                } else {
                    // A new draft begins with the wakes there are now; a
                    // snapshot that adds nothing keeps its evidence: a wake
                    // after its last new byte explains none of it (#1846 r6).
                    if before.is_empty() || !draft.trim().starts_with(&before) {
                        self.draft_from = self.woken.len();
                    }
                    if draft.trim() != before {
                        self.draft_explains = self.woken.len();
                    }
                }
                self.outside_draft = draft;
            }
            Native::Part(text) if !self.in_turn() => {
                self.seen();
                self.outside = true;
                self.report_background();
                // The final form of the pending draft carries its evidence;
                // only bytes it adds are explained by the wakes there are now
                // (#1846 r6).
                let before = self.outside_draft.trim().to_owned();
                let drafted = !before.is_empty();
                let from = if drafted && text.trim().starts_with(&before) {
                    self.draft_from
                } else {
                    self.woken.len()
                };
                let explains = if drafted && text.trim() == before {
                    self.draft_explains
                } else {
                    self.woken.len()
                };
                let n = if from == 0 {
                    0
                } else {
                    explains.min(self.woken.len())
                };
                self.forget_draft();
                self.late(self.origin_of(n), &text);
                if !text.trim().is_empty() {
                    self.explained = self.explained.max(n);
                }
            }
            Native::Elsewhere { tool, text } => {
                let turn = tool.and_then(|t| self.started_by.get(&t).cloned());
                self.late(turn, &text);
            }
            Native::File { path, name, digest } => self.made(&path, &name, digest),
            Native::ToolStart(id) => {
                self.tools.insert(id.clone());
                let turn = if self.in_turn() {
                    self.turn.as_ref().map(|a| a.id.clone())
                } else {
                    self.outside = true;
                    self.report_background();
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
            Native::Working => {
                self.busy = true;
                if !self.in_turn() && !self.outside {
                    self.outside = true;
                    self.report_background();
                }
            }
            Native::Background(tasks) => {
                self.background = tasks;
                self.report_background();
            }
            Native::Woken(tool) => {
                let turn = tool.and_then(|t| self.started_by.get(&t).cloned());
                self.woken.push(turn);
            }
            Native::SteerAck { attempt, answer } => self.steer_answered(&attempt, answer),
            Native::Echoed => {
                if let Some(a) = self.turn.as_mut().filter(|a| a.committed) {
                    a.echoed = true;
                    self.take_over_outside();
                }
            }
            Native::NeverRan => {
                if self.turn.as_ref().is_some_and(|a| !a.echoed) {
                    self.ended(&End::Interrupted);
                }
            }
            Native::DraftsOver => {
                if let Some(a) = self.turn.as_mut().filter(|a| a.echoed) {
                    a.draft.clear();
                } else {
                    self.forget_draft();
                }
            }
            // Outside any turn, the pending draft of an earlier message that
            // no part finalized is provisional and dropped with its evidence,
            // as a draft is replaced in a turn; wakes and the parts written
            // stay (#1846 r7). In a turn its next text replaces the draft.
            Native::MessageStarted => {
                if !self.in_turn() {
                    self.forget_draft();
                }
            }
            Native::Text(draft) => {
                self.seen();
                // An empty chunk is no evidence that the model started.
                if !draft.trim().is_empty() {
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
                self.accept();
                if let Some(a) = self.turn.as_mut() {
                    a.draft.clone_from(&text);
                    a.parts.push(text.clone());
                }
                self.said(&text);
            }
            Native::Aside(text) => {
                self.seen();
                if self.in_turn() && !text.trim().is_empty() {
                    self.accept();
                    if let Some(a) = self.turn.as_mut() {
                        a.draft.clone_from(&text);
                    }
                    self.said(&text);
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
            Native::SteerRead(text) => self.steer_read(&text),
            Native::Work(spend) => {
                if self.in_turn() {
                    self.accept();
                    if let Some(a) = self.turn.as_mut() {
                        a.worked = true;
                        a.spend = spend;
                        Kit::emit(&AdapterEvent::Work {
                            turn: a.id.clone(),
                            spend,
                        });
                    }
                }
            }
            Native::Ended(end) => {
                let of_a_turn = self.in_turn() || self.result_due;
                self.ended(&end);
                self.result_due = false;
                if !of_a_turn {
                    self.forget_wakes();
                }
            }
            Native::Refused(end) => self.refused(end),
            Native::StopHook(token) => self.stop_hook(token),
            Native::Gone => {
                if self.turn.as_ref().is_some_and(|a| a.due.is_some()) {
                    self.ended(&End::Unavailable); // it was given nothing
                } else if self.turn.as_ref().is_some_and(|a| a.committed) {
                    self.end_turn(TurnResult::Uncertain);
                }
                self.tools.clear();
                self.outside_over();
                self.forget_wakes();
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
            Native::Compacted => {
                self.compacted = true;
                let turn = self.turn.as_ref().map(|a| a.id.clone());
                Kit::emit(&AdapterEvent::Compacted { turn });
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

    /// The turn's account refused its prompt before any work.
    fn refused(&mut self, end: End) {
        if self.turn.as_ref().is_none_or(|a| a.stopped) {
            return self.native(Native::Ended(End::Interrupted));
        }
        let end = match self.b.elsewhere(&mut self.kit) {
            Ok(true) => {
                if let Some(a) = self.turn.as_mut() {
                    a.echoed = false; // the new process has not read it
                    a.due = Some(Due::Submit);
                }
                return;
            }
            Ok(false) => end,
            Err(e) => {
                eprintln!("the turn could not change its account: {e}");
                self.no_account()
            }
        };
        self.native(Native::Ended(end));
    }

    /// The end of a turn that no account could take.
    fn no_account(&self) -> End {
        match self.b.refusal() {
            (RefusalReason::Quota, reset) => End::Quota {
                reset,
                worked: false,
            },
            _ => End::Unavailable,
        }
    }

    /// Dispatches, in order, the native messages a wait outside the main loop
    /// left in the stream; other messages stay for the main loop.
    fn dispatch_left(&mut self) {
        let native = |m: &Msg| matches!(m, Msg::Native { .. } | Msg::NativeExit { .. });
        while let Waited::Took(m) = self.kit.wait_msg(Duration::ZERO, native, |_| false) {
            match m {
                Msg::Native { generation, value } => {
                    self.trace(&value);
                    let events = self.b.translate(&mut self.kit, generation, value);
                    self.natives(events);
                }
                Msg::NativeExit { generation } => {
                    let events = self.b.exited(&mut self.kit, generation);
                    self.natives(events);
                }
                _ => {}
            }
        }
    }

    /// Nothing waits any more: a prompt that is due goes out, in a process
    /// that the session's lock names. A Stop would have ended its turn; a
    /// continuation goes only to the goal it was granted for, as it is now.
    fn give(&mut self) {
        let Some(a) = self.turn.as_mut() else { return };
        let Some(due) = a.due.take() else { return };
        let prompt = a.prompt.clone();
        let goal = &self.goal;
        let current = a.granted.is_none_or(|revision| {
            goal.revision == revision && goal.status == Some(GoalStatus::Active)
        });
        let end = match due {
            Due::Hook(token, here) if current && here => {
                a.echoed = true; // the answer is all that it needs
                self.take_over_outside();
                return self.b.answer_stop(&mut self.kit, &token, Some(&prompt));
            }
            Due::Hook(token, _) => {
                // The native turn ends; a continuation goes on in a new
                // process, on the account the session has now.
                self.b.answer_stop(&mut self.kit, &token, None);
                if !current {
                    return self.native(Native::Ended(End::Unavailable));
                }
                self.b.kill(&mut self.kit);
                if let Err(e) = self.b.revive(&mut self.kit) {
                    eprintln!("the continuation has no harness: {e}");
                    let end = self.no_account();
                    return self.native(Native::Ended(end));
                }
                // Bringing the process authorizes nothing: the prompt is due
                // again, given once what came meanwhile is handled.
                if let Some(a) = self.turn.as_mut() {
                    a.due = Some(Due::Submit);
                }
                return;
            }
            Due::Submit if !current => End::Unavailable,
            Due::Submit => {
                let known = self.record_natives().map_err(|e| format!("lock: {e}"));
                let Err(e) = known.and_then(|()| self.b.submit(&mut self.kit, &prompt)) else {
                    return;
                };
                eprintln!("the turn's new harness is ended: {e}");
                self.b.kill(&mut self.kit);
                End::Unavailable
            }
        };
        self.native(Native::Ended(end));
    }

    /// A message of the turn is complete: the core may deliver it now.
    fn said(&mut self, text: &str) {
        let Some(a) = self.turn.as_mut() else { return };
        a.progress_pending = false;
        let number = a.words.said();
        let (text, _) = names_in(text);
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
        let at_read = answer == SteerAnswer::Joined && self.b.reports_steer_reads();
        let Some(a) = self.turn.as_mut() else { return };
        let Some(i) = a.steers.iter().position(|s| &s.attempt == attempt) else {
            return;
        };
        let steer = a.steers.remove(i);
        let unread = answer != SteerAnswer::Declined
            && render::from_person(&steer)
            && a.words
                .steered(render::steer(&steer), attempt.clone(), at_read);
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
            unread,
        });
        if let Some(token) = stop {
            self.stop_hook(token);
        } else if over {
            self.ended(&End::Completed);
        }
    }

    fn flush_progress(&mut self, force: bool) {
        let Some(a) = self.turn.as_mut().filter(|a| a.progress_pending) else {
            return;
        };
        if !force && a.progress_at.is_some_and(|t| t.elapsed() < PROGRESS_EVERY) {
            return;
        }
        a.progress_pending = false;
        a.progress_at = Some(Instant::now());
        let text = crate::files::draft(&a.draft);
        if !text.trim().is_empty() {
            let turn = a.id.clone();
            Kit::emit(&AdapterEvent::Progress { turn, text });
        }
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
            files: Vec::new(),
            parts: result_parts(parts.into_iter()),
        }
    }

    fn ended(&mut self, end: &End) {
        if let End::Incomplete(stopped) = end {
            // It completed; the core is told why it is short (#1637).
            if let Some(a) = self.turn.as_mut().filter(|a| a.echoed) {
                a.stopped_early = Some(stopped.clone());
            }
            return self.ended(&End::Completed);
        }
        self.tools.clear();
        // A terminal outcome ends what the native session did outside any
        // turn too, also one with no second Stop hook (an error) after a
        // turn took that work over (#1846 r3).
        if !self.in_turn() || self.outside {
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
                parts: Vec::new(), // what it had written: `end_turn`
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

    fn end_turn(&mut self, mut result: TurnResult) {
        let texts = match (&mut result, &self.turn) {
            (TurnResult::Completed { parts, .. }, _) => std::mem::take(parts),
            (_, Some(a)) => a.written(),
            _ => return,
        };
        let texts = self.read(texts);
        let Some(a) = self.turn.take() else { return };
        for input in a.waiting {
            decline(input.attempt);
        }
        if let TurnResult::Completed { parts, .. }
        | TurnResult::Interrupted {
            cause: InterruptCause::Requested,
            parts,
        } = &mut result
        {
            *parts = texts;
        }
        // Only a completed turn that nobody stopped carries files; the others'
        // are told, and the journal has that with the outcome.
        let mut told = Vec::new();
        if let TurnResult::Completed { files, .. } = &mut result
            && !a.stopped
        {
            files.extend(a.files.into_iter().map(|(_, f)| f));
        } else {
            for (text, _) in a.files {
                told.extend(self.keep_late(Some(a.id.clone()), &text));
            }
        }
        self.stop_by = None;
        self.closing = self.closing.map(|_| Instant::now());
        self.result_due = a.echoed;
        let silent = self.closing.is_some();
        let stopped_early = a
            .stopped_early
            .filter(|_| matches!(result, TurnResult::Completed { .. }));
        if let Some(t) = self.journal.turn(&a.id) {
            t.outcome = Some(result.clone());
            t.stopped_early.clone_from(&stopped_early);
            t.unreported = silent;
        }
        self.journal.busy = None;
        self.save();
        if !silent {
            Kit::emit(&AdapterEvent::Outcome {
                turn: a.id.clone(),
                result,
                ran_tool: Some(a.worked),
                stopped_early,
            });
        }
        told.iter().for_each(emit_late);
    }

    /// The stop hook: the native turn is ending. The outcome is written,
    /// then the core is asked before any native continuation (J5/J7).
    fn stop_hook(&mut self, token: String) {
        // Queued steers run next in this native session: let it stop. After
        // the turn's end the hook waits for their answers.
        if let Some(a) = self.turn.as_mut().filter(|a| !a.steers.is_empty()) {
            if a.ended {
                a.stop = Some(token);
            } else {
                self.b.answer_stop(&mut self.kit, &token, None);
            }
            return;
        }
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
        // A turn whose prompt has not reached the model yet is the next one;
        // the hook belongs to the turn that already ended. The core is still
        // asked (it refuses while that turn is pending).
        if self.in_turn() && (asks || !self.b.result_follows_stop()) {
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

    /// Asks the core whether the native session continues its goal.
    fn ask_to_continue(&mut self, token: String) {
        let request = RequestId::new(self.kit.next_id("continue"));
        self.hook = Some((token, request.clone(), self.rev_seen));
        Kit::emit(&AdapterEvent::ContinuationRequest {
            request,
            goal_revision: self.rev_seen,
        });
    }

    fn continuation(&mut self, request: &RequestId, decision: ContinuationDecision) {
        let Some((token, _, revision)) = self.hook.take_if(|(_, r, _)| r == request) else {
            return;
        };
        match decision {
            ContinuationDecision::Continue { turn, .. } if self.turn.is_some() => {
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
            ContinuationDecision::Continue { turn, continuity } => {
                self.journal.push(JTurn {
                    turn: turn.clone(),
                    attempts: Vec::new(),
                    outcome: None,
                    given: true,
                    unreported: false,
                    stopped_early: None,
                });
                self.journal.busy = Some(turn.clone());
                let mut a = Active::new(turn.clone(), true);
                // The objective in full on the first continuation of this
                // worker, on a new revision and after a compaction; else its
                // revision only (#1802).
                let full = continuity.is_some()
                    || self.compacted
                    || self.goal_told != Some(self.goal.revision);
                a.prompt = render::continuation(&self.goal, full, continuity.as_deref());
                self.goal_told = Some(self.goal.revision);
                self.compacted = false;
                a.granted = Some(revision);
                self.turn = Some(a);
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
                let here = self.b.continues_here(&mut self.kit);
                if let Some(a) = self.turn.as_mut() {
                    a.echoed = false;
                    a.due = Some(Due::Hook(token, here));
                }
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
            "goal_wait" => match goal_wait(args) {
                Ok(op) => op,
                Err(why) => {
                    let _ = reply.send(json!({ "ok": false, "text": why }));
                    return;
                }
            },
            "create_topic" => ControllerOp::CreateTopic { name: s("name") },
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

#[cfg(test)]
mod tests {
    use daimon_core::contract::{ControllerOp, WaitCondition};
    use serde_json::json;

    use super::goal_wait;
    use super::{Active, Backend, Driver, Due, End, Kit, Native, OpenReq, driver};
    use daimon_core::contract::Capabilities;
    use daimon_core::ids::TurnId;
    use serde_json::Value;
    use std::collections::VecDeque;
    use std::sync::mpsc;

    /// A harness that does nothing: the driver's own decisions are tested.
    struct Stub;

    impl Backend for Stub {
        fn harness(&self) -> &'static str {
            "stub"
        }
        fn capabilities(&self, _profile: &str) -> Option<Capabilities> {
            Some(Capabilities::default())
        }
        fn open(&mut self, _kit: &mut Kit, _req: &OpenReq) -> Result<String, String> {
            Ok(String::new())
        }
        fn revive(&mut self, _kit: &mut Kit) -> Result<(), String> {
            Ok(())
        }
        fn submit(&mut self, _kit: &mut Kit, _text: &str) -> Result<(), String> {
            Ok(())
        }
        fn interrupt(&mut self, _kit: &mut Kit) {}
        fn translate(&mut self, _kit: &mut Kit, _generation: u64, _value: Value) -> Vec<Native> {
            Vec::new()
        }
        fn exited(&mut self, _kit: &mut Kit, _generation: u64) -> Vec<Native> {
            Vec::new()
        }
        fn relocate(&mut self, _kit: &mut Kit, _workspace: &str) -> Result<(), String> {
            Ok(())
        }
        fn shutdown(&mut self, _kit: &mut Kit) {}
        fn kill(&mut self, _kit: &mut Kit) {}
    }

    fn idle() -> Driver<Stub> {
        let (tx, rx) = mpsc::channel();
        let kit = Kit {
            args: super::Args::default(),
            tx,
            rx,
            backlog: VecDeque::new(),
            started: Vec::new(),
            generation: 0,
            seq: 0,
            version: String::new(),
            from_person: false,
            native_home: None,
            wanted_model: None,
        };
        driver(Stub, kit, Capabilities::default())
    }

    fn told_outside(d: &Driver<Stub>) -> Option<bool> {
        d.reported_background.as_ref().map(|(_, outside)| *outside)
    }

    /// The review's parser probe, at the driver (#1846 r3): the native
    /// session starts a message and thinks, outside any turn, before any
    /// text or tool. That is native work, told to the core at once; a
    /// keep-alive alone is not.
    #[test]
    fn native_work_before_its_first_text_is_told_outside() {
        let mut d = idle();
        d.native(Native::Busy);
        assert_eq!(
            told_outside(&d),
            Some(false),
            "a keep-alive is not native work"
        );
        d.native(Native::Working);
        assert_eq!(told_outside(&d), Some(true));
        d.native(Native::Ended(End::Completed));
        assert_eq!(told_outside(&d), Some(false));
    }

    /// The review's goal-hook finding (#1846 r3): the native session works
    /// outside any turn, then a continuation goes on in that same native
    /// turn. It takes the hold over at once, its pending text kept; a native
    /// result with no second hook (an error too) leaves nothing held.
    #[test]
    fn a_continuation_takes_over_the_outside_hold() {
        for end in [End::Completed, End::Failed("boom".into())] {
            let mut d = idle();
            d.native(Native::Working);
            d.native(Native::Text("checking the output".into()));
            assert_eq!(told_outside(&d), Some(true));
            let mut a = Active::new(TurnId::new("t2"), true);
            a.echoed = false;
            a.due = Some(Due::Hook("token".into(), true));
            d.turn = Some(a);
            d.give();
            assert_eq!(told_outside(&d), Some(false), "not taken over");
            assert!(d.outside_draft.is_empty(), "its pending text was not kept");
            // Something outside slipped in after all; the result ends it.
            d.outside = true;
            d.native(Native::Ended(end.clone()));
            assert!(!d.outside, "{end:?}: the hold outlived the continuation");
        }
    }

    /// The review's attribution probe (#1846 r4), through both takeover
    /// paths: tool 1 of T1 wakes the session, which writes part of its
    /// report; T2 takes over, starts tool 2 and completes; tool 2 wakes the
    /// session, which writes its own report. Each report goes to its own
    /// turn: the first wake is retired with the text it explained.
    #[test]
    fn each_background_report_keeps_its_own_turn_after_a_takeover() {
        for hook in [true, false] {
            let mut d = idle();
            d.started_by.insert("tool1".into(), TurnId::new("t1"));
            d.native(Native::Woken(Some("tool1".into())));
            d.native(Native::Text("the first report so far".into()));
            if hook {
                let mut a = Active::new(TurnId::new("t2"), true);
                a.echoed = false;
                a.due = Some(Due::Hook("token".into(), true));
                d.turn = Some(a);
                d.give();
            } else {
                let mut a = Active::new(TurnId::new("t2"), false);
                a.committed = true;
                d.turn = Some(a);
                d.native(Native::Echoed);
            }
            d.native(Native::ToolStart("tool2".into()));
            d.native(Native::Ended(End::Completed));
            d.native(Native::Woken(Some("tool2".into())));
            d.native(Native::Text("the second report".into()));
            d.native(Native::Ended(End::Completed));
            let lates: Vec<_> = d
                .journal
                .late
                .iter()
                .map(|l| (l.turn.as_ref().map(|t| t.0.clone()), l.text.clone()))
                .collect();
            assert_eq!(
                lates,
                [
                    (
                        Some("t1".to_string()),
                        "the first report so far".to_string()
                    ),
                    (Some("t2".to_string()), "the second report".to_string())
                ],
                "hook {hook}"
            );
        }
    }

    /// A wake whose report has not begun yet is not consumed by a takeover
    /// (journey J16 `wake=early`): it is still owed, and keeps deciding the
    /// report's origin.
    #[test]
    fn a_takeover_keeps_a_wake_whose_report_has_not_begun() {
        let mut d = idle();
        d.started_by.insert("tool1".into(), TurnId::new("t1"));
        d.native(Native::Woken(Some("tool1".into())));
        let mut a = Active::new(TurnId::new("t2"), false);
        a.committed = true;
        d.turn = Some(a);
        d.native(Native::Echoed);
        assert_eq!(d.woken, [Some(TurnId::new("t1"))]);
    }

    /// The review's wake probe (#1846 r5), through both takeover paths:
    /// T1's tool wakes the session, which only thinks (or writes an empty
    /// chunk, or nothing) before T2 takes over; T2 starts tool 2 and
    /// completes; tool 2 wakes the session, which reports "Only B". T1's
    /// wake was explained by no text, so both turns may be that report's
    /// origin: it is kept unattributed, never given to T2's audience. A
    /// wake that real text explained is retired with it.
    #[test]
    fn a_wake_no_text_explained_survives_a_takeover() {
        type Before = fn(&mut Driver<Stub>);
        let rows: [(&str, Before, Option<&str>); 5] = [
            (
                "wake alone",
                |d| d.native(Native::Woken(Some("tool1".into()))),
                None,
            ),
            (
                "wake, then thinking",
                |d| {
                    d.native(Native::Woken(Some("tool1".into())));
                    d.native(Native::Working);
                },
                None,
            ),
            (
                "wake, then an empty chunk",
                |d| {
                    d.native(Native::Woken(Some("tool1".into())));
                    d.native(Native::Text(String::new()));
                },
                None,
            ),
            (
                "a written part for T0, then T1's wake",
                |d| {
                    d.native(Native::Woken(Some("tool0".into())));
                    d.native(Native::Part("for T0".into()));
                    d.native(Native::Woken(Some("tool1".into())));
                },
                None,
            ),
            (
                "wake, then a written part for T1",
                |d| {
                    d.native(Native::Woken(Some("tool1".into())));
                    d.native(Native::Part("for T1".into()));
                },
                Some("t2"),
            ),
        ];
        for (name, before, origin) in rows {
            for hook in [true, false] {
                let mut d = idle();
                d.started_by.insert("tool0".into(), TurnId::new("t0"));
                d.started_by.insert("tool1".into(), TurnId::new("t1"));
                before(&mut d);
                if hook {
                    let mut a = Active::new(TurnId::new("t2"), true);
                    a.echoed = false;
                    a.due = Some(Due::Hook("token".into(), true));
                    d.turn = Some(a);
                    d.give();
                } else {
                    let mut a = Active::new(TurnId::new("t2"), false);
                    a.committed = true;
                    d.turn = Some(a);
                    d.native(Native::Echoed);
                }
                d.native(Native::ToolStart("tool2".into()));
                d.native(Native::Ended(End::Completed));
                d.native(Native::Woken(Some("tool2".into())));
                d.native(Native::Text("Only B".into()));
                d.native(Native::Ended(End::Completed));
                let of = |text: &str| {
                    let found = d.journal.late.iter().find(|l| l.text == text);
                    found.map(|l| l.turn.as_ref().map(|t| t.0.clone()))
                };
                assert_eq!(
                    of("Only B"),
                    Some(origin.map(String::from)),
                    "{name}, hook {hook}"
                );
                if name.contains("T0") {
                    assert_eq!(of("for T0"), Some(Some("t0".into())), "{name}");
                }
                if name.contains("part for T1") {
                    assert_eq!(of("for T1"), Some(Some("t1".into())), "{name}");
                }
            }
        }
    }

    /// The review's later-wake probe (#1846 r6), through both takeover
    /// paths: the session writes a draft ("already here") after T0's wake,
    /// or before any wake; T1's wake comes after its last byte, and then the
    /// session writes no more, repeats the same cumulative snapshot,
    /// finalizes exactly that text (also after a repeated snapshot, as the
    /// Claude parser gives it), or drops the draft. No new text answers T1,
    /// so its wake stays owed: the earlier draft keeps its own origin (T0,
    /// or none without a wake before it), and the later "Only B" of T2 is
    /// kept unattributed.
    #[test]
    fn a_wake_after_the_draft_changes_neither_its_origin_nor_what_it_retires() {
        type Then = fn(&mut Driver<Stub>);
        let rows: [(&str, Then); 5] = [
            ("no more text", |_| {}),
            ("the same snapshot", |d| {
                d.native(Native::Text("already here".into()));
            }),
            ("a part identical to the draft", |d| {
                d.native(Native::Part("already here".into()));
            }),
            ("the same snapshot, then an identical part", |d| {
                d.native(Native::Text("already here".into()));
                d.native(Native::Part("already here".into()));
            }),
            ("drafts over", |d| d.native(Native::DraftsOver)),
        ];
        let mut wrong = Vec::new();
        for t0 in [true, false] {
            for (name, then) in rows {
                for hook in [true, false] {
                    let mut d = idle();
                    d.started_by.insert("tool0".into(), TurnId::new("t0"));
                    d.started_by.insert("tool1".into(), TurnId::new("t1"));
                    if t0 {
                        d.native(Native::Woken(Some("tool0".into())));
                    }
                    d.native(Native::Working);
                    d.native(Native::Text("already here".into()));
                    d.native(Native::Woken(Some("tool1".into())));
                    d.native(Native::Working);
                    then(&mut d);
                    if hook {
                        let mut a = Active::new(TurnId::new("t2"), true);
                        a.echoed = false;
                        a.due = Some(Due::Hook("token".into(), true));
                        d.turn = Some(a);
                        d.give();
                    } else {
                        let mut a = Active::new(TurnId::new("t2"), false);
                        a.committed = true;
                        d.turn = Some(a);
                        d.native(Native::Echoed);
                    }
                    d.native(Native::ToolStart("tool2".into()));
                    d.native(Native::Ended(End::Completed));
                    d.native(Native::Woken(Some("tool2".into())));
                    d.native(Native::Text("Only B".into()));
                    d.native(Native::Ended(End::Completed));
                    let of = |text: &str| -> Vec<Option<String>> {
                        let lates = d.journal.late.iter().filter(|l| l.text == text);
                        lates
                            .map(|l| l.turn.as_ref().map(|t| t.0.clone()))
                            .collect()
                    };
                    let case = format!("t0 {t0}, {name}, hook {hook}");
                    let earlier: Vec<_> = if name == "drafts over" {
                        Vec::new()
                    } else {
                        vec![t0.then(|| "t0".to_string())]
                    };
                    let got = (of("already here"), of("Only B"));
                    if got != (earlier.clone(), vec![None]) {
                        wrong.push(format!(
                            "{case}: {got:?}, not {:?}",
                            (earlier, [None::<String>])
                        ));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The late texts outside any turn, by text: each with its turn.
    fn lates(d: &Driver<Stub>) -> Vec<(String, Option<String>)> {
        let late = d.journal.late.iter();
        late.map(|l| (l.text.clone(), l.turn.as_ref().map(|t| t.0.clone())))
            .collect()
    }

    /// A driver idle outside any turn: T0's wake if `t0`, then a top-level
    /// message drafts "already here", then T1's wake, after its last byte.
    fn drafted_then_woken(t0: bool) -> Driver<Stub> {
        let mut d = idle();
        d.started_by.insert("tool0".into(), TurnId::new("t0"));
        d.started_by.insert("tool1".into(), TurnId::new("t1"));
        if t0 {
            d.native(Native::Woken(Some("tool0".into())));
        }
        d.native(Native::MessageStarted);
        d.native(Native::Working);
        d.native(Native::Text("already here".into()));
        d.native(Native::Woken(Some("tool1".into())));
        d
    }

    /// The review's closing probe (#1846 r7), as the Claude parser now
    /// gives each path: an assistant frame then the result; the Stop hook's
    /// last message (no assistant frame) then the result; the result alone.
    /// The final part is attributed with its draft's evidence before the
    /// drafts' end drops it: T0, or nobody without T0's wake, never T1.
    #[test]
    fn every_closing_path_attributes_the_final_part_with_its_drafts_evidence() {
        let part = || Native::Part("already here".into());
        let paths: [(&str, Vec<Native>); 3] = [
            (
                "assistant, then result",
                vec![part(), Native::DraftsOver, Native::Ended(End::Completed)],
            ),
            (
                "stop hook, then result",
                vec![
                    part(),
                    Native::DraftsOver,
                    Native::StopHook("h1".into()),
                    Native::DraftsOver,
                    Native::Ended(End::Completed),
                ],
            ),
            (
                "result alone",
                vec![part(), Native::DraftsOver, Native::Ended(End::Completed)],
            ),
        ];
        for t0 in [true, false] {
            for (name, events) in &paths {
                let mut d = drafted_then_woken(t0);
                for e in events.clone() {
                    d.native(e);
                }
                let origin = t0.then(|| "t0".to_string());
                assert_eq!(
                    lates(&d),
                    [("already here".to_string(), origin)],
                    "t0 {t0}, {name}"
                );
            }
        }
    }

    /// The review's message probe (#1846 r7): after the draft and T1's wake,
    /// a new top-level message writes the same words, or fresh ones, and its
    /// assistant frame finalizes them. Equal words in another message are
    /// not the first message's evidence: both wakes are outstanding (None),
    /// or only T1's (T1).
    #[test]
    fn a_new_message_with_the_same_words_does_not_inherit_the_earlier_turn() {
        for t0 in [true, false] {
            for text in ["already here", "fresh text"] {
                let mut d = drafted_then_woken(t0);
                d.native(Native::MessageStarted);
                d.native(Native::Working);
                d.native(Native::Text(text.into()));
                d.native(Native::Part(text.into()));
                d.native(Native::DraftsOver);
                d.native(Native::Ended(End::Completed));
                let origin = (!t0).then(|| "t1".to_string());
                assert_eq!(lates(&d), [(text.to_string(), origin)], "t0 {t0}, {text}");
            }
        }
    }

    /// The adversarial pass over the other ways a draft ends (#1846 r7).
    #[test]
    fn a_draft_ends_with_its_own_evidence_however_it_ends() {
        let t0 = || Some("t0".to_string());
        // Extended after T1's wake: the bytes it adds may be T1's.
        let mut d = drafted_then_woken(true);
        d.native(Native::Text("already here, and more".into()));
        d.native(Native::Part("already here, and more".into()));
        d.native(Native::Ended(End::Completed));
        assert_eq!(
            lates(&d),
            [("already here, and more".into(), None)],
            "extended"
        );
        // A genuine discard: no part, so nothing is written, and the wakes stay.
        let mut d = drafted_then_woken(true);
        d.native(Native::DraftsOver);
        d.native(Native::Ended(End::Completed));
        assert!(lates(&d).is_empty(), "discarded: {:?}", lates(&d));
        // Interrupted: the draft is kept with its own evidence.
        let mut d = drafted_then_woken(true);
        d.native(Native::Ended(End::Interrupted));
        assert_eq!(lates(&d), [("already here".into(), t0())], "interrupted");
        // A new message that writes nothing drops the old draft, not the wakes:
        // the next report has both behind it.
        let mut d = drafted_then_woken(true);
        d.native(Native::MessageStarted);
        d.native(Native::Part("Only B".into()));
        d.native(Native::Ended(End::Completed));
        assert_eq!(lates(&d), [("Only B".into(), None)], "a new message");
        // A part already written keeps its turn across a later message.
        let mut d = drafted_then_woken(true);
        d.native(Native::Part("already here".into()));
        d.native(Native::MessageStarted);
        d.native(Native::Text("Only B".into()));
        d.native(Native::Ended(End::Completed));
        assert_eq!(
            lates(&d),
            [("already here".into(), t0()), ("Only B".into(), None)],
            "parts kept"
        );
    }

    /// In a turn, a new message changes nothing of the turn's answer: its
    /// drafts and parts are the turn's, as before (#1846 r7).
    #[test]
    fn a_message_boundary_in_a_turn_keeps_its_answer() {
        let mut d = idle();
        let mut a = Active::new(TurnId::new("t2"), false);
        a.committed = true;
        d.turn = Some(a);
        d.native(Native::Echoed);
        d.native(Native::MessageStarted);
        d.native(Native::Text("first".into()));
        d.native(Native::Part("first".into()));
        d.native(Native::MessageStarted);
        d.native(Native::Text("second".into()));
        d.native(Native::Part("second".into()));
        d.native(Native::DraftsOver);
        let daimon_core::model::TurnResult::Completed { parts, .. } = d.completed() else {
            panic!("not completed")
        };
        let texts: Vec<_> = parts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["first", "second"]);
        assert!(lates(&d).is_empty());
    }

    /// A person's turn whose prompt the native session read takes the hold
    /// over the same way.
    #[test]
    fn a_read_prompt_takes_over_the_outside_hold() {
        let mut d = idle();
        d.native(Native::Text("still writing".into()));
        assert_eq!(told_outside(&d), Some(true));
        let mut a = Active::new(TurnId::new("t3"), false);
        a.committed = true;
        d.turn = Some(a);
        d.native(Native::Echoed);
        assert_eq!(told_outside(&d), Some(false));
    }

    #[test]
    fn goal_wait_takes_one_condition_and_no_command() {
        let op =
            goal_wait(&json!({ "reason": "CI", "unit": "ci.service", "deadline_seconds": 60 }));
        assert_eq!(
            op,
            Ok(ControllerOp::GoalWait {
                reason: "CI".into(),
                on: WaitCondition::Unit {
                    unit: "ci.service".into(),
                    user: false
                },
                deadline_ms: Some(60_000),
                every_ms: None,
            })
        );
        assert!(goal_wait(&json!({ "reason": "x", "command": ["gh", "pr", "checks"] })).is_err());
        assert!(goal_wait(&json!({ "reason": "x", "seconds": 5, "file": "/a" })).is_err());
    }
}
