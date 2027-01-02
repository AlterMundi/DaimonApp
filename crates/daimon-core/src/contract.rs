//! The adapter contract (A.3): one contract for every harness.
//!
//! An adapter is a process that reads [`Request`] frames on its standard
//! input and writes [`AdapterEvent`] frames on its standard output, one JSON
//! object per line. Its first frame is its [`Descriptor`]. The core routes on
//! the declared [`Capabilities`], never on the harness name, and refuses an
//! adapter whose contract major version differs from [`CONTRACT_VERSION`]
//! (§7.7). The JSON Schema for non-Rust adapters is generated from these types
//! (`schema/adapter-contract.json`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::{AttemptId, ConversationId, RequestId, SessionId, Timestamp, TurnId};
use crate::model::{
    Attachment, ConsultScope, EarlyStop, GoalStatus, InputKind, ReportState, Spend, TurnResult,
    Visibility,
};

/// A semantic version of the contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContractVersion {
    /// Incompatible changes.
    pub major: u32,
    /// Compatible additions.
    pub minor: u32,
}

/// The contract version this core implements.
pub const CONTRACT_VERSION: ContractVersion = ContractVersion {
    major: 1,
    minor: 34,
};

impl ContractVersion {
    /// Whether an adapter of this version reads the `note` of an allowed
    /// continuation; an older one drops it.
    pub(crate) fn reads_notes(self) -> bool {
        (self.major, self.minor) >= (1, 17)
    }

    /// Whether an adapter of this version answers [`Request::Rest`].
    pub(crate) fn rests(self) -> bool {
        (self.major, self.minor) >= (1, 27)
    }

    /// True when an adapter declaring `self` can serve this core.
    pub fn compatible_with(self, core: ContractVersion) -> bool {
        self.major == core.major
    }
}

/// How an adapter stops a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InterruptSupport {
    /// The harness stops the turn natively.
    Native,
    /// The proven equivalent: the core ends the session's worker and writes
    /// `interrupted`. Proven by the conformance profile (A.4).
    EndWorker,
}

/// Native goal support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct NativeGoal {
    /// The harness can set a goal.
    pub set: bool,
    /// The harness can clear a goal.
    pub clear: bool,
    /// The harness can pause a goal itself; otherwise the core enforces the
    /// pause by refusing continuations.
    pub pause: bool,
}

/// Declared capabilities (A.3 Descriptor).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct Capabilities {
    /// The native session can be resumed after a restart.
    pub resume: bool,
    /// Originals can be delivered into a running turn.
    pub steer: bool,
    /// How a turn is stopped. Required: an adapter without it is refused.
    pub interrupt: Option<InterruptSupport>,
    /// Another writer can type into the native session; the adapter reports
    /// such input as an attributed original after the fact.
    pub external_writer: bool,
    /// Native goal support, if any.
    pub native_goal: Option<NativeGoal>,
    /// Attachment media types the harness accepts.
    pub attachments: Vec<String>,
    /// The adapter acknowledges acceptance of each original.
    pub acceptance_receipt: bool,
    /// The adapter reports work evidence (tools ran) before the outcome.
    pub work_receipt: bool,
    /// The harness can read back its standing identity; otherwise the adapter
    /// attests it.
    pub identity_readback: bool,
    /// `probe` reports quota state.
    pub quota_probe: bool,
    /// The session can make controller calls.
    pub controller_tools: bool,
    /// The harness says which audience each part of a result is for (1.2).
    /// Without it the core never puts originals of different audiences in
    /// one turn, by submit or by steer, so no part can reach an audience it
    /// was not written for (J4).
    #[serde(default)]
    pub part_audiences: bool,
    /// The adapter can stop a turn at rest (1.11): once nothing that the turn
    /// started still runs, so that no command, tool or work in the background
    /// is cut ([`Request::InterruptAtRest`]). Without `steer`, the core
    /// emulates a steer with it: a person's message that comes while a turn
    /// runs ends that turn at rest, and runs at once in the next one, led by
    /// [`DURING_TURN`].
    #[serde(default)]
    pub interrupt_at_rest: bool,
    /// The adapter knows everything its harness runs, also a turn that nobody
    /// gave it (work in the background woke it, a subagent goes on), stops it
    /// and says when no turn runs (1.15, [`Request::Halt`]). Without it a
    /// Stop answers only for the turns the core gave, and says so.
    #[serde(default)]
    pub halt: bool,
    /// The adapter reports the harness's own background work (tasks,
    /// subagents) and its end ([`AdapterEvent::Background`], 1.14). Absent:
    /// it does not, and the session is told so when it registers a worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundSupport>,
    /// The adapter reports the harness's own compactions
    /// ([`AdapterEvent::Compacted`], 1.24). Absent: it does not, and nothing
    /// is given back after one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<CompactionSupport>,
}

/// What an adapter does about the harness's own compactions (1.24).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompactionSupport {
    /// The harness waits after one for what the core gives back
    /// ([`AdapterEvent::RestoreRequest`]), before the model goes on.
    /// Otherwise the next prompt carries it.
    pub at_once: bool,
}

/// What an adapter reports of the harness's own background work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BackgroundSupport {
    /// The harness reopens its native session when a task ends, so the model
    /// hears of it by itself. Otherwise only the core tells it.
    pub wakes: bool,
}

/// How one task of the harness ended, as the harness said it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct TaskEnded {
    /// The task, as it was described among the pending ones.
    pub task: String,
    /// Its id, as among the pending ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Its status, in the harness's word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Its exit code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The harness told nobody and will not (1.16): the subagent that started
    /// it was gone. The core does not wait for the harness to tell it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untold: bool,
    /// Where its output is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Returned by the adapter when it starts, versioned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Descriptor {
    /// Contract version implemented.
    pub contract: ContractVersion,
    /// Harness name (informative; never used for routing).
    pub harness: String,
    /// Harness version; a change re-runs `probe` and the conformance profile.
    pub version: String,
    /// The capability profile name the adapter runs under.
    pub profile: String,
    /// Capabilities.
    pub capabilities: Capabilities,
}

