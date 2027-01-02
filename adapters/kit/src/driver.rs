//! The contract loop shared by every production adapter.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use daimon_core::contract::{
    AdapterConfig, AdapterEvent, CONTRACT_VERSION, Capabilities, ContinuationDecision,
    ControllerOp, ControllerReply, Descriptor, GoalView, HoldCondition, Holder, IdentityCheck,
    PersonMessage, ProbeResult, ProjectContext, RecoveredTurn, Request, SteerAck, TaskEnded,
    TopicGoalChange, TurnInput, WaitCondition,
};
use daimon_core::files::Root;
use daimon_core::ids::{AttemptId, ConversationId, RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    ConsultScope, EarlyStop, GoalStatus, InterruptCause, RefusalReason, ReportState, ResultPart,
    Spend, TurnFile, TurnResult, Visibility,
};
use daimon_core::process::ProcessId;
use serde_json::{Value, json};

use crate::args::{self, Args, Mode};
use crate::files::{Picture, names_in};
use crate::journal::{JAttempt, JLate, JTurn, Journal};
use crate::words::{Asked, Words};
use crate::{bridge, launch, mcp, render};

mod halt;
pub use halt::Runs;
mod owner;
mod rest;

const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// After the core went away, what the session writes outside any turn has
/// this long to end; a running turn is kept until it ends (`owner`).
const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// How what a worker left behind ended. Some harnesses do not end with them
/// every process of a command.
const CUT: &str = "lost: the process that ran it ended while nobody was here to be told, so it was cut, or goes on with nobody to tell its end";
/// A journal that could not be written is tried again after this, then after
/// twice that, up to the longest wait.
const SAVE_AGAIN: Duration = Duration::from_millis(200);
const SAVE_AGAIN_MAX: Duration = Duration::from_secs(5);
/// How often a turn that works in silence is told to the core as alive
/// (`--option alive-every-ms`): well below any turn deadline.
const ALIVE_EVERY: Duration = Duration::from_secs(30);

/// How much of what a compaction lost the harness was handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handed {
    /// Nothing, and nothing will be: why, in words.
    Nothing(&'static str),
    /// Not all yet, or not known: the last of it is told by
    /// [`Native::RestoreTaken`] or [`Msg::Taken`].
    Underway,
    /// All of it.
    All,
}

/// A message to the adapter loop.
#[expect(
    clippy::large_enum_variant,
    reason = "one message at a time, moved once: boxing it gains nothing"
)]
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
    /// The hook helper gave the harness what a compaction lost, under this
    /// token.
    Taken(String),
    /// A helper's request on the bridge socket.
    Bridge {
        /// The request.
        request: Value,
        /// Where its reply goes.
        reply: Sender<Value>,
    },
}

/// How a wait outside the main loop ended ([`Kit::wait_msg`]).
#[expect(
    clippy::large_enum_variant,
    reason = "one message at a time, moved once: boxing it gains nothing"
)]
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