/// Everything the adapter needs to reach its own services, given explicitly
/// (never taken from the harness's ambient environment; F16).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct AdapterConfig {
    /// Named service routes.
    pub routes: Vec<(String, String)>,
    /// Placeholders the adapter's helper processes need (for example a seat
    /// proxy placeholder).
    pub placeholders: Vec<(String, String)>,
    /// A directory of this session alone where the adapter keeps a copy of the
    /// files its turns made until the core has them (1.9, #1555). Absent: it
    /// names them where they are, in the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs: Option<String>,
    /// The owner's standing identity (1.9, #1605), for the harness at the
    /// highest rank it has. The adapter attests the name in `open`, never
    /// this text. Absent: the name is all there is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing_identity: Option<String>,
    /// Where the being's own text is in `standing_identity`, its first byte
    /// and the one after its last (1.34). An adapter whose harness gives its
    /// sessions that same text by itself leaves it out of what it adds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_text: Option<(usize, usize)>,
    /// What the entry knows of the body the session serves, for the base
    /// context the adapter gives the harness after the standing identity.
    /// Absent: the adapter gives the standing identity alone, as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_context: Option<BaseContext>,
}

/// A being's own text without the copy of its standing identity that its file
/// may begin with, for a harness that reads that file by itself. Only a whole
/// copy at its start, with a blank line after it, is one.
#[must_use]
pub fn after_identity<'a>(own: &'a str, identity: &str) -> &'a str {
    let identity = identity.trim();
    let rest = own.trim_start().strip_prefix(identity);
    match rest.filter(|_| !identity.is_empty()) {
        Some(rest) if rest.trim().is_empty() => "",
        Some(rest) => match rest
            .trim_start_matches(['\r', ' ', '\t'])
            .strip_prefix('\n')
        {
            Some(after) if blank_line(after).is_some() => {
                let mut after = after;
                while let Some(next) = blank_line(after) {
                    after = next;
                }
                after
            }
            _ => own,
        },
        None => own,
    }
}

/// What follows the first line, if that line is blank.
fn blank_line(text: &str) -> Option<&str> {
    let (line, rest) = text.split_once('\n')?;
    line.trim().is_empty().then_some(rest)
}

/// What the entry tells the adapter of the body a session serves, beside
/// what the adapter knows itself (its harness, model and workspace and the
/// conversation it opens). The adapter composes from it a short block after
/// the standing identity, on open and on resume.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct BaseContext {
    /// The engine that serves the conversation, as the harness is told it.
    pub engine: String,
    /// The conversation's title, where it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_name: Option<String>,
    /// The owner's DMK writer (a wrapper of `memoryctl.py`), where one is
    /// configured. Kept for compatibility: the harness is never told a
    /// wrapper; its DMK line follows the attributed write route
    /// (`dmk_curate`) the adapter is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dmk_writer: Option<String>,
    /// Who the human paired with this daimon is: one person, whom each
    /// client of the gateway knows by an identifier of its own (the owner's
    /// file, else the entry's own paired identifier). Absent: nobody is
    /// told apart as the paired human.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human: Option<Box<PairedHuman>>,
    /// The owner-configured display name of this body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// The embodiment label of each harness's body (daimon-matrix
    /// `embodiment-labels.md`), by the harness's name: `<being>.<harness>@<host>`,
    /// derived by the entry from the owner's labels registry through the
    /// being of the body's DMK binding, its `body_ref` host and the harness.
    /// The adapter tells the one of the harness it runs, so the label follows
    /// a harness switch, and only once it accepted that same DMK binding
    /// (being and body) for the session; a harness without one, or whose
    /// binding the adapter refuses, has none. Presentation and authorship,
    /// never identity or authority.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub labels: std::collections::BTreeMap<String, BodyLabel>,
    /// The voice that reads the daimon aloud to its person, where the door of
    /// their apps wrote it down. Absent: it is not known, and nothing is said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<SpokenVoice>,
}

/// The voice that reads a daimon aloud, and who chose it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpokenVoice {
    /// How a person calls it. Absent: it is none of those they can choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub called: Option<String>,
    /// The device with which the person chose it. Absent: who set it is not
    /// known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// When it was chosen, or first seen where who set it is not known.
    pub at: Timestamp,
}

/// A body's embodiment label and the DMK binding it was derived from.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BodyLabel {
    /// `<being>.<harness>@<host>`.
    pub label: String,
    /// The binding's being.
    pub being_ref: String,
    /// The binding's body.
    pub body_ref: String,
}

/// The parts of an embodiment label as an owner once wrote them in an entry's
/// configuration (`embodiment_label`). No longer a name source: the labels
/// registry is the one; an entry only checks these against what it derives.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbodimentLabel {
    /// The being's registry name (`compaii`).
    pub being: String,
    /// The host (`itaca`).
    pub host: String,
    /// How an adapter's harness is written in the label where its own name
    /// does not read as the harness (`{"adapter name": "label name"}`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub harnesses: std::collections::BTreeMap<String, String>,
}

impl EmbodimentLabel {
    /// The label these parts make for the body running `harness`.
    #[must_use]
    pub fn of(&self, harness: &str) -> String {
        let harness = self.harnesses.get(harness).map_or(harness, String::as_str);
        format!("{}.{harness}@{}", self.being, self.host)
    }
}

/// The human paired with a daimon, as its owner describes them: a name and
/// the identifier each client knows them by.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PairedHuman {
    /// How the harness names them. Absent: the owner named nobody, and
    /// they are only "your paired human".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Each client's identifier of them.
    pub identifiers: Vec<ClientIdentifier>,
}

/// One client's identifier of a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientIdentifier {
    /// The client (`telegram`, `web`, `matrix`, ...: a surface's name).
    pub client: String,
    /// Its identifier of the person.
    pub id: String,
}

impl PairedHuman {
    /// Who wrote through `client` as `id`: this person, or somebody else.
    pub fn resolve(&self, client: &str, id: &str) -> Box<Speaker> {
        let paired = self
            .identifiers
            .iter()
            .any(|c| c.client == client && c.id == id);
        Box::new(Speaker {
            client: client.into(),
            identifier: id.into(),
            paired,
            member: false,
            evidence: None,
            name: self.name.clone().filter(|_| paired),
        })
    }
}

/// Who wrote a person's original, resolved by the core against the
/// description of the paired human: the client it came through, that
/// client's identifier, whether that identifier is the paired human's, and
/// their name where it is and the owner named them (never guessed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Speaker {
    /// The client (surface) it came through.
    pub client: String,
    /// That client's identifier of the writer, as the gateway authenticated
    /// it; empty where the door recorded nobody (a member of the tribe).
    pub identifier: String,
    /// An unnamed member of the tribe wrote it (a Tribu mention): who is not
    /// recorded, and it is never the paired human.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub member: bool,
    /// The identifier is one of the paired human's.
    pub paired: bool,
    /// What the door said of the author: carried (authenticated by the
    /// gateway) or presumed (written by default). Absent: not recorded, and
    /// so never said to be authenticated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<crate::model::AuthorEvidence>,
    /// The paired human's name; absent where the identifier is not theirs
    /// or the owner named nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One original as handed to the harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TurnInput {
    /// The original.
    pub original: crate::ids::OriginalId,
    /// The attempt carrying it.
    pub attempt: AttemptId,
    /// Author label for the prompt.
    pub author: String,
    /// Names where the answer goes and who may read it there (1.8, #1629):
    /// equal names, equal readers. Absent: not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// Where a person wrote it (1.10, #1611). Absent: no person did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<crate::model::Surface>,
    /// What the client they wrote with said of itself and its device (1.23).
    /// Absent: not known, never to be guessed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Box<crate::model::ClientSurface>>,
    /// Who that person is, where the owner described the paired human
    /// ([`BaseContext::human`]). Absent: not described, or no person wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<Box<Speaker>>,
    /// Who wrote what that person only forwarded, and when (1.15): quoted
    /// text and files, not theirs. Absent: they wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded: Option<String>,
    /// What an input that carries a file replies to (1.25); a text's own quote
    /// is in its kind. Absent: nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted: Option<String>,
    /// Input kind.
    pub kind: InputKind,
    /// Text.
    pub text: String,
    /// Files.
    pub attachments: Vec<Attachment>,
}

/// The goal as mirrored into the harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GoalView {
    /// Objective; empty when cleared.
    pub objective: String,
    /// Revision.
    pub revision: u64,
    /// Status; `None` when there is no goal.
    pub status: Option<GoalStatus>,
    /// The goal is active and waits: `goal waiting: <reason>, wakes on
    /// <condition>` ([`crate::model::GoalWait::describe`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
}

/// The prompt of a goal continuation: what the harness reads when the core
/// allows its stop hook to go on, and when the core resumes the goal itself
/// (after a restart) in a turn of its own.
pub fn continuation_prompt(objective: &str) -> String {
    format!("Continue working on the goal: {objective}")
}

/// What leads a person's message that came while a turn ran, where the
/// harness cannot take it into that turn: the core ended the turn at rest
/// ([`Request::InterruptAtRest`]), with nothing it started cut, and runs the
/// message in the next turn at once (1.11).
pub const DURING_TURN: &str = "Este mensaje llegó durante un turno activo; el trabajo en curso no se interrumpió. Evaluálo y seguí según tus instrucciones previas y lo que te dice el mensaje.";

/// A person's message as the harness reads it after [`DURING_TURN`].
pub fn during_turn(text: &str) -> String {
    format!("{DURING_TURN}\n\n{text}")
}

/// What a turn is told of the project it works for (1.30, #1914), as the core
/// read it from the project's own repository. Context for the work, attributed
/// to its project
/// and placed under the standing identity: it changes neither the identity,
/// nor permissions, destination or policy, whatever its text says.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProjectContext {
    /// The project's id.
    pub id: String,
    /// The commit its guide was read at. Absent: none could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Where it stands, in the core's words: whether that revision is known
    /// to be current, what changed and what the project does not state.
    pub status: String,
    /// The guide, when the session does not have it as it is now. Absent:
    /// the session was already given it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    /// What the harness's own subagents are given, by the harness's own
    /// mechanism; the adapter answers whether it can
    /// ([`AdapterEvent::ProjectGiven`]).
    pub brief: String,
}

/// Why a continuation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContinuationRefusal {
    /// No goal.
    NoGoal,
    /// The request carried an older goal revision.
    StaleRevision,
    /// The goal is paused or complete.
    NotActive,
    /// A human original is pending; it goes first.
    PendingHumanOriginal,
    /// The conversation is stopped or held, or the session is fenced.
    Held,
    /// A turn is already running.
    Busy,
    /// The loop brake paused the conversation until a human message or a new
    /// external result (1.2, #1636).
    Braked,
    /// The goal waits for a wake (background work of the harness, a timer or
    /// a watch of the core, any inbound item): ending the native turn is
    /// right, and something deterministic reopens it.
    Waiting,
}