/// One task the harness runs in the background.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BackgroundTask {
    /// The harness's id of it; empty where it gives none.
    pub id: String,
    /// How the harness describes it.
    pub what: String,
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
    /// commentary, Claude's notes between tool calls).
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
    /// The harness began a turn by itself, or a subagent did.
    Own,
    /// Background work woke the native session: the tool that started it,
    /// where the harness names it.
    Woken(Option<String>),
    /// The harness gave the model the end of this background task to read, by
    /// its id. The core is told that it is being read, and that it was once
    /// the native turn that read it completed.
    Told(String),
    /// The harness's own background work now, as it describes each task;
    /// empty when none is left. The core parks a goal that would continue
    /// while some is pending, and its end wakes the goal.
    Background(Vec<BackgroundTask>),
    /// One of those tasks ended, as the harness said it, and the ones left.
    TaskEnded {
        /// How it ended, named as it was described.
        ended: TaskEnded,
        /// The harness tells it to the subagent that started the task: the
        /// conversation is told of that subagent's own end instead.
        heard: bool,
        /// What is left.
        tasks: Vec<BackgroundTask>,
    },
    /// What the turn answers may be short of its end (#1637), whichever way it
    /// then ends.
    StoppedEarly(EarlyStop),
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
    /// The harness began to compact its context, or left it (1.33).
    Compacting(bool),
    /// The harness compacted its context by itself (1.13, #1802): earlier
    /// messages are now its own summary.
    Compacted,
    /// It compacted, told by [`Native::Compacted`], and waits before its
    /// model goes on for what that lost; answer with
    /// [`Backend::answer_restore`].
    RestoreAsk(String),
    /// All of that answer was handed to the harness.
    RestoreTaken(String),
    /// It compacted, and does not wait although it could: why, in words. The
    /// next prompt carries what that lost.
    NotRestored(&'static str),
    /// How much of the account's usage windows is used, as the harness hears
    /// it from its provider (an entry's `/status`).
    Usage(Vec<UsageWindow>),
    /// How many tokens of its context window the session uses, as the harness
    /// told at the end of a turn (an entry's `/status`).
    Context {
        /// What the last message of the model read and wrote.
        used: u64,
        /// The window of that model.
        window: u64,
    },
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
    /// The profile's name in the owner's list ([`crate::HARNESSES`]) and for
    /// the labels: the kit asks for it here, once, for every use.
    fn listed_as(&self, _profile: &str) -> &'static str {
        self.harness()
    }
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
    /// `--check-config` asks it before an entry keeps a person's choice.
    fn check_options(&self, _args: &Args) -> Result<(), String> {
        Ok(())
    }
    /// Whether the account this runs on may be one of the pool that others
    /// share, though no pool is given (`account-pool`): `--check-config` tells
    /// the entry, which gives it fewer automatic turns.
    fn may_share_an_account(&self) -> bool {
        false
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
    /// The last opening failed as the harness says that its account does not
    /// serve: it is not signed in.
    fn no_account(&self) -> bool {
        false
    }
    /// Before a turn: restarts a native process that went away, or one that
    /// runs another model than the option `model` names now.
    fn revive(&mut self, kit: &mut Kit) -> Result<(), String>;
    /// The account in use refused the prompt: brings the session, and what was
    /// attached to the prompt, to another one. False where there is none.
    fn elsewhere(&mut self, _kit: &mut Kit) -> Result<bool, String> {
        Ok(false)
    }
    /// The harness keeps a prompt that was refused in its session's history,
    /// so its model reads it again beside the one that is given next.
    fn keeps_refused(&self) -> bool {
        false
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
    /// The text shown last is not written after all: the journal could not
    /// record it.
    fn withhold(&mut self) {}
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
    /// Everything the harness runs now, whoever started it (contract 1.15,
    /// `halt`). What it does not know to be over is at work.
    fn runs(&mut self, _kit: &mut Kit) -> Runs {
        Runs {
            works: Some("the harness does not say what it runs".into()),
            ..Runs::default()
        }
    }
    /// Whether the harness runs this program for itself, below its own
    /// process: no work of a turn.
    fn runs_program(&self, _kit: &Kit, _exe: &Path) -> bool {
        false
    }
    /// Whether the harness runs behind a program of this adapter's: what
    /// that one starts is the harness.
    fn bridged(&self, _kit: &Kit) -> bool {
        false
    }
    /// Stops whatever turn the harness runs by itself.
    fn halt(&mut self, kit: &mut Kit) {
        self.interrupt(kit);
    }
    /// Where the harness keeps this native session's transcript, once known.
    /// The kit tells the core after the open and after each turn, when it
    /// changed ([`AdapterEvent::Transcript`]).
    fn transcript(&self, _kit: &Kit) -> Option<String> {
        None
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
    /// Whether the native process that serves now gives its own subagents
    /// what [`Kit::project`] says (a `SubagentStart` hook it runs).
    fn gives_subagents(&self) -> bool {
        false
    }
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
    /// Where the continuation granted at a stop hook goes. What can take
    /// long is done here, before the kit handles what came meanwhile and
    /// gives the continuation.
    fn continues(&mut self, _kit: &mut Kit) -> Continues {
        Continues::AtTheHook
    }
    /// The hook let the native turn end: waits for its end, which is nobody's
    /// in the core, so that the process takes a prompt. False: it ended.
    fn native_turn_over(&mut self, _kit: &mut Kit) -> bool {
        true
    }
    /// What the harness can say of what a quota cut stopped, for the next
    /// prompt: it follows the kit's own note of it. Empty: nothing.
    fn after_quota(&self) -> String {
        String::new()
    }
    /// Answers a stop hook: continue with `prompt`, or let the turn end.
    fn answer_stop(&mut self, _kit: &mut Kit, _token: &str, _prompt: Option<&str>) {}
    /// Answers a tool call the harness holds ([`Native::ToolAsk`]): refused
    /// with this reason, or allowed.
    fn answer_tool(&mut self, _kit: &mut Kit, _token: &str, _refuse: Option<&str>) {}
    /// Answers a harness that compacted and waits ([`Native::RestoreAsk`]):
    /// with this text, or with nothing.
    fn answer_restore(&mut self, _kit: &mut Kit, _token: &str, _text: Option<&str>) -> Handed {
        Handed::Nothing("this harness does not wait for it")
    }
    /// Moves the session to another workspace; `Ok` once it serves there. The
    /// harness has as long to say so as for any other start. Where it does
    /// not, the session is where it was again before this returns.
    fn relocate(&mut self, kit: &mut Kit, workspace: &str) -> Result<(), Unmoved>;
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

/// Why a session did not move, which its core is always told.
#[derive(Debug, PartialEq, Eq)]
pub struct Unmoved {
    /// In plain words.
    pub why: String,
    /// Whether the session serves again where it was, or why it does not.
    pub back: Result<(), String>,
}

impl Unmoved {
    /// The harness did not answer in this time.
    #[must_use]
    pub fn unanswered(within: Duration, back: Result<(), String>) -> Self {
        Self {
            why: format!(
                "the harness did not confirm the move in {} s",
                within.as_secs()
            ),
            back,
        }
    }

    /// The session did not open there, for this reason.
    #[must_use]
    pub fn from_open(why: String, within: Duration, back: Result<(), String>) -> Self {
        if why.contains("no answer") {
            Self::unanswered(within, back)
        } else {
            Self { why, back }
        }
    }
}

/// Refused with the session still where it was.
impl From<String> for Unmoved {
    fn from(why: String) -> Self {
        Self { why, back: Ok(()) }
    }
}

/// A window of an account's usage limit, as its provider told it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct UsageWindow {
    /// How long it is: 300 (five hours), 10080 (a week).
    pub minutes: u64,
    /// How much of it is used, in percent; None where it did not say.
    pub used_percent: Option<f64>,
    /// When it starts again, in seconds.
    pub resets_at: u64,
    /// When this was told, in seconds.
    pub seen_at: u64,
}

impl UsageWindow {
    /// A reading told now; None where it does not say of what or until when.
    #[must_use]
    pub fn now(minutes: Option<u64>, used: Option<f64>, resets_at: Option<u64>) -> Option<Self> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        Some(Self {
            minutes: minutes?,
            used_percent: used.filter(|u| *u >= 0.0),
            resets_at: resets_at?,
            seen_at: now.map_or(0, |d| d.as_secs()),
        })
    }
}

/// Takes new readings, each in place of the earlier one of its window, unless
/// only the earlier one says how much of it is used, up to the same reset.
fn newer(usage: &mut Vec<UsageWindow>, told: Vec<UsageWindow>) {
    for w in told {
        let says_more = |u: &UsageWindow| {
            u.minutes == w.minutes && u.resets_at == w.resets_at && u.used_percent.is_some()
        };
        if w.used_percent.is_none() && usage.iter().any(says_more) {
            continue;
        }
        usage.retain(|u| u.minutes != w.minutes);
        usage.push(w);
    }
    usage.sort_by_key(|u| u.minutes);
}

#[cfg(test)]
#[path = "../tests/unit/usage.rs"]
mod usage_tests;

/// The runtime the backend works with.
pub struct Kit {
    /// The adapter's configuration.
    pub args: Args,
    /// The harness's name in the owner's list ([`Backend::listed_as`]).
    pub(crate) listed_as: &'static str,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    backlog: VecDeque<Msg>,
    /// Native processes started and not yet written down (`owner`), as they
    /// were when they started; one that ended is not kept.
    started: Vec<ProcessId>,
    generation: u64,
    seq: u64,
    /// Harness version.
    pub version: String,
    /// The latest turn answers a person.
    pub from_person: bool,
    /// What the subagents of the turn that runs are given of its project
    /// (1.30, #1914).
    pub project: Option<String>,
    /// The harness said that it has no history of the session any more (1.30).
    pub history_gone: bool,
    /// The HOME of the harness alone, where it is not the configuration's: an
    /// account's. What else the kit starts stays on that one.
    pub native_home: Option<String>,
    /// The model of the configuration: one, or a family of them.
    wanted_model: Option<String>,
    /// The MCP offer an open told the body block from, for the harness to
    /// start with that same result (taken once).
    pub(crate) prepared: std::sync::Mutex<Option<crate::servers::Offer>>,
    /// The servers the harness says that it has not connected now
    /// ([`Kit::mcp_connected`]): each prompt tells the model.
    pub not_connected: Vec<String>,
    /// When the Matrix body was last checked, and how many looks in a row were
    /// against it ([`Kit::watch_body`]).
    pub(crate) body_look: Option<Instant>,
    /// The command lines of the servers that the harness runs by its own
    /// definition.
    pub(crate) their_servers: Vec<Vec<String>>,
    pub(crate) body_against: u32,
    /// The session's standing text but the offer ([`Kit::standing_for`]).
    pub(crate) composer: Option<crate::context::Composer>,
    /// The latest reading of each usage window.
    usage: Vec<UsageWindow>,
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

    /// Reports the model and the effort the harness runs this turn with (an
    /// entry's `/status`).
    fn report_model(&self) {
        let (model, effort) = (self.args.option("model"), self.args.option("effort"));
        self.report("model.json", &json!({ "model": model, "effort": effort }));
    }

    /// Reports the names of the models the harness itself lists, for the entry
    /// to check a person's choice; none when it gave no list.
    pub fn report_models(&self, names: &[String]) {
        self.report("models.json", &json!({ "models": names }));
    }

    /// New readings of the account's windows.
    pub fn used(&mut self, windows: Vec<UsageWindow>) {
        if windows.is_empty() {
            return;
        }
        newer(&mut self.usage, windows);
        self.report("usage.json", &json!({ "windows": self.usage }));
    }

    /// The harness runs on this account from now, with these readings: those
    /// of another say nothing of it.
    pub fn usage_of_account(&mut self, windows: Vec<UsageWindow>) {
        if windows != self.usage {
            self.usage = windows;
            self.report("usage.json", &json!({ "windows": self.usage }));
        }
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
        let mut env = given.env;
        // Whose the units are that its tools start (docs/process-leases.md).
        if let Some(c) = &self.composer {
            env.push(("DAIMON_CONVERSATION".into(), c.conversation.clone()));
        }
        let mut argv = given.native_args;
        argv.extend_from_slice(extra);
        self.generation += 1;
        crate::Proc::spawn(
            &program,
            &argv,
            &env,
            cwd,
            &self.args.state_dir.join("native-stderr.log"),
            self.tx.clone(),
            self.generation,
            tree,
        )
        .inspect(|p| {
            let known = p.process().cloned().map(|p| self.renumbered(p));
            self.started.retain(ProcessId::runs);
            self.started.extend(known);
        })
        .map_err(|e| format!("cannot start {program} in {}: {e}", cwd.display()))
    }

    /// The number of a harness that ended may be somebody else's by the time
    /// it is written down. With the test fault `reused-pid=FILE` it is: the
    /// file has the number of another process, for one start.
    fn renumbered(&self, mut process: ProcessId) -> ProcessId {
        if self.args.test_faults
            && let Some(file) = self.args.option("reused-pid")
            && let Ok(pid) = std::fs::read_to_string(file)
            && std::fs::remove_file(file).is_ok()
        {
            process.pid = pid.trim().parse().unwrap_or(process.pid);
        }
        process
    }

    /// Emits a contract event.
    pub fn emit(event: &AdapterEvent) {
        Self::sent(event);
    }

    /// The same: false where it could not be written.
    fn sent(event: &AdapterEvent) -> bool {
        use std::io::Write as _;
        let Ok(line) = serde_json::to_string(event) else {
            return false;
        };
        let mut out = std::io::stdout().lock();
        writeln!(out, "{line}").and_then(|()| out.flush()).is_ok()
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

/// Where a continuation goes ([`Backend::continues`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Continues {
    /// It is the answer to the stop hook.
    AtTheHook,
    /// It is the next prompt of the same process, whose native turn ends:
    /// what is new in the harness since that turn began is only for the next.
    NextNativeTurn,
    /// The process ends: the session's account is another one now, or cannot
    /// be told.
    NewProcess,
}

/// How the harness gets a prompt that follows a wait.
enum Due {
    /// As a prompt, in the process that was brought for it.
    Submit,
    /// As the answer to this stop hook, or after the hook let the native turn
    /// end.
    Hook(String, Continues),
}

pub(crate) struct Active {
    pub(crate) id: TurnId,
    inputs: Vec<TurnInput>,
    /// What it gives, composed only at each send (`Driver::composed`).
    content: render::Content,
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
    /// How often its prompt was refused and went to another account.
    refused: usize,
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
            content: render::Content::default(),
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
            refused: 0,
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
    /// The session's socket when this process has to clear it.
    own_socket: Option<bridge::Bound>,
    session: Option<SessionId>,
    /// The turns a session that did not open was to recover.
    unsettled: Vec<TurnId>,
    /// Nothing that an earlier worker of the session ran is left.
    alone: bool,
    identity: String,
    /// What the core asked to say first in a new native session (`ready`).
    seed: Option<String>,
    config: AdapterConfig,
    /// The block of this body after the standing identity, made at open
    /// (`context::block`); none without the entry's base context.
    body: Option<String>,
    /// The transcript path last told to the core.
    transcript: Option<String>,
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
    /// A harness that waits after a compaction, the core's request for it,
    /// and when it is let go without an answer.
    restoring: Option<(String, RequestId, Instant)>,
    /// What it was answered, until all of it was handed over: the token, the
    /// request and the bytes.
    taking: Option<(String, RequestId, u64)>,
    /// A stop hook whose question to the core waits (test faults only).
    asking: Option<(String, Instant)>,
    pub(crate) closing: Option<Instant>,
    /// The turn, stopped by nobody, that the core left this worker with.
    left_with: Option<TurnId>,
    /// When the harness, asked to stop the turn, is ended instead, and what
    /// for.
    stop_by: Option<(Instant, owner::Stop)>,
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
    /// A person stopped the conversation: no turn runs.
    halt: Option<halt::Halt>,
    /// The core asked whether the harness is at rest.
    asked_rest: Option<rest::Asked>,
    /// The turn behind each wake since the last native result outside a turn
    /// (None: not known).
    woken: Vec<Option<TurnId>>,
    /// The turn ended before the native result it is due (at its last message
    /// or its stop hook).
    result_due: bool,
    /// The harness's background work as the core was last told.
    background: Vec<BackgroundTask>,
    /// The ended tasks the model read of in the native turn that runs.
    told: Vec<String>,
}

/// How long a harness that compacted is held for what the core gives back:
/// less than the harness's own bound on a hook ([`RESTORE_HOOK_S`]).
const RESTORE_WAIT: Duration = Duration::from_secs(30);
/// The time a harness is told to give that hook, in seconds.
pub const RESTORE_HOOK_S: u64 = 60;

const STOPPED: &str = "the turn was stopped before it was given";

/// What a compaction lost was not given before the model went on.
fn not_restored(why: &str) {
    eprintln!("not given back after a compaction, so the next prompt carries it: {why}");
    let why = why.to_owned();
    Kit::emit(&AdapterEvent::NotRestored { why });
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
            signs_as,
        }) => launch::main(&command, &env, &secrets, &tools, signs_as),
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
        // A name no list can hold would select nothing, and watch no body.
        Ok(Mode::Adapter(args))
            if args.servers.is_some()
                && !crate::HARNESSES.contains(&backend.listed_as(&args.profile)) =>
        {
            eprintln!(
                "profile {} has no name in the owner's list of MCP servers",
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
        Ok(Mode::Adapter(args)) if args.check_body => {
            let servers = args.servers.as_ref();
            let harness = backend.listed_as(&args.profile);
            println!(
                "{}",
                json!({ "body": servers.and_then(|s| s.body_said(harness)) })
            );
            0
        }
        Ok(Mode::Adapter(args)) if args.check => match check_options(&backend, &args) {
            // The model a worker would open with and whose account, for the entry.
            Ok(model) => {
                // A seat proxy pays from a pool too, the one of its host.
                let shared = args.option("account-pool").or(args.option("seat-proxy"));
                let pool = match shared {
                    Some(_) => "yes",
                    None if backend.may_share_an_account() => "may_be",
                    None => "no",
                };
                println!("{}", json!({ "model": model, "account_pool": pool }));
                0
            }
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

/// The backend's own check of the options, with the concrete model that a
/// worker would open with (`Kit::choose_model`), not its family: that model.
fn check_options<B: Backend>(b: &B, args: &Args) -> Result<Option<String>, String> {
    let mut resolved = args.clone();
    if let Some(model) = args.option("model") {
        let model = crate::models::resolve(args.option("model-registry"), model)?;
        resolved.options.retain(|(k, _)| k != "model");
        resolved.options.push(("model".into(), model));
    }
    b.check_options(&resolved)?;
    Ok(resolved.option("model").map(String::from))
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
        listed_as: b.listed_as(&args.profile),
        args,
        tx: tx.clone(),
        rx,
        backlog: VecDeque::new(),
        started: Vec::new(),
        generation: 0,
        seq: 0,
        version: String::new(),
        from_person: false,
        project: None,
        history_gone: false,
        prepared: std::sync::Mutex::new(None),
        not_connected: Vec::new(),
        body_look: None,
        their_servers: Vec::new(),
        body_against: 0,
        composer: None,
        usage: Vec::new(),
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
    let mut d = Driver {
        b,
        kit,
        caps,
        journal: Journal::default(),
        jpath: None,
        lock: None,
        own_socket: None,
        session: None,
        unsettled: Vec::new(),
        alone: false,
        identity: String::new(),
        seed: None,
        config: AdapterConfig::default(),
        body: None,
        transcript: None,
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
        restoring: None,
        taking: None,
        rev_seen: 0,
        active_seen: false,
        sync_pending: None,
        turn: None,
        asked: Vec::new(),
        calls: HashMap::new(),
        hook: None,
        asking: None,
        closing: None,
        left_with: None,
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
        halt: None,
        asked_rest: None,
        woken: Vec::new(),
        result_due: false,
        background: Vec::new(),
        told: Vec::new(),
    };
    d.run()
}

/// A tool's number of seconds, in milliseconds.
fn millis(args: &Value, key: &str) -> Option<u64> {
    args[key].as_u64().map(|s| s.saturating_mul(1000))
}

/// What a tool waits for: `seconds`, `unit` or `units`, `file` or `files`;
/// any of them, or all with `all`. None given: only a message.
fn conditions(args: &Value) -> Result<WaitCondition, String> {
    // Not offered (v1): a model-chosen program on the host. Said, not
    // ignored, so the call is not taken as a wait for a message only.
    if !args["command"].is_null() {
        return Err(
            "command is not a condition: wait on seconds, unit or file (run the command yourself and have it write a file at its end)"
                .into(),
        );
    }
    let names = |one: &str, many: &str| -> Result<Vec<String>, String> {
        let wrong = || format!("{one} is text and {many} a list of texts");
        let mut out = Vec::new();
        for key in [one, many] {
            match &args[key] {
                Value::Null => {}
                Value::String(s) => out.push(s.clone()),
                Value::Array(all) => {
                    for s in all {
                        out.push(s.as_str().ok_or_else(wrong)?.to_string());
                    }
                }
                _ => return Err(wrong()),
            }
        }
        Ok(out)
    };
    let user = args["user_unit"].as_bool().unwrap_or(false);
    let mut of: Vec<WaitCondition> = millis(args, "seconds")
        .map(|after_ms| WaitCondition::Time { after_ms })
        .into_iter()
        .collect();
    of.extend(
        names("unit", "units")?
            .into_iter()
            .map(|unit| WaitCondition::Unit { unit, user }),
    );
    of.extend(
        names("file", "files")?
            .into_iter()
            .map(|path| WaitCondition::File { path }),
    );
    Ok(match of.len() {
        0 => WaitCondition::Message,
        1 => of.remove(0),
        _ if args["all"].as_bool().unwrap_or(false) => WaitCondition::All { of },
        _ => WaitCondition::Any { of },
    })
}

/// The `goal_wait` tool's arguments as a controller call.
fn goal_wait(args: &Value) -> Result<ControllerOp, String> {
    Ok(ControllerOp::GoalWait {
        reason: args["reason"].as_str().unwrap_or_default().to_string(),
        on: conditions(args)?,
        deadline_ms: millis(args, "deadline_seconds"),
        every_ms: millis(args, "every_seconds"),
    })
}

/// When a hold expires where the caller did not say: the longest there is.
const HOLD_LONGEST_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// The `consult` tool's arguments as a controller call.
fn consult(args: &Value) -> Result<ControllerOp, String> {
    let s = |k: &str| args[k].as_str().unwrap_or_default().to_string();
    let (to, question) = (ConversationId::new(s("to")), s("question"));
    let project = named(args, "project");
    if to.as_str().is_empty() && project.is_none() {
        return Err(
            "name who is asked, or the project of this conversation it is about. Nothing was asked"
                .into(),
        );
    }
    let scope = if s("scope") == "arbiter" {
        ConsultScope::Arbiter
    } else {
        ConsultScope::Conversation
    };
    let visibility = if s("visibility") == "shared" {
        Visibility::Shared
    } else {
        Visibility::Private
    };
    let hold = &args["hold"];
    let message = Some(s("message")).filter(|m| !m.trim().is_empty());
    if question.trim().is_empty() || message.is_some() {
        if !question.trim().is_empty() {
            return Err("a message handed over goes as it is: give message or question, not both. Nothing was asked".into());
        }
        if !hold.is_null() {
            return Err("a message handed over is not held: ask with a question of yours, or without hold. Nothing was asked".into());
        }
        return Ok(ControllerOp::HandOver {
            to,
            message,
            scope,
            visibility,
            project,
        });
    }
    if hold.is_null() {
        return Ok(ControllerOp::Consult {
            to,
            question,
            scope,
            visibility,
            project,
        });
    }
    // Said, never sent at once as if there were no hold.
    let known = [
        "seconds",
        "unit",
        "units",
        "user_unit",
        "file",
        "files",
        "after",
        "after_any",
        "expires_seconds",
    ];
    let unknown = (hold.as_object())
        .ok_or("hold is an object: its conditions and expires_seconds")?
        .keys()
        .find(|k| !known.contains(&k.as_str()));
    if let Some(k) = unknown {
        return Err(format!("hold has no {k}: nothing was asked"));
    }
    let on = match conditions(hold)? {
        WaitCondition::Message => Vec::new(),
        WaitCondition::Any { of } | WaitCondition::All { of } => of,
        one => vec![one],
    };
    let mut when: Vec<HoldCondition> = on
        .into_iter()
        .filter_map(|on| match on {
            WaitCondition::Time { after_ms } => Some(HoldCondition::Time { after_ms }),
            WaitCondition::Unit { unit, user } => Some(HoldCondition::Unit { unit, user }),
            WaitCondition::File { path } => Some(HoldCondition::File { path }),
            _ => None,
        })
        .collect();
    let any = hold["after_any"].as_bool().unwrap_or(false);
    let after = match &hold["after"] {
        Value::Null => Vec::new(),
        Value::String(one) => vec![one.clone()],
        many => serde_json::from_value(many.clone())
            .map_err(|_| "hold.after is a commission id or a list of them")?,
    };
    when.extend(
        after
            .into_iter()
            .map(|commission| HoldCondition::Commission { commission, any }),
    );
    if when.is_empty() {
        return Err("say what it waits for: hold.seconds, unit, file or after".into());
    }
    // Every hold expires, also where the caller did not say when.
    let until_ms = millis(hold, "expires_seconds").unwrap_or(HOLD_LONGEST_MS);
    Ok(ControllerOp::HeldConsult {
        to,
        question,
        scope,
        visibility,
        project,
        when,
        until_ms,
    })
}

/// The messages a hand-over can name, as the session reads them.
fn which(messages: &[PersonMessage]) -> String {
    let mut text = "refused: say which message of the paired human goes there. Nothing was sent. Call consult again with message set to one of these ids, once for each that is for that conversation:".to_string();
    for m in messages {
        let earlier = if m.earlier {
            " (not of this turn: what this answer was asked for)"
        } else {
            ""
        };
        let _ = write!(text, "\n{}: «{}»{earlier}", m.id, m.begins);
    }
    text
}

/// The `register_worker` tool's arguments as a controller call.
fn register_worker(args: &Value) -> Result<ControllerOp, String> {
    let on = conditions(args)?;
    if on == WaitCondition::Message {
        return Err(
            "say what marks its end: file (an absolute path it writes at its end, best with its exit code inside), unit or seconds"
                .into(),
        );
    }
    Ok(ControllerOp::Worker {
        label: args["label"].as_str().unwrap_or_default().to_string(),
        on,
        check_ms: millis(args, "check_seconds"),
        every_ms: millis(args, "every_seconds"),
    })
}

/// A goal tool that names another conversation, as a controller call; `None`
/// when it is about this conversation's own goal.
fn topic_goal(tool: &str, args: &Value) -> Option<ControllerOp> {
    let to = args["conversation"].as_str().filter(|to| !to.is_empty())?;
    let change = match tool {
        "goal_set" => TopicGoalChange::Set {
            objective: args["objective"].as_str().unwrap_or_default().into(),
        },
        "goal_pause" => TopicGoalChange::Pause,
        "goal_resume" => TopicGoalChange::Resume,
        "goal_clear" => TopicGoalChange::Clear,
        "goal_get" => TopicGoalChange::Show,
        _ => return None,
    };
    let change = match args["if_revision"].as_u64() {
        Some(revision) if change != TopicGoalChange::Show => TopicGoalChange::IfRevision {
            revision,
            then: Box::new(change),
        },
        _ => change,
    };
    Some(ControllerOp::TopicGoal {
        to: ConversationId::new(to),
        change,
    })
}

/// A name in a call's arguments; an empty one is none.
fn named(args: &Value, key: &str) -> Option<String> {
    let name = args[key].as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The `report` tool's arguments as a controller call.
fn report(args: &Value) -> Result<ControllerOp, String> {
    let state = serde_json::from_value(args["state"].clone())
        .map_err(|_| "state is progress, done, blocked or declined")?;
    let s = |k: &str| args[k].as_str().unwrap_or_default().trim().to_string();
    let (commission, what, text) = (s("commission"), s("what"), s("text"));
    if what.is_empty() {
        return Ok(ControllerOp::Report {
            commission,
            state,
            text,
        });
    }
    if !commission.is_empty() || state != ReportState::Blocked || text.is_empty() {
        return Err(
            "`what` opens something for the person: give it with state blocked and the why in text, without commission"
                .into(),
        );
    }
    if what.chars().count() > 120 || what.chars().any(char::is_control) {
        return Err("`what` is one line of at most 120 characters: the rest goes in text".into());
    }
    Ok(ControllerOp::ForPerson { what, why: text })
}

/// The answer to a controller call that was sent and nobody will answer.
fn core_away() -> Value {
    json!({ "ok": false, "text": "the core is restarting and did not answer: it may or may not have done this; check, or ask again later" })
}

/// The answer to a controller call made once the core left: it is not sent, as
/// no core answers this worker again.
fn core_gone() -> Value {
    json!({ "ok": false, "text": "this was not done: the connection with the core was lost, and these tools do not answer again until this turn ends. Do not try them again: finish your work, and say in your answer what you wanted to report or ask with them" })
}

/// Refuses a turn that the harness never got; `reset` in milliseconds.
fn refuse(turn: TurnId, reason: RefusalReason, reset: Option<u64>) {
    Kit::emit(&AdapterEvent::Outcome {
        turn,
        result: TurnResult::RefusedBeforeWork {
            reason,
            reset: reset.map(Timestamp),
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

fn tell_tasks(
    tasks: &[BackgroundTask],
    ended: Vec<TaskEnded>,
    told: Vec<String>,
    reading: Vec<String>,
) -> bool {
    Kit::sent(&AdapterEvent::Background {
        tasks: tasks.iter().map(|t| t.what.clone()).collect(),
        ids: tasks.iter().map(|t| t.id.clone()).collect(),
        ended,
        told,
        reading,
    })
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
                Some(Msg::Taken(token)) => self.restore_taken(&token),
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
            self.halt_due();
            self.rests_due();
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
            if let Some((token, _, _)) = self.restoring.take_if(|r| Instant::now() >= r.2) {
                self.b.answer_restore(&mut self.kit, &token, None);
                not_restored("the core did not answer in time");
            }
            self.flush_progress(false);
            self.alive(None);
            self.kit.watch_body();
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
            self.stop_turn(owner::Stop::Leave);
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
                tools: Some(self.running()),
            });
        }
    }

    fn running(&self) -> u32 {
        u32::try_from(self.tools.len()).unwrap_or(u32::MAX)
    }

    /// Another tool runs, or one ended: how many the turn runs now (1.16).
    fn tell_tools(&self) {
        if let Some(a) = self.turn.as_ref().filter(|a| a.committed && self.in_turn()) {
            Kit::emit(&AdapterEvent::Work {
                turn: a.id.clone(),
                spend: Spend::default(),
                tools: Some(self.running()),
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
        let left = self.turn.as_ref().filter(|a| a.committed && !a.stopped);
        self.left_with = left.map(|a| a.id.clone());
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
        self.keep_cut();
        if !self.save() {
            return None;
        }
        self.b.shutdown(&mut self.kit);
        // Before the lock goes: the next adapter may bind the same path.
        if let Some(socket) = self.own_socket.take() {
            socket.remove();
        }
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
                project,
            } => self.prepare(turn, inputs, continuity.as_deref(), project),
            Request::Restore {
                request,
                continuity,
                project,
            } => self.restore(request, continuity.as_deref(), project),
            Request::Commit { turn } => self.commit(&turn),
            Request::Steer { turn, input } => self.steer(&turn, input),
            Request::Interrupt { turn } => {
                if self
                    .turn
                    .as_ref()
                    .is_some_and(|a| a.id == turn && a.committed)
                {
                    self.stop_turn(owner::Stop::Turn(turn));
                    self.restore_let_go(STOPPED);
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
            Request::Halt { order, on } => {
                self.halt = on.then(|| halt::Halt::new(order));
                if on {
                    self.restore_let_go(STOPPED);
                }
            }
            Request::Rest => self.asked_rest = Some(rest::Asked::now()),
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
            Request::Relocate { workspace } => match self.relocated(&workspace) {
                Ok(()) => {
                    self.journal.workspace.clone_from(&workspace);
                    self.workspace = Root::of(Path::new(&workspace)).ok();
                    self.outside_over();
                    self.save();
                    Kit::emit(&AdapterEvent::Relocated { workspace });
                }
                Err(Unmoved { why, back }) => {
                    let lost = back.err().map(|e| {
                        format!("it did not move to {workspace} ({why}), nor open again where it was: {e}")
                    });
                    Kit::emit(&AdapterEvent::RelocateFailed {
                        reason: why,
                        workspace: Some(workspace),
                    });
                    // As for any session that does not open: nothing is
                    // served, and the core tries it again where it was.
                    if let Some(reason) = lost {
                        self.open_failed(reason);
                    }
                }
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
                            (false, format!("refused: {reason:?}. {}", way_out(*reason)))
                        }
                        ControllerReply::WhichMessage { messages } => (false, which(messages)),
                        ControllerReply::NotDone { why } => (false, format!("refused: {why}")),
                        ControllerReply::UnknownProject { known, why } => {
                            let known = if known.is_empty() {
                                "none".to_string()
                            } else {
                                known.join(", ")
                            };
                            (
                                false,
                                format!(
                                    "refused: {why}. Known projects: {known}. Nothing was done: call again with one of them, or with no project."
                                ),
                            )
                        }
                        ControllerReply::History { read, text } => (*read, text.clone()),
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
        let owned = req.native.clone().or_else(|| req.fresh.clone());
        let key = match bridge::socket_key(owned.as_deref(), &req.session.0) {
            Ok(key) => key,
            Err(e) => return self.open_failed(format!("bridge: {e}")),
        };
        self.session = Some(req.session.clone());
        self.seed = seed;
        self.unsettled = recovering.to_vec();
        // Exclusivity first: a second worker of the same native session waits
        // here, and only then takes over the socket the hooks reach.
        if let Some(n) = owned.clone() {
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
        if let Some(before) = self.own_socket.take() {
            before.remove();
        }
        if let Err(e) =
            bridge::serve(&req.socket, self.kit.sender()).and_then(|()| self.reachable(&req.socket))
        {
            self.open_failed(format!("bridge: {e}"));
            return;
        }
        // One of its own, or outside the state folder, is nobody's to clear.
        self.own_socket = (owned.is_none() || !req.socket.starts_with(&state))
            .then(|| bridge::Bound::at(&req.socket))
            .flatten();
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        req.helper.clone_from(&exe);
        req.mcp = vec![exe, "--mcp".into(), req.socket.display().to_string()];
        if self.kit.args.record.is_some() {
            req.mcp.push("--placeholder".into());
            req.mcp.push(format!("{}=on", crate::mcp::RECORD));
        }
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
        // The model first: the body block names the one chosen.
        let model = self.kit.choose_model();
        // The owner's servers as this start gets them: the label is told only
        // for a DMK binding they accepted, and the DMK write line only for a
        // curation route they give; the harness then starts with this same
        // offer.
        let offer = self.kit.mcp_servers(&req.mcp, &req.conversation);
        let taken = self.b.takes_mcp_servers(&self.kit.args.profile);
        let servers = self.kit.args.servers.as_ref();
        let mut composer = crate::context::Composer {
            identity: self
                .config
                .standing_identity
                .clone()
                .unwrap_or_else(|| self.identity.clone()),
            own: self.config.own_text,
            base: self.config.base_context.clone(),
            harness: self.kit.listed_as.into(),
            profile: self.kit.args.profile.clone(),
            version: self.kit.version.clone(),
            model: self.kit.args.option("model").map(String::from),
            conversation: req.conversation.as_str().into(),
            workspace: req.workspace.clone(),
            daimon_status: servers.and_then(|s| s.giving("foundation", "daimon_status")),
            skills: !self.kit.args.plugins.is_empty(),
            leases: self.kit.args.env.iter().any(|(k, _)| k == "DAIMON_LEASES"),
            checkpoint: crate::context::checkpoint(Path::new(&req.workspace)),
            project: crate::context::project(Path::new(&req.workspace)),
            taken,
            rule: self.b.standing_rule(&self.kit.args.profile),
            ..crate::context::Composer::default()
        };
        if !(taken && offer.curates())
            && servers.is_some_and(|s| s.giving("dmk_curate", "dmk_remember").is_some())
        {
            eprintln!(
                "the DMK curation server is configured but not given to this harness now: this body is told it cannot write memory"
            );
        }
        // Told from this offer; a harness that takes a server out of it, or
        // starts again with another one, composes its standing text again
        // from what it runs with (`Kit::standing_for`).
        self.body = composer.body(&offer);
        self.kit.composer = Some(composer);
        if let Ok(mut prepared) = self.kit.prepared.lock() {
            *prepared = Some(offer);
        }
        req.identity = self.standing();
        let opened = model.and_then(|()| self.b.open(&mut self.kit, &req));
        // What the harness did not take is never given to a later start.
        if let Ok(mut prepared) = self.kit.prepared.lock() {
            *prepared = None;
        }
        let native = match opened {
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
        // Listed before the turn it was left with is over, as it was then: the
        // core records it, and tells its end as any other.
        let cut = self.journal.cut.clone();
        if !cut.is_empty() {
            tell_tasks(&cut, Vec::new(), Vec::new(), Vec::new());
        }
        Kit::emit(&AdapterEvent::Opened {
            native_session: native,
            identity: IdentityCheck::Attestation {
                identity: self.identity.clone(),
            },
            recovered,
        });
        self.journal.late.iter().for_each(emit_late);
        if !cut.is_empty() {
            let ended = cut.into_iter().map(|t| TaskEnded {
                task: t.what,
                id: Some(t.id).filter(|id| !id.is_empty()),
                status: Some(CUT.into()),
                untold: true,
                ..TaskEnded::default()
            });
            // With nobody there it stays for the next opening.
            if tell_tasks(&self.background, ended.collect(), Vec::new(), Vec::new()) {
                self.journal.cut.clear();
                self.save();
            }
        }
        self.tell_transcript();
    }

    /// Tells the core where the harness keeps the transcript, when that is
    /// known and other than what it was told.
    fn tell_transcript(&mut self) {
        let Some(path) = self.b.transcript(&self.kit) else {
            return;
        };
        if self.transcript.as_ref() != Some(&path) {
            self.transcript = Some(path.clone());
            Kit::emit(&AdapterEvent::Transcript { path });
        }
    }

    /// The session does not open here. A worker that has it to itself stays:
    /// it answers a stop of what ran before (`settle_unopened`). So does one
    /// that holds its lock, a new session's: it refuses what it is given. Any
    /// other waits for nobody and ends, as when its core leaves: the core
    /// starts the next one, at its pace.
    fn open_failed(&mut self, reason: String) {
        self.tell_unopened(reason, false, None);
        if !self.alone && self.lock.is_none() {
            self.on_closed();
        }
    }

    fn tell_unopened(&self, reason: String, waits: bool, holder: Option<Holder>) {
        Kit::emit(&AdapterEvent::OpenFailed {
            reason,
            ended: self.alone,
            account: self.b.no_account(),
            gone: self.kit.history_gone,
            waits,
            holder,
        });
    }

    /// What the harness is told it is, its owner's words or else its name,
    /// first; then the block of this body (`context`), and how it sends a
    /// file.
    fn standing(&self) -> String {
        let text = self.config.standing_identity.as_ref();
        let text = text.unwrap_or(&self.identity);
        compose_standing(
            text,
            self.body.as_deref(),
            self.b.standing_rule(&self.kit.args.profile),
        )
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

    /// The project of a turn, as this harness gives it: its own subagents get
    /// it, or the session is told to pass it on.
    fn work_for(&mut self, project: Option<Box<ProjectContext>>) -> Option<Box<ProjectContext>> {
        self.kit.project = project.as_deref().map(render::project_brief);
        let mut project = project?;
        if !self.b.gives_subagents() {
            project.status.push('\n');
            project.status.push_str(render::PROJECT_BY_HAND);
        }
        Some(project)
    }

    fn prepare(
        &mut self,
        turn: TurnId,
        mut inputs: Vec<TurnInput>,
        continuity: Option<&str>,
        project: Option<Box<ProjectContext>>,
    ) {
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
        let named = project.is_some();
        let content = match self.ready(&mut inputs, continuity, project) {
            Ok(content) => content,
            Err(e) => {
                eprintln!("native unavailable: {e}");
                let (reason, reset) = self.b.refusal();
                refuse(turn, reason, reset);
                // A harness that starts with its turn says it only now.
                if self.kit.history_gone {
                    self.open_failed(e);
                }
                return;
            }
        };
        let mut a = Active::new(turn.clone(), false);
        a.content = content;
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
        if named {
            self.say_subagents(&turn);
        }
        Kit::emit(&AdapterEvent::Prepared { turn });
    }

    /// Whoever waits after a compaction waits no more: a Stop does not wait
    /// for what the next prompt carries anyway.
    fn restore_let_go(&mut self, why: &'static str) {
        let taking = self.taking.take().is_some();
        let waits = self.restoring.take();
        if let Some((token, ..)) = &waits {
            self.b.answer_restore(&mut self.kit, token, None);
        }
        if taking || waits.is_some() {
            not_restored(why);
        }
    }

    /// The harness has all of what it was given back.
    fn restore_taken(&mut self, token: &str) {
        if let Some((_, request, bytes)) = self.taking.take_if(|(t, ..)| t == token) {
            Kit::emit(&AdapterEvent::Restored { request, bytes });
        }
    }

    fn restore_until(&self) -> Instant {
        let wait = self.kit.args.option("restore-wait-ms");
        let wait = wait.and_then(|v| v.parse().ok());
        Instant::now() + wait.map_or(RESTORE_WAIT, Duration::from_millis)
    }

    /// What a compaction lost, given to the harness that waits for it.
    fn restore(
        &mut self,
        request: RequestId,
        continuity: Option<&str>,
        project: Option<Box<ProjectContext>>,
    ) {
        let Some((token, ..)) = self.restoring.take_if(|(_, r, _)| *r == request) else {
            return;
        };
        // The project goes whole: what it had of it went with the compaction.
        let project = project.and_then(|p| self.work_for(Some(p)));
        let text = match (
            continuity.map(render::compacted),
            project.as_deref().map(render::project),
        ) {
            (Some(text), Some(project)) => Some(format!("{text}{project}")),
            (text, project) => text.or(project),
        };
        let given = text.as_deref().map(str::trim_end);
        // The goal is not taken as told by it: the next continuation gives it
        // in full once more.
        let handed = self.b.answer_restore(&mut self.kit, &token, given);
        match (given, handed) {
            (Some(_), Handed::Nothing(why)) => not_restored(why),
            (Some(given), _) => self.taking = Some((token.clone(), request, given.len() as u64)),
            (None, _) => {}
        }
        if handed == Handed::All {
            self.restore_taken(&token);
        }
    }

    fn say_subagents(&self, turn: &TurnId) {
        Kit::emit(&AdapterEvent::ProjectGiven {
            turn: turn.clone(),
            subagents: self.b.gives_subagents(),
        });
    }

    fn commit(&mut self, turn: &TurnId) {
        let Some(a) = self.turn.as_mut().filter(|a| &a.id == turn && !a.committed) else {
            return;
        };
        a.committed = true;
        let prompt = match self.composed(true) {
            Ok(prompt) => prompt,
            Err(e) => {
                eprintln!("native unavailable: {e}");
                let reason = RefusalReason::Unavailable;
                return self.end_turn(TurnResult::RefusedBeforeWork {
                    reason,
                    reset: None,
                });
            }
        };
        self.journal.busy = Some(turn.clone());
        if let Some(t) = self.journal.turn(turn) {
            t.given = true;
        }
        if !self.save() {
            // The journal could not record the exposure: the prompt is not sent.
            self.b.withhold();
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

    /// Everything a turn needs is there: its process, and its content (the
    /// facts of the turn, kept). It begins with who the harness is and what
    /// came before this session until the harness showed that it took a
    /// turn, and so has read that: twice is harmless.
    fn ready(
        &mut self,
        inputs: &mut [TurnInput],
        continuity: Option<&str>,
        project: Option<Box<ProjectContext>>,
    ) -> Result<render::Content, String> {
        let pictures = self.name_files(inputs)?;
        self.kit.choose_model()?;
        // What waits left in the stream is the old process's, and so before
        // a replacement, as after the calls `revive` makes.
        let _ = self.dispatch_left();
        let revived = self.b.revive(&mut self.kit);
        let _ = self.dispatch_left();
        if revived.is_err() {
            self.kit.withdraw_reports();
        }
        revived?;
        self.kit.report_model();
        self.b.attach(&mut self.kit, inputs)?;
        // Read once the process that serves the turn is there.
        let project = self.work_for(project);
        let seed = self.seed.clone().filter(|_| !self.journal.taken());
        let previous = self.journal.turns.last().and_then(|t| t.outcome.as_ref());
        let note = crate::context::note(previous, inputs).map(|note| match note {
            crate::context::QUOTA_BOUNDARY => format!("{note}{}", self.b.after_quota()),
            note => note.to_string(),
        });
        let folder = Path::new(&self.journal.workspace);
        let agreed = (self.kit.args.record.as_ref()).and_then(|r| r.shown(folder, inputs));
        let note = match (note, agreed) {
            (Some(note), Some(agreed)) => Some(format!("{note}\n\n{agreed}")),
            (note, agreed) => note.or(agreed),
        };
        let (at, continuity) = (Timestamp::now().rfc3339(), continuity.map(String::from));
        Ok(render::Content::Turn {
            seed,
            continuity,
            project,
            note,
            at,
            pictures,
        })
    }

    /// The turn's text for the process that receives it now, its pictures
    /// shown with it (`first`: the turn's first send, before any steer):
    /// the identity still owed and the label of that process's offer are
    /// read here, at the send, never kept (#1879 rumbo).
    fn composed(&mut self, first: bool) -> Result<String, String> {
        let a = self.turn.as_ref().ok_or("no turn")?;
        let identity =
            (!self.journal.taken() && self.b.identity_in_prompt()).then(|| self.standing());
        let served = self.kit.served();
        let to = render::Receiver {
            harness: self.kit.listed_as,
            identity: identity.as_deref(),
            base: served.as_ref(),
        };
        let (mut text, pictures) = render::compose(&a.content, &a.inputs, &to);
        let before = self.journal.refused_before(&a.id);
        if let Some(refused) = crate::context::refused(a.refused, before)
            && self.b.keeps_refused()
        {
            text.insert_str(0, &refused);
        }
        if let Some(missing) = render::not_connected(&self.kit.not_connected) {
            text.insert_str(0, &missing);
        }
        self.b.show(&text, pictures, !first)?;
        Ok(text)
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
            self.b.withhold();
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
        if let Some(h) = self.halt.as_mut() {
            h.heard = true;
        }
        for e in events {
            self.native(e);
            if self.outside
                && let Some(h) = self.halt.as_mut()
            {
                h.worked = true;
            }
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
        let first = self.woken.first()?;
        let one = self.woken.iter().all(|t| t == first);
        first.clone().filter(|_| one)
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

    /// What the native session did outside any turn is over.
    fn outside_over(&mut self) {
        let draft = std::mem::take(&mut self.outside_draft);
        self.late(self.origin(), &draft);
        self.outside = false;
    }

    fn native(&mut self, e: Native) {
        match e {
            Native::Text(draft) if !self.in_turn() => {
                self.seen();
                self.outside = true;
                self.outside_draft = draft;
            }
            Native::Part(text) if !self.in_turn() => {
                self.seen();
                self.outside = true;
                self.outside_draft.clear();
                self.late(self.origin(), &text);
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
                    self.origin()
                };
                if let Some(turn) = turn {
                    self.started_by.insert(id, turn);
                }
                self.tell_tools();
            }
            Native::ToolEnd(id) => {
                self.tools.remove(&id);
                self.busy = true;
                self.tell_tools();
            }
            Native::Busy => self.busy = true,
            Native::Own => {
                self.busy = true;
                if let Some(h) = self.halt.as_mut().filter(|_| self.turn.is_none()) {
                    h.worked = true;
                }
            }
            Native::Background(tasks) => {
                if tasks != self.background {
                    self.background = tasks;
                    self.tell_background(Vec::new(), Vec::new());
                }
            }
            Native::TaskEnded {
                ended,
                heard,
                tasks,
            } => {
                self.background = tasks;
                let told = ended.id.clone().filter(|_| heard);
                self.tell_background(vec![ended], told.into_iter().collect());
            }
            Native::Told(id) => {
                if !self.told.contains(&id) {
                    self.told.push(id);
                    self.tell_background(Vec::new(), Vec::new());
                }
            }
            Native::Woken(tool) => {
                let turn = tool.and_then(|t| self.started_by.get(&t).cloned());
                self.woken.push(turn);
            }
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
                if let Some(a) = self.turn.as_mut().filter(|a| a.echoed) {
                    a.draft.clear();
                } else {
                    self.outside_draft.clear();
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
            Native::ToolAsk { token, .. } if self.halt.is_some() && !self.in_turn() => {
                let why = "A person stopped this conversation: call no tool and end your turn.";
                self.b.answer_tool(&mut self.kit, &token, Some(why));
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
                    let tools = Some(self.running());
                    if let Some(a) = self.turn.as_mut() {
                        a.worked = true;
                        a.spend = spend;
                        Kit::emit(&AdapterEvent::Work {
                            turn: a.id.clone(),
                            spend,
                            tools,
                        });
                    }
                }
            }
            Native::StoppedEarly(stopped) => self.stopped_early(&stopped),
            Native::Ended(end) => {
                // A turn that ends leaves its hooks: what comes now would be
                // read by nobody.
                self.restore_let_go("the turn ended before it was given");
                // A turn that was cut may not have taken what it read: the
                // core tells it then.
                let told = std::mem::take(&mut self.told);
                if !told.is_empty() {
                    let read = matches!(end, End::Completed);
                    self.tell_background(Vec::new(), if read { told } else { Vec::new() });
                }
                let of_a_turn = self.in_turn() || self.result_due;
                self.ended(&end);
                self.result_due = false;
                if !of_a_turn {
                    self.woken.clear();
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
                self.woken.clear();
                self.read_by_nobody();
                self.result_due = false;
                self.restore_let_go("the harness ended before it was given");
            }
            // An answer for another revision than the current goal's says
            // nothing about it: the current one stays pending.
            Native::GoalSync { revision, .. } if revision != self.goal.revision => {}
            Native::GoalSync { ok: true, .. } => self.goal_confirmed(),
            Native::GoalSync { ok: false, .. } => {
                let retry = Some(Instant::now() + Duration::from_millis(500));
                self.sync_pending = Some((self.goal.revision, retry));
            }
            Native::Compacting(now) => {
                if let Some(turn) = self.turn.as_ref().map(|a| a.id.clone()) {
                    Kit::emit(&AdapterEvent::Compacting { turn, now });
                }
            }
            Native::Compacted => {
                self.compacted = true;
                let turn = self.turn.as_ref().map(|a| a.id.clone());
                Kit::emit(&AdapterEvent::Compacted { turn });
            }
            Native::RestoreAsk(token) => {
                let request = RequestId::new(self.kit.next_id("restore"));
                let until = self.restore_until();
                self.taking = None;
                let before = self.restoring.replace((token, request.clone(), until));
                if let Some((token, _, _)) = before {
                    self.b.answer_restore(&mut self.kit, &token, None);
                }
                Kit::emit(&AdapterEvent::RestoreRequest { request });
            }
            Native::RestoreTaken(token) => self.restore_taken(&token),
            Native::NotRestored(why) => not_restored(why),
            Native::Usage(windows) => self.kit.used(windows),
            Native::Context { used, window } => {
                let report = json!({ "used": used, "window": window });
                self.kit.report("context.json", &report);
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

    /// The background work as it is now, and what changed of it.
    fn tell_background(&self, ended: Vec<TaskEnded>, told: Vec<String>) {
        tell_tasks(&self.background, ended, told, self.told.clone());
    }

    fn relocated(&mut self, workspace: &str) -> Result<(), Unmoved> {
        if let Some(runs) = self.still_runs() {
            // Nothing was closed: the session is where it was.
            return Err(format!("a move would end what still runs: {runs}").into());
        }
        let moved = self.b.relocate(&mut self.kit, workspace);
        self.read_by_nobody();
        moved
    }

    /// The process whose turn read of ended tasks is gone: the core tells of
    /// them.
    fn read_by_nobody(&mut self) {
        if !std::mem::take(&mut self.told).is_empty() {
            self.tell_background(Vec::new(), Vec::new());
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
                    a.refused += 1;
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
    /// left in the stream; other messages stay for the main loop. True where
    /// there was any.
    fn dispatch_left(&mut self) -> bool {
        let mut any = false;
        let native = |m: &Msg| matches!(m, Msg::Native { .. } | Msg::NativeExit { .. });
        while let Waited::Took(m) = self.kit.wait_msg(Duration::ZERO, native, |_| false) {
            any = true;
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
        any
    }

    /// Nothing waits any more: a prompt that is due goes out, in a process
    /// that the session's lock names. A Stop would have ended its turn; a
    /// continuation goes only to the goal it was granted for, as it is now.
    fn give(&mut self) {
        let Some(a) = self.turn.as_mut() else { return };
        let Some(due) = a.due.take() else { return };
        let goal = &self.goal;
        let current = a.granted.is_none_or(|revision| {
            goal.revision == revision && goal.status == Some(GoalStatus::Active)
        });
        let end = match due {
            Due::Hook(token, Continues::AtTheHook) if current => {
                a.echoed = true; // the answer is all that it needs
                let prompt = self.composed(false);
                self.b
                    .answer_stop(&mut self.kit, &token, prompt.as_deref().ok());
                let Err(e) = prompt else { return };
                eprintln!("the continuation cannot be composed: {e}");
                End::Unavailable
            }
            Due::Hook(token, to) => {
                // The native turn ends; a continuation goes on in the next
                // one, or in a new process, on the account the session has now.
                self.b.answer_stop(&mut self.kit, &token, None);
                if !current {
                    return self.native(Native::Ended(End::Unavailable));
                }
                let stays =
                    to == Continues::NextNativeTurn && self.b.native_turn_over(&mut self.kit);
                if !stays {
                    self.b.kill(&mut self.kit);
                    if let Err(e) = self.b.revive(&mut self.kit) {
                        eprintln!("the continuation has no harness: {e}");
                        self.kit.withdraw_reports();
                        let end = self.no_account();
                        return self.native(Native::Ended(end));
                    }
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
                let prompt = known.and_then(|()| self.composed(false));
                let Err(e) = prompt.and_then(|p| self.b.submit(&mut self.kit, &p)) else {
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

    /// Kept with the turn whose prompt the harness has read, until it ends. No
    /// other mark replaces the filter's, whichever came first: a turn that is
    /// both invites nobody to continue.
    fn stopped_early(&mut self, stopped: &EarlyStop) {
        let filtered = |s: &Option<EarlyStop>| {
            s.as_ref()
                .is_some_and(|s| s.reason == EarlyStop::SAFETY_STOPS)
        };
        if let Some(a) = self.turn.as_mut().filter(|a| a.echoed)
            && !filtered(&a.stopped_early)
        {
            a.stopped_early = Some(stopped.clone());
        }
    }

    fn ended(&mut self, end: &End) {
        if let End::Incomplete(stopped) = end {
            // It completed; the core is told why it is short (#1637).
            self.stopped_early(stopped);
            return self.ended(&End::Completed);
        }
        self.tools.clear();
        if self.in_turn() {
            // Our message entered a turn that the harness had opened by
            // itself, and one end is of both.
            self.outside = false;
            self.outside_draft.clear();
        } else {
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
                reset: reset.map(Timestamp),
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
        self.tell_transcript();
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
            ContinuationDecision::Continue {
                turn,
                continuity,
                project,
                note,
            } => {
                let project = self.work_for(project);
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
                let mut text = render::continuation(&self.goal, full, continuity.as_deref());
                if let Some(p) = &project {
                    text.insert_str(0, &format!("{}\n\n", render::project(p)));
                }
                text.push_str(note.as_deref().unwrap_or_default());
                a.content = render::Content::Continuation(text);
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
                if project.is_some()
                    && let Some(id) = self.turn.as_ref().map(|a| a.id.clone())
                {
                    self.say_subagents(&id);
                }
                let to = self.b.continues(&mut self.kit);
                if let Some(a) = self.turn.as_mut() {
                    a.echoed = false;
                    a.due = Some(Due::Hook(token, to));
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
        let tool = request["tool"].as_str().unwrap_or_default();
        let op = if let Some(op) = topic_goal(tool, args) {
            op
        } else {
            match tool {
                "status" => {
                    let _ = reply.send(json!({ "ok": true, "text": "reachable" }));
                    return;
                }
                // The project's own record, not the core's: apart, as it may
                // take a while.
                "record_add" => {
                    let Some(record) = self.kit.args.record.clone() else {
                        let _ = reply.send(
                            json!({ "ok": false, "text": "no work record is configured here" }),
                        );
                        return;
                    };
                    let (folder, args) = (PathBuf::from(&self.journal.workspace), args.clone());
                    let actor = self.identity.clone();
                    std::thread::spawn(move || {
                        let (ok, text) = record.add(&folder, &actor, &args);
                        let _ = reply.send(json!({ "ok": ok, "text": text }));
                    });
                    return;
                }
                "goal_get" => ControllerOp::GoalGet,
                "goal_set" => ControllerOp::GoalSet {
                    objective: s("objective"),
                },
                "goal_clear" => ControllerOp::GoalClear,
                "goal_pause" => ControllerOp::GoalPause,
                "goal_resume" => ControllerOp::GoalResume,
                name @ ("goal_wait" | "register_worker" | "report" | "consult") => match match name
                {
                    "goal_wait" => goal_wait(args),
                    "register_worker" => register_worker(args),
                    "consult" => consult(args),
                    _ => report(args),
                } {
                    Ok(op) => op,
                    Err(why) => {
                        let _ = reply.send(json!({ "ok": false, "text": why }));
                        return;
                    }
                },
                "project" => ControllerOp::Project {
                    renew: named(args, "renew"),
                },
                "create_topic" => ControllerOp::CreateTopic { name: s("name") },
                "history" => ControllerOp::History(crate::mcp::history_ask(args)),
                other => {
                    let _ =
                        reply.send(json!({ "ok": false, "text": format!("unknown tool {other}") }));
                    return;
                }
            }
        };
        if !self.caps.controller_tools {
            let _ = reply.send(json!({ "ok": false, "text": "controller tools not declared" }));
            return;
        }
        if self.closing.is_some() {
            let _ = reply.send(core_gone());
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

pub use crate::context::compose_standing;

/// What resolves a controller refusal: every refusal names the call (or
/// whose decision) that gets out of it, so no goal is left without a way out.
pub(crate) fn way_out(reason: daimon_core::contract::ControllerRefusal) -> &'static str {
    use daimon_core::contract::ControllerRefusal as R;
    match reason {
        R::StaleCapability => {
            "The call named a turn that already ended or an older session: call again from the turn that runs now (or outside any turn)."
        }
        R::NotDeclared => "This harness's adapter does not offer controller tools.",
        R::OutOfScope => {
            "An arbiter answers once, with no goal and no forwarding: answer in this turn; the goal tools work in this conversation's other turns. In the turn that gives a person's message again, only the goal it asks to resume is left: goal_resume at once, with no goal_get, and nothing else of it."
        }
        R::Unreachable => {
            "That conversation is not reachable from this one: consult one it can reach."
        }
        R::NoOriginal => "Consult from a turn that answers a message.",
        R::ChainRevoked => {
            "The human stopped this chain: answer with what you have; a new human message authorizes consulting again."
        }
        R::Paused => {
            "The human stopped this conversation (only their /resume lifts that), or the loop brake holds it and no turn runs: a person's message here lifts it always; goal_resume says what else does, and does not lift it."
        }
        R::ConsultationChainTooLong => "Answer this question yourself, without forwarding it.",
        R::NoAuthority => {
            "You can tell them: \"I did not change that goal, because this conversation is not acting on my paired human's words alone; their next message here, in a turn with nobody else's, clears it.\""
        }
        R::InvalidArguments => "Fix the arguments and call again.",
        R::PrivateMessage => {
            "Only the person who wrote that message may see it, so no other conversation gets it. Answer it here, or ask them to write for everyone what is to go there."
        }
        R::NoText => {
            "That message has no text to hand over. Call consult with a question of yours that says what is asked, and which files it is about and where they are."
        }
        R::NoGoal => {
            "There is no active goal: goal_set sets one (goal_resume resumes a paused one). Without a goal, goal_wait needs a condition or deadline_seconds."
        }
        R::NoCommission => {
            "No commission of this conversation has that id: name the one the message or the register_worker answer gave (without an id, only the one request this turn serves is meant). A plain answer in this turn still reaches whoever asked."
        }
        R::GoalChanged => {
            "The goal changed while this turn ran: goal_get reads the current goal; goal_resume adopts it for this turn, then the other goal tools act on it."
        }
    }
}

#[cfg(test)]
mod tests {
    use daimon_core::contract::{
        ControllerOp, HoldCondition, PersonMessage, TopicGoalChange, WaitCondition,
    };
    use daimon_core::ids::ConversationId;
    use serde_json::json;

    use super::{HOLD_LONGEST_MS, consult, goal_wait, register_worker, report, topic_goal, which};

    #[test]
    fn a_goal_tool_is_anothers_only_when_it_names_it() {
        let to = json!({ "conversation": "Beta", "objective": "ship" });
        let is = |change| {
            Some(ControllerOp::TopicGoal {
                to: ConversationId::new("Beta"),
                change,
            })
        };
        let set = TopicGoalChange::Set {
            objective: "ship".into(),
        };
        assert_eq!(topic_goal("goal_set", &to), is(set));
        assert_eq!(topic_goal("goal_pause", &to), is(TopicGoalChange::Pause));
        assert_eq!(topic_goal("goal_resume", &to), is(TopicGoalChange::Resume));
        assert_eq!(topic_goal("goal_clear", &to), is(TopicGoalChange::Clear));
        for own in [
            json!({ "objective": "ship" }),
            json!({ "conversation": "" }),
        ] {
            assert_eq!(topic_goal("goal_set", &own), None);
        }
        assert_eq!(topic_goal("goal_wait", &to), None);
    }

    /// One sentence the model can pass on, with what clears it.
    #[test]
    fn a_goal_refused_for_somebody_elses_words_says_what_clears_it() {
        let said = super::way_out(daimon_core::contract::ControllerRefusal::NoAuthority);
        assert!(said.contains("I did not change that goal"), "{said}");
        assert!(said.contains("next message here") && said.contains("clears it"));
        assert_eq!(said.matches('.').count(), 1, "{said}");
    }

    #[test]
    fn a_message_is_handed_over_only_as_it_is() {
        for (args, wanted) in [
            (json!({ "to": "Beta" }), None),
            (
                json!({ "to": "Beta", "question": " ", "message": "o1" }),
                Some("o1"),
            ),
        ] {
            let Ok(ControllerOp::HandOver { to, message, .. }) = consult(&args) else {
                panic!("{args}")
            };
            assert_eq!((to.as_str(), message.as_deref()), ("Beta", wanted));
        }
        for args in [
            json!({ "to": "Beta", "question": "go", "message": "o1" }),
            json!({ "to": "Beta", "message": "o1", "hold": { "seconds": 5 } }),
            json!({ "to": "Beta", "hold": { "seconds": 5 } }),
        ] {
            let why = consult(&args).unwrap_err();
            assert!(why.ends_with("Nothing was asked"), "{args}: {why}");
        }
        let list = which(&[PersonMessage {
            id: "o1".into(),
            begins: "Beta, repair".into(),
            earlier: true,
        }]);
        assert!(
            list.ends_with(
                "\no1: «Beta, repair» (not of this turn: what this answer was asked for)"
            ),
            "{list}"
        );
    }

    #[test]
    fn a_hold_is_read_whole_or_refused_and_never_sent_at_once() {
        let ask = |hold: serde_json::Value| {
            consult(&json!({ "to": "Beta", "question": "go", "hold": hold }))
        };
        let Ok(ControllerOp::HeldConsult { when, until_ms, .. }) = ask(
            json!({ "seconds": 60, "file": "/w/end", "after": ["c1", "c2"], "expires_seconds": 90 }),
        ) else {
            panic!("not held")
        };
        let after = |commission: &str| HoldCondition::Commission {
            commission: commission.into(),
            any: false,
        };
        assert_eq!(
            when,
            [
                HoldCondition::Time { after_ms: 60_000 },
                HoldCondition::File {
                    path: "/w/end".into()
                },
                after("c1"),
                after("c2"),
            ]
        );
        assert_eq!(until_ms, 90_000);
        let Ok(ControllerOp::HeldConsult { until_ms, .. }) = ask(json!({ "file": "/w/end" }))
        else {
            panic!("not held")
        };
        assert_eq!(until_ms, HOLD_LONGEST_MS);
        for bad in [
            json!({ "expires_seconds": 90 }),
            json!({ "capacity": "target", "expires_seconds": 90 }),
            json!({ "after": 3, "expires_seconds": 90 }),
            json!("later"),
        ] {
            assert!(ask(bad.clone()).is_err(), "{bad}");
        }
        let now = consult(&json!({ "to": "Beta", "question": "go" }));
        assert!(matches!(now, Ok(ControllerOp::Consult { .. })), "{now:?}");
    }

    #[test]
    fn goal_wait_takes_conditions_and_no_command() {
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
        let on = |args: serde_json::Value| match goal_wait(&args) {
            Ok(ControllerOp::GoalWait { on, .. }) => on,
            other => panic!("{other:?}"),
        };
        let (time, a, b) = (
            WaitCondition::Time { after_ms: 5_000 },
            WaitCondition::File { path: "/a".into() },
            WaitCondition::File { path: "/b".into() },
        );
        assert_eq!(
            on(json!({ "reason": "x", "seconds": 5, "file": "/a" })),
            WaitCondition::Any {
                of: vec![time, a.clone()]
            }
        );
        assert_eq!(
            on(json!({ "reason": "x", "files": ["/a", "/b"], "all": true })),
            WaitCondition::All { of: vec![a, b] }
        );
        assert_eq!(on(json!({ "reason": "x" })), WaitCondition::Message);
        assert!(goal_wait(&json!({ "reason": "x", "files": [1] })).is_err());
    }

    #[test]
    fn a_worker_needs_a_mark_of_its_end_and_a_report_a_known_state() {
        let op =
            register_worker(&json!({ "label": "tests", "file": "/x/done", "check_seconds": 600 }));
        assert_eq!(
            op,
            Ok(ControllerOp::Worker {
                label: "tests".into(),
                on: WaitCondition::File {
                    path: "/x/done".into()
                },
                check_ms: Some(600_000),
                every_ms: None,
            })
        );
        assert!(register_worker(&json!({ "label": "tests" })).is_err());
        assert!(report(&json!({ "state": "accepted" })).is_err());
        assert!(matches!(
            report(&json!({ "state": "done", "text": "all pass" })),
            Ok(ControllerOp::Report { commission, .. }) if commission.is_empty()
        ));
    }

    #[test]
    fn what_waits_for_the_person_is_opened_with_what_and_why() {
        assert_eq!(
            report(&json!({ "state": "blocked", "what": "pay the domain", "text": "it expires" })),
            Ok(ControllerOp::ForPerson {
                what: "pay the domain".into(),
                why: "it expires".into(),
            })
        );
        for wrong in [
            json!({ "state": "blocked", "what": "pay it" }),
            json!({ "state": "done", "what": "pay it", "text": "x" }),
            json!({ "state": "blocked", "what": "pay it", "text": "x", "commission": "c-1" }),
            json!({ "state": "blocked", "what": "x".repeat(121), "text": "x" }),
            json!({ "state": "blocked", "what": "a\nb", "text": "x" }),
        ] {
            assert!(report(&wrong).is_err(), "{wrong}");
        }
    }
}