/// The core's answer to a continuation request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ContinuationDecision {
    /// Continue as this turn.
    Continue {
        /// The continuation turn.
        turn: TurnId,
        /// What the harness lost when it compacted its context, from the
        /// core's record: given first in the continuation's prompt (1.13,
        /// #1802). Absent: nothing to give.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        continuity: Option<String>,
        /// The project this work is for (1.30, #1914).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<Box<ProjectContext>>,
        /// What the core says beside the goal, given last in the prompt
        /// (1.17). Absent: nothing to say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Do not continue.
    Refuse {
        /// Why.
        reason: ContinuationRefusal,
    },
}

/// A controller operation (A.3 Controller). Valid inside and outside turns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControllerOp {
    /// Set or replace the session's goal.
    GoalSet {
        /// Objective.
        objective: String,
    },
    /// Clear (complete) the session's goal.
    GoalClear,
    /// Pause the session's goal: no continuation runs until it is resumed
    /// (by the session itself or the human).
    GoalPause,
    /// Resume the session's goal: a paused, waiting or braked goal goes on,
    /// and the core continues it once the conversation may run.
    GoalResume,
    /// Read the goal.
    GoalGet,
    /// Park the active goal as waiting until a deterministic wake: no
    /// continuation becomes a turn meanwhile (core `goal_wait`, #1790).
    GoalWait {
        /// Why, as shown to the human.
        reason: String,
        /// What wakes it, besides any inbound item.
        #[serde(default)]
        on: WaitCondition,
        /// Wake anyway after this long (milliseconds).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deadline_ms: Option<u64>,
        /// How often a polled condition is checked (milliseconds).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_ms: Option<u64>,
    },
    /// Consult another conversation on behalf of the turn's original.
    Consult {
        /// The consulted conversation. Empty, with a project (1.30): this
        /// conversation's own for that project.
        to: ConversationId,
        /// The question.
        question: String,
        /// Its scope.
        scope: ConsultScope,
        /// Agreed visibility.
        visibility: Visibility,
        /// The project it is about, by id or alias (1.30, #1914): the
        /// conversation of the other side that works for it answers. Never
        /// guessed: absent, none is named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// The project this conversation works for (1.30, #1914), fixed since it
    /// was created: read it with the projects there are and with this
    /// conversation's own for each one.
    Project {
        /// Start this conversation's own for that project again, with a new
        /// history, once nothing runs in it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        renew: Option<String>,
    },
    /// Hand a message of the paired human over to another conversation, word
    /// for word (1.26). A call of its own: an earlier core drops it, and never
    /// sends another message than the one meant.
    HandOver {
        /// The conversation that gets it; empty as in [`Self::Consult`].
        to: ConversationId,
        /// Which message, by the id [`ControllerReply::WhichMessage`] gave.
        /// Absent: the only one of theirs in the turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Its scope.
        scope: ConsultScope,
        /// Agreed visibility.
        visibility: Visibility,
        /// As in [`Self::Consult`] (1.30).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// Register external work the session started (a CLI worker, a build, a
    /// job): a commission to a worker of its own. Its end comes back as a
    /// result, with a goal or without one, also after a restart.
    Worker {
        /// Its name, as shown.
        label: String,
        /// What marks its end.
        on: WaitCondition,
        /// When it is looked at first if it has not ended (milliseconds).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        check_ms: Option<u64>,
        /// How often its mark is checked (milliseconds).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_ms: Option<u64>,
    },
    /// Say where a commission stands: one this conversation serves (whoever
    /// asked is told), or one it asked for or started (it is settled).
    Report {
        /// Its id, as the core named it. Empty: the one the turn serves.
        #[serde(default)]
        commission: String,
        /// Where it stands. Only `done` and `declined` close it.
        state: ReportState,
        /// In words: the result, what is missing, or why not.
        #[serde(default)]
        text: String,
    },
    /// Something waits for the person (1.17): a commission of this
    /// conversation, blocked from the start and shown to them. `Report`
    /// closes it; so can the person, alone.
    ForPerson {
        /// What they are asked to do, decide or give access to.
        what: String,
        /// What is blocked until then, and why.
        why: String,
    },
    /// Create a topic on this conversation's surface, owned by this core from
    /// its first moment (#1778). No human original is needed; the result
    /// comes back to the conversation as an input.
    CreateTopic {
        /// The topic's name.
        name: String,
    },
    /// Change another conversation's goal (1.21). The authority is a
    /// person's, on whose message or goal the turn stands, or the scope the
    /// owner gave this conversation. Its core applies the change and the
    /// outcome comes back as a consultation's answer does. An earlier core
    /// drops the call and changes nothing.
    TopicGoal {
        /// The other conversation.
        to: ConversationId,
        /// The change.
        change: TopicGoalChange,
    },
    /// Consult another conversation once every condition holds (1.22),
    /// decided by the core with no model turn. If they do not hold in time
    /// nothing is sent and the caller is told. A call of its own and not a
    /// field of `Consult`, so an earlier core drops it and never sends early.
    HeldConsult {
        /// Target conversation.
        to: ConversationId,
        /// The question.
        question: String,
        /// Consulted side's scope.
        scope: ConsultScope,
        /// Agreed visibility.
        visibility: Visibility,
        /// As in [`Self::Consult`] (1.30).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        /// All of them must hold.
        when: Vec<HoldCondition>,
        /// It expires after this long (milliseconds; at most 7 days).
        until_ms: u64,
    },
    /// Read what was said in this conversation before, in any of its sessions
    /// (1.28). It changes nothing, and names no other conversation.
    History(HistoryAsk),
}

/// What to read of the conversation's record (1.28): one of the three, or
/// none for the list of its sessions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct HistoryAsk {
    /// Words to look for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// A session to read, by the id the list gives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// A turn to read whole, by the id a search gives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    /// Where an earlier answer said that it goes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<String>,
}

/// A change one conversation asks of another's goal (1.21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum TopicGoalChange {
    /// Set or replace it.
    Set {
        /// Objective.
        objective: String,
    },
    /// Pause it.
    Pause,
    /// Resume it.
    Resume,
    /// Mark it complete.
    Clear,
    /// Change nothing: say what it is, with its revision (1.26).
    Show,
    /// Only while the goal is at this revision, so nobody undoes what they
    /// have not read (1.26). An earlier core reads no such change and is
    /// asked it in words.
    IfRevision {
        /// The revision the caller read.
        revision: u64,
        /// The change.
        then: Box<TopicGoalChange>,
    },
}

/// What a held consultation waits for (1.22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HoldCondition {
    /// After this long.
    Time {
        /// Milliseconds.
        after_ms: u64,
    },
    /// A systemd unit that is no longer active.
    Unit {
        /// Unit name.
        unit: String,
        /// The user's manager.
        #[serde(default)]
        user: bool,
    },
    /// A file that appears, or changes after the call.
    File {
        /// Absolute path.
        path: String,
    },
    /// Another commission of the caller is done.
    Commission {
        /// Its id.
        commission: String,
        /// Closed in any way is enough.
        #[serde(default)]
        any: bool,
    },
}

/// What wakes a goal parked by `goal_wait`, relative to the call; the core
/// stores it as a [`crate::model::WakeOn`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitCondition {
    /// Only an inbound item or the deadline.
    #[default]
    Message,
    /// After this long.
    Time {
        /// Milliseconds.
        after_ms: u64,
    },
    /// A systemd unit that is no longer active.
    Unit {
        /// Unit name.
        unit: String,
        /// The user's manager.
        #[serde(default)]
        user: bool,
    },
    /// A file that appears or changes (absolute path).
    File {
        /// Path.
        path: String,
    },
    /// Any of several conditions (of the ones above, not a message).
    Any {
        /// The conditions.
        of: Vec<WaitCondition>,
    },
    /// All of several conditions, each at its own moment.
    All {
        /// The conditions.
        of: Vec<WaitCondition>,
    },
}

/// Reply to a controller call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum ControllerReply {
    /// Done; the goal as it stands after the call, if any.
    Ok {
        /// The goal after the call.
        goal: Option<GoalView>,
        /// A consultation opened by the call.
        consultation: Option<crate::ids::ConsultationId>,
        /// A topic creation the call requested (#1778).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        topic: Option<crate::ids::TopicCreationId>,
        /// What the session needs to know about it, in words.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// Refused, with a typed reason.
    Refused {
        /// Why.
        reason: ControllerRefusal,
    },
    /// Refused: the call hands over a message of the person's and does not say
    /// which one, or names none of these (1.26).
    WhichMessage {
        /// Those it can name.
        messages: Vec<PersonMessage>,
    },
    /// Refused: the project it names is not one of the owner's list (1.30,
    /// #1914). Nothing was done.
    UnknownProject {
        /// The projects there are.
        known: Vec<String>,
        /// Why the name was not taken.
        why: String,
    },
    /// Refused, in words that say what to do instead (1.30). Nothing was
    /// done.
    NotDone {
        /// Why.
        why: String,
    },
    /// The answer to [`ControllerOp::History`] (1.28).
    History {
        /// It was read; else `text` says why not.
        read: bool,
        /// In words, as the model reads it.
        text: String,
    },
}

/// A message of the paired human that a session can hand over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PersonMessage {
    /// Its id.
    pub id: String,
    /// How it begins.
    pub begins: String,
    /// It is no message of this turn, but the one that the answer read in it
    /// was asked for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub earlier: bool,
}

/// Why a controller call was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ControllerRefusal {
    /// The capability belongs to an older session revision, or the call
    /// names a turn of the session that already ended.
    StaleCapability,
    /// The adapter did not declare `controller_tools`.
    NotDeclared,
    /// Outside the caller's scope (for example an arbiter forwarding or
    /// setting a goal).
    OutOfScope,
    /// The target is not reachable from this conversation.
    Unreachable,
    /// A consultation needs a turn covering an original.
    NoOriginal,
    /// The turn delivers a chain's result whose human authority ended: the
    /// human stopped the conversation after the chain began, or the goal
    /// that authorized it was withdrawn or changed (#1634).
    ChainRevoked,
    /// The human stopped the conversation, the loop brake paused it, or its
    /// goal is paused: a human message or decision comes first (1.4, #1636).
    Paused,
    /// The question this turn serves already comes from a chain of as many
    /// consultations as are allowed, each opened to serve the one before:
    /// answer it without forwarding it (1.7, #1679).
    ConsultationChainTooLong,
    /// The call's arguments are not acceptable (for example a topic name
    /// that is empty, too long or has control characters).
    InvalidArguments,
    /// The call needs an active goal and there is none.
    NoGoal,
    /// The call comes from a continuation of a goal revision that is no
    /// longer current: the goal was replaced or cleared while the turn ran.
    /// Nothing was changed (review of #1798, round 4).
    GoalChanged,
    /// Another conversation's goal changes only by a person's word or by the
    /// scope the owner gave to coordinate, and the call has neither (1.21).
    NoAuthority,
    /// No commission of this conversation, asked or served, has that id; or
    /// the turn serves none, or several, and the call names none.
    NoCommission,
    /// Only its writer may see the message, so it is not handed over (1.26).
    PrivateMessage,
    /// The message has no text to hand over: files, or a sticker (1.26).
    NoText,
}

/// How the harness answered a steer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SteerAck {
    /// Proven not sent; it stays queued.
    Declined,
    /// Delivered into the running turn.
    Incorporated,
}

/// Standing identity as checked at `open`, once per session revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IdentityCheck {
    /// Read back from the harness.
    Readback {
        /// What the harness reports.
        identity: String,
    },
    /// Attested by the adapter where no readback exists.
    Attestation {
        /// What the adapter attests.
        identity: String,
    },
}

/// What an adapter found about one turn after reopening (late evidence).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RecoveredTurn {
    /// The turn.
    pub turn: TurnId,
    /// Acknowledgements the native record holds, per attempt.
    pub attempts: Vec<(AttemptId, SteerAck)>,
    /// The outcome the native record holds, if any.
    pub outcome: Option<TurnResult>,
    /// As in [`AdapterEvent::Outcome`] (1.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_early: Option<EarlyStop>,
    /// The attempts that may have reached the harness (1.9): any other was lost
    /// with the worker before that. None where the adapter cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given: Option<Vec<AttemptId>>,
}

/// Quota state reported by `probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QuotaState {
    /// Work can start now.
    pub available: bool,
    /// When it is expected to reset.
    pub reset: Option<Timestamp>,
}

/// Result of `probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProbeResult {
    /// Model-free health.
    pub healthy: bool,
    /// Harness version.
    pub version: String,
    /// Identity check.
    pub identity: IdentityCheck,
    /// Quota state, where `quota_probe` is declared.
    pub quota: Option<QuotaState>,
    /// Contract 1.1-1.2: evidence that the external writer yielded, given
    /// with a probe. From 1.3 a probe is read-only and never yields the
    /// writer: the evidence comes from [`Request::YieldWriter`] for one
    /// handover ([`AdapterEvent::WriterYielded`]); the core ignores this
    /// field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer_yielded: Option<String>,
}

/// Gateway → adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Create or resume the native session in that workspace.
    Open {
        /// Session.
        session: SessionId,
        /// Conversation.
        conversation: ConversationId,
        /// Workspace.
        workspace: String,
        /// Identity the session is served as.
        identity: String,
        /// Native session to resume.
        native_session: Option<String>,
        /// Continuity seed for a new native session.
        seed: Option<String>,
        /// Explicit configuration (F16).
        config: Box<AdapterConfig>,
        /// Turns the core is waiting to recover.
        recovering: Vec<TurnId>,
    },
    /// First phase of submit: prepare; nothing reaches the model yet.
    Prepare {
        /// Turn.
        turn: TurnId,
        /// Originals.
        inputs: Vec<TurnInput>,
        /// What the harness lost when it compacted its context, from the
        /// core's record: the last exchanges with the human, their open
        /// requests and the decisions they stated. Given before the inputs
        /// (1.13, #1802). Absent: nothing to give.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        continuity: Option<String>,
        /// The project this turn works for (1.30, #1914). Absent: none was
        /// named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<Box<ProjectContext>>,
    },
    /// The answer to [`AdapterEvent::RestoreRequest`] (1.24): what the harness
    /// lost when it compacted, given now.
    Restore {
        /// The request.
        request: RequestId,
        /// As in [`Request::Prepare`]. Absent: nothing is owed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        continuity: Option<String>,
        /// The project it works for, whole again (1.30, #1914).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<Box<ProjectContext>>,
    },
    /// Second phase of submit: exposure is recorded; send to the model.
    Commit {
        /// Turn.
        turn: TurnId,
    },
    /// Deliver an original into the running turn.
    Steer {
        /// Turn.
        turn: TurnId,
        /// The original.
        input: TurnInput,
    },
    /// Stop that turn at the next safe boundary.
    Interrupt {
        /// Turn.
        turn: TurnId,
    },
    /// Contract 1.11, where `interrupt_at_rest` is declared: stop that turn
    /// once the harness took its prompt (accepted) and nothing it started
    /// still runs (no tool, command, subagent or work in the background that
    /// a stop would cut, including what the harness was allowed to run and
    /// has not reported yet, and daemons of its own turns), and not before. Where that
    /// moment does not come, the turn ends by itself. A later
    /// [`Request::Interrupt`] stops it at once.
    InterruptAtRest {
        /// Turn.
        turn: TurnId,
    },
    /// Contract 1.15, where `halt` is declared: a person stopped the
    /// conversation. Stop whatever turn the harness runs, whoever opened it,
    /// and let none that it opens by itself go on, until `on` is false.
    /// Answered by [`AdapterEvent::Halted`].
    Halt {
        /// The Stop this is of. Each Stop has another number for as long as
        /// the worker lives, and the same one lets go of it.
        order: u64,
        /// False: the person resumed it.
        on: bool,
    },
    /// Contract 1.27: this core would leave for another release. Say what the
    /// harness runs that would end or be lost with this worker. Changes
    /// nothing. Answered by [`AdapterEvent::Rests`].
    Rest,
    /// Mirror the core goal.
    GoalSync {
        /// Goal.
        goal: GoalView,
    },
    /// Move working state. Always answered, within the adapter's limit for a
    /// start: [`AdapterEvent::Relocated`], or [`AdapterEvent::RelocateFailed`]
    /// where the harness refused or did not confirm. What is asked after it is
    /// taken after that answer.
    Relocate {
        /// New workspace.
        workspace: String,
    },
    /// Model-free health and identity check. Read-only: it never changes
    /// who can write into the native session (contract 1.3).
    Probe,
    /// Contract 1.3 (core M4): where `external_writer` is declared. With a
    /// handover id, the adapter makes the external writer yield the native
    /// session (a console detaches its clients) and keeps it from writing
    /// again (refusing new attachments) until it is reclaimed: `None`, or a
    /// new worker of the session. Answered by [`AdapterEvent::WriterYielded`].
    YieldWriter {
        /// The handover the writer yields for; `None` reclaims it (the
        /// handover was aborted and the conversation stays).
        handover: Option<String>,
    },
    /// Answer to a continuation request.
    Continuation {
        /// Request.
        request: RequestId,
        /// Decision.
        decision: ContinuationDecision,
    },
    /// Answer to a controller call.
    Controller {
        /// Call.
        call: RequestId,
        /// Reply.
        reply: ControllerReply,
    },
}

/// The exact process that keeps a session from opening, as the record of that
/// session names it (1.31).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Holder {
    /// Its number.
    pub pid: u32,
    /// When it started, as the kernel says it: another process that has the
    /// number later has another.
    pub start: u64,
    /// It was stopped, by a signal or a debugger, when this was said.
    #[serde(default)]
    pub stopped: bool,
    /// It is proven to be of this state directory. No: it may be of another
    /// conversation, whose record came here.
    #[serde(default)]
    pub proven: bool,
}

impl Holder {
    /// Whose it is and what whoever may end it has to know, in Spanish and
    /// English: the same wherever it is told.
    #[must_use]
    pub const fn told(&self) -> [&'static str; 2] {
        if self.proven {
            [
                "Es de una sesión anterior de este Topic. Puede estar trabajando, pausado o sin poder escribir algo: si se lo termina, puede perderse una respuesta. Nada acá lo termina: se hace a mano, y solo con la palabra de la persona que espera.",
                "It is of an earlier session of this Topic. It may be at work, paused or unable to write something: if it is ended, an answer may be lost. Nothing here ends it: that is done by hand, and only with the word of the person who waits.",
            ]
        } else {
            [
                "No está probado que sea de este Topic: puede ser de otro, y estar trabajando. Nada acá lo termina, y no alcanza con la palabra de quien espera acá: primero hay que saber de quién es.",
                "It is not proven to be of this Topic: it may be of another one, and at work. Nothing here ends it, and the word of the person who waits here is not enough: first find out whose it is.",
            ]
        }
    }
}

/// Adapter → Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AdapterEvent {
    /// First frame.
    Descriptor {
        /// The descriptor.
        descriptor: Descriptor,
    },
    /// The session is open.
    Opened {
        /// Native session reference.
        native_session: String,
        /// Identity check.
        identity: IdentityCheck,
        /// Late evidence about turns the core is recovering.
        recovered: Vec<RecoveredTurn>,
    },
    /// The session could not be opened.
    OpenFailed {
        /// Why.
        reason: String,
        /// All that an earlier worker of the session ran has ended (1.10): the
        /// session is this one's, though it cannot open. Absent: not known.
        #[serde(default)]
        ended: bool,
        /// The harness says that its account does not serve, for example a
        /// login that expired (1.27): no other release would open it.
        #[serde(default)]
        account: bool,
        /// This worker waits for whoever may still write the session, passes a
        /// stop on to it, and opens the session after it (1.29). Absent: not
        /// known, and the core may replace this worker, also under a Stop.
        #[serde(default)]
        waits: bool,
        /// The harness said that the session's native history no longer
        /// exists (1.30): opening it again cannot work. Never guessed. An
        /// adapter that starts its harness with a turn says it then, after
        /// that turn's outcome.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        gone: bool,
        /// Whoever still has the session, with `waits` (1.31). Absent: nobody
        /// has it, or it is not known who.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        holder: Option<Holder>,
    },
    /// The turn is prepared; nothing has reached the model.
    Prepared {
        /// Turn.
        turn: TurnId,
    },
    /// Whether the harness's own subagents get the project this turn was
    /// given (1.30, #1914). Said once per turn that has one; never said: it
    /// is not known that they do.
    ProjectGiven {
        /// Turn.
        turn: TurnId,
        /// The harness gives it to each of them.
        subagents: bool,
    },
    /// The harness accepted an original.
    Accepted {
        /// Turn.
        turn: TurnId,
        /// Attempt.
        attempt: AttemptId,
    },
    /// A draft of the answer.
    Progress {
        /// Turn.
        turn: TurnId,
        /// Text.
        text: String,
    },
    /// The harness completed an authored message while its turn goes on (1.7,
    /// optional, #1687): the core delivers it at once where a person waits.
    /// The outcome still carries every part of the result, and the core then
    /// delivers only the rest.
    Message {
        /// Turn.
        turn: TurnId,
        /// Its number in the turn: the same one is the same message.
        number: u32,
        /// Text.
        text: String,
    },
    /// Work goes on for a person's message that has no words yet, after
    /// everything the adapter could do to get them first (1.7, optional,
    /// #1687): the core tells the person so.
    Silent {
        /// Turn.
        turn: TurnId,
    },
    /// Work happened (a tool ran, or still runs) with this spend. It is also
    /// the evidence that keeps a turn within its deadline, which measures
    /// silence: an adapter repeats it, with no spend, while one tool runs
    /// for long or the model works without writing text (1.6).
    Work {
        /// Turn.
        turn: TurnId,
        /// Spend so far.
        spend: Spend,
        /// How many tools run now, for a person to see (1.16, optional).
        /// Absent: the adapter does not say, and what it said stands.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tools: Option<u32>,
    },
    /// A controller call.
    ControllerCall {
        /// Call id.
        call: RequestId,
        /// The turn it was made from, if any.
        turn: Option<TurnId>,
        /// Operation.
        op: ControllerOp,
    },
    /// The only terminal event of a turn.
    Outcome {
        /// Turn.
        turn: TurnId,
        /// Result.
        result: TurnResult,
        /// Whether a tool ran in the turn, when the adapter can tell (1.4,
        /// #1636). Absent means unknown, never "no".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ran_tool: Option<bool>,
        /// The harness ended a completed result before the answer's own end
        /// (1.5, #1637). Absent: nothing to report.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stopped_early: Option<EarlyStop>,
    },
    /// Text the native session wrote outside any turn: after an interrupt,
    /// or woken by its own background work (1.6, #1680). Sent again with the
    /// same id after a reopen, for a core that may have missed it.
    LateText {
        /// Its id, unique and stable: the core publishes each one once.
        id: String,
        /// The turn that started the work, when the adapter knows it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<TurnId>,
        /// Text.
        text: String,
    },
    /// Answer to a steer.
    Steered {
        /// Attempt.
        attempt: AttemptId,
        /// Answer.
        ack: SteerAck,
        /// The harness took it, and its model has not read it yet (1.12,
        /// optional, #1795): until [`AdapterEvent::SteerRead`] says it did,
        /// no words or notice of the turn answer its original. Absent: read
        /// when it is incorporated.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unread: bool,
    },
    /// The model read this steer (1.12, optional, #1795), before or after
    /// its answer: from now the words and notices of its turn answer its
    /// original, and nothing the turn said before.
    SteerRead {
        /// Attempt.
        attempt: AttemptId,
    },
    /// Answer to [`Request::Halt`] (1.15), again each time it changes until
    /// the halt is over: with `runs`, a turn that the core did not give, or a
    /// subagent, is at work and was asked to stop. Without it, every kind of
    /// work is known to be over: evidence of the harness now, never an
    /// assumption, and only for now. An adapter that cannot tell says so in
    /// `runs`.
    Halted {
        /// The Stop it answers: one of an earlier Stop says nothing of the
        /// one that holds now.
        order: u64,
        /// What still runs, in words for a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runs: Option<String>,
        /// Work without a model that goes on in the background (a command):
        /// a Stop does not end it, and a turn that its end opens is told
        /// (`runs`) and stopped. It ends with the worker.
        #[serde(default)]
        background: Vec<String>,
    },
    /// Answer to [`Request::Rest`] (1.27).
    Rests {
        /// What still runs, in words for a person; also that the adapter
        /// cannot tell. Without it nothing runs: evidence of the harness
        /// now, never an assumption.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runs: Option<String>,
    },
    /// The goal was mirrored.
    GoalSynced {
        /// Revision mirrored.
        revision: u64,
    },
    /// The relocation is settled.
    Relocated {
        /// Workspace.
        workspace: String,
    },
    /// The relocation was refused, or not confirmed in time; nothing moved.
    RelocateFailed {
        /// Why.
        reason: String,
        /// The workspace that was refused (contract 1.1). A failure of an
        /// older relocation never cancels a newer one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
    },
    /// Result of `probe`.
    Probed {
        /// Result.
        result: ProbeResult,
    },
    /// Answer to [`Request::YieldWriter`] (contract 1.3).
    WriterYielded {
        /// The handover it answers (`None` for a reclaim).
        handover: Option<String>,
        /// The evidence that no external writer can write now, if so; a
        /// quiet console is not evidence.
        evidence: Option<String>,
    },
    /// Where the harness keeps the native session's transcript, once it is
    /// known and whenever it moves: a later session of the conversation names
    /// it in its continuity seed, so that the archived history can be read.
    Transcript {
        /// Its path.
        path: String,
    },
    /// The harness is ready to continue its goal (for example from a stop
    /// hook); the core decides.
    ContinuationRequest {
        /// Request id.
        request: RequestId,
        /// Goal revision the harness holds.
        goal_revision: u64,
    },
    /// The harness's own background work now (its background tasks),
    /// sent whenever it changes; empty when none is left. A continuation
    /// requested while some is pending parks the goal as waiting, and its end
    /// wakes it: the harness's notification reopens the native turn.
    Background {
        /// The pending tasks, as the harness describes them.
        tasks: Vec<String>,
        /// The id of each of `tasks`, in the same order (1.14): two tasks may
        /// be described alike. Empty where the harness gives none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ids: Vec<String>,
        /// Those that ended since the last report, where the harness says
        /// how (1.14).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ended: Vec<TaskEnded>,
        /// The ids of those whose end the harness itself told the model, in a
        /// native turn that then completed (1.14), or tells the subagent that
        /// started the task. The core tells the others.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        told: Vec<String>,
        /// The ids of those whose end the model has to read in a native turn
        /// that still runs (1.28). While a report names one the core does not
        /// tell it, however long that takes: the next report has it in `told`,
        /// or in neither where that turn was cut.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reading: Vec<String>,
    },
    /// The harness compacted the native session's context by itself: earlier
    /// messages are now its own summary (1.13, #1802). The core gives the
    /// next prompt of the session a continuity block from its record.
    /// Optional: an adapter that cannot tell never sends it.
    Compacted {
        /// The turn that ran when it happened, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<TurnId>,
    },
    /// The harness began to compact its context while the turn runs, or left
    /// it without having compacted (1.33): the model says nothing meanwhile.
    /// [`AdapterEvent::Compacted`] and the turn's end finish it too.
    /// Optional: an adapter that cannot tell never sends it.
    Compacting {
        /// The turn that waits for it.
        turn: TurnId,
        /// Whether it compacts now.
        now: bool,
    },
    /// The harness compacted and waits, before its model goes on, for what
    /// the core gives back (1.24): [`Request::Restore`]. An adapter that got
    /// no answer in its own time lets the harness go on, and the next prompt
    /// carries it.
    RestoreRequest {
        /// Names the answer.
        request: RequestId,
    },
    /// The harness took all of what that request was answered (1.24): said
    /// once the last part of it was handed over, never before.
    Restored {
        /// The request.
        request: RequestId,
        /// The bytes given, frames included.
        bytes: u64,
    },
    /// What the latest compaction lost was not given before the model went
    /// on (1.24): the next prompt carries it.
    NotRestored {
        /// Why, in words.
        why: String,
    },
    /// Input someone wrote directly into the native session. With an id it may
    /// be sent again after a reopen, for a core that may have missed it (1.9).
    ExternalOriginal {
        /// Its id, unique and stable: the core keeps each one once.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Attribution.
        label: String,
        /// Text.
        text: String,
    },
}

/// The JSON Schema of both directions of the contract.
pub fn schema() -> serde_json::Value {
    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct AdapterContract {
        version: ContractVersion,
        request: Request,
        event: AdapterEvent,
    }
    serde_json::to_value(schemars::schema_for!(AdapterContract)).unwrap_or_default()
}
