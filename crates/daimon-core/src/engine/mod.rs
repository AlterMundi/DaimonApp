//! The state machine of the core.
//!
//! [`Core`] owns the state and the store. Every public operation takes the
//! current time, changes the state, decides what to ask of the adapters
//! ([`Effect`]), and commits the changed documents with their outbox events
//! in one transaction before returning. The caller (the [`crate::host`])
//! carries out the effects only after that commit, so whatever an adapter is
//! told is already durable: exposure is recorded before `commit` is sent and
//! before a steer is offered (B2).
//!
//! An operation that fails leaves the state as it was committed: the core
//! reloads from the store and drops the pending effects.

mod aloud;
mod arbiter;
mod back;
mod brake;
mod children;
mod commission;
pub mod continuity;
mod control;
mod crossing;
mod deadline;
mod door;
mod files;
mod halt;
mod hand_over;
mod handover;
mod heard_aside;
mod held;
mod holds;
mod module;
mod pause;
pub mod progress;
mod project;
mod queue;
mod recall;
mod restart;
mod sessions;
mod speaks;
pub mod status_line;
mod topic_goal;
pub use topic_goal::GIVEN_AGAIN;
mod topics;
mod turns;
mod voice;
mod wait;
mod words;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::client::{Place, stored};
use crate::contract::{AdapterConfig, Capabilities, Descriptor, ProbeResult, Request};
use crate::error::CoreError;
use crate::events::{CoreEvent, EventKind};
use crate::files::Root;
use crate::ids::{
    AttemptId, ConsultationId, ConversationId, DeliveryId, HarnessName, HoldId, HumanId, Listened,
    OriginalId, SessionId, Timestamp, TopicCreationId, TurnId,
};
use crate::model::{
    Attempt, Audience, BindingState, Consultation, ConsultationState, Conversation,
    ConversationProject, Delivery, DeliveryKind, DeliveryState, Goal, Hold, Key, ModuleRecord,
    Original, Phase, ProgressText, ProjectMark, ResolveAction, Session, SpeaksTo, TopicCreation,
    Turn,
};
use crate::store::{DocWrite, Store};
use crate::wake::Wake;

pub use arbiter::{ArbiterQuota, ArbiterUse};
pub use children::{ProjectStands, ProjectView};
pub use commission::{Blocked, Ended, Settled};
pub(crate) use control::renewed_key;
pub use control::{
    ControllerToken, GoalChange, GoalReport, HumanGoal, NewConversation, human_renew_reason,
};
pub use crossing::{Stands, Successor};
pub use handover::{
    BUNDLE_FORMAT, ConversationBundle, DORMANT_HOLD, HANDOVER_HOLD, Rest, ReturnKey, WriterYield,
};
pub use held::HeldRequest;
pub use holds::{AskHoldings, HoldKind, Holding, HoldingSeen};
pub use module::{
    BudgetCharge, MODULE_RECORD_MAX_BYTES, ModuleCommit, ModuleCommitted, ModuleExpect,
    ModuleRefusal, ModuleSet,
};
pub use pause::{PauseRow, Paused, PausedMs};
pub use project::LOOK_MAX_MS;
pub use queue::{Incoming, Received};
pub use turns::people_time;
pub use wait::{Watch, look};

/// Tunables of the core. Every bound of F12 is here.
#[derive(Debug, Clone)]
pub struct CoreConfig {
    /// Whether this entry's Telegram writer keeps one progress message per
    /// turn (#1931): it can edit a message, and take the answer out of it.
    /// Without, each text of a running turn is a message of its own.
    pub progress_message: bool,
    /// The one conversation where every conversation of a being is shown that
    /// is only in the app: what a conversation of its own notices goes there.
    /// `None`: each has its own place.
    pub app_home: Option<String>,
    /// The one person who sees what this core's conversations show, where
    /// their host knows that nobody else does: its home is that person's own
    /// chat. `None`: others may be there.
    pub shown_to: Option<HumanId>,
    /// How long a turn may stay silent (no text, tool, acknowledgement or
    /// call from its adapter) before the core asks it to stop and, without
    /// an outcome, records it uncertain. Evidence of work starts it again.
    pub turn_deadline_ms: u64,
    /// How long a turn may run whatever it reports: the safety net for a
    /// harness that hangs inside a tool. Never below `turn_deadline_ms`.
    pub turn_max_ms: u64,
    /// How long after an interrupt request the core ends the worker.
    pub interrupt_grace_ms: u64,
    /// How long a worker may take to get a turn ready. One that does not is
    /// ended, and the turn, which nobody has seen, is given back: its
    /// originals are retained and sent again (#1667). A committed turn is
    /// never bounded by it.
    pub prepare_deadline_ms: u64,
    /// Retry delay of a `retained_unsent` original without a reset time,
    /// after its first refusal. It doubles with each further refusal of the
    /// same original, up to `retry_backoff_max_ms`, so a cause that never
    /// clears by itself is not retried at the same pace forever (old engine
    /// #1549, docs/core-forward-port.md).
    pub retry_backoff_ms: u64,
    /// The longest retry delay of a `retained_unsent` original. The retry
    /// is never abandoned.
    pub retry_backoff_max_ms: u64,
    /// When a commission (a consultation, or external work) is checked first,
    /// if nobody closed it. Each further check comes twice as late.
    pub consultation_deadline_ms: u64,
    /// The checks of one commission over its whole life: at the last one it
    /// is `blocked`, its owner is told, and it is not checked again.
    pub commission_checks: u32,
    /// A consultation may name a conversation this core does not serve: the
    /// host asks it through the other engine (#1728). Off by default.
    pub outside_consult: bool,
    /// This core's conversations may change the goal of others without the
    /// person's message behind each change. On by default: the person's
    /// standing grant is for every conversation of theirs, and only they
    /// take it from one.
    pub coordinates: bool,
    /// This core serves the daimon's general conversation: what the paired
    /// person asks in a message of theirs there may also resume a goal they
    /// paused in its own topic. Off by default.
    pub general: bool,
    /// Requests one conversation has open at once with others: the next one
    /// waits, in order, and is sent by itself when one closes.
    pub open_requests_limit: usize,
    /// What each conversation may ask of an arbiter here (`c-arbiter`).
    pub arbiter_quota: ArbiterQuota,
    /// Sessions open only with a verified identity binding (F11).
    pub require_binding: bool,
    /// Sessions serve only with a passing conformance record (R4).
    pub require_conformance: bool,
    /// Turns a conversation runs on its own, with no human message and no
    /// new external result, before it pauses (the loop brake, #1636):
    /// continuations of a goal no human set, and rounds of consultations.
    pub automatic_limit: u32,
    /// The same for a conversation on one of these harnesses, instead of
    /// `automatic_limit`: it follows the harness it is on.
    pub automatic_limits: BTreeMap<String, u32>,
    /// How long after each failed turn a conversation held for its failed
    /// automatic turns (#1833) tries one thing that waits, the last wait
    /// repeated: a failure that ends by itself needs no person to go on.
    /// Empty: only a person does.
    pub failure_trials_ms: Vec<u64>,
    /// Consultations in one chain, each opened while serving the one before
    /// (#1679). The next one is refused; the questions are still answered.
    pub consult_chain_limit: u32,
    /// The same for continuations of a goal a human set, who leaves it
    /// working on purpose: a backstop only.
    pub human_goal_limit: u32,
    /// Continuations in a row that ran no tool before it pauses.
    pub idle_limit: u32,
    /// Continuations in a row, each granted less than `quick_ms` after the
    /// one before, before it pauses: such turns do no work, whatever tool
    /// they run.
    pub quick_limit: u32,
    /// See `quick_limit`.
    pub quick_ms: u64,
    /// Outbox bound by age.
    pub outbox_max_age_ms: u64,
    /// Outbox bound by rows.
    pub outbox_max_rows: u64,
    /// Progress drafts kept per turn.
    pub progress_keep: usize,
    /// Explicit configuration handed to every adapter at `open` (F16).
    pub adapter: AdapterConfig,
    /// A prefix for the ids this core issues, so two cores that hand
    /// conversations to each other (M4) never issue the same id. Empty by
    /// default.
    pub id_space: String,
    /// The first re-check after a continuation that ran no tool: the goal
    /// waits this long, doubling with each such continuation in a row, up to
    /// `wait_backoff_max_ms` (the loop brake stays the last resort). Zero:
    /// no back-off, only the brake.
    pub wait_backoff_ms: u64,
    /// See `wait_backoff_ms`.
    pub wait_backoff_max_ms: u64,
    /// How long the harness's own turn is given after its background work
    /// ended before the core continues the goal itself.
    pub wait_background_grace_ms: u64,
    /// The longest a goal waits for the harness's background work: it is
    /// checked again then, whatever the harness reported (a process that
    /// died without its worker reports nothing more).
    pub wait_background_max_ms: u64,
    /// An entry that journals what arrives for the conversation (its human's
    /// messages, also one whose voice is still being written down, and a
    /// Stop) before the core sees it: the goal a session change carried, and
    /// every active goal a restart recovers (the entry replays its journal
    /// beside the recovered workers), is not continued until the entry says
    /// that nothing of the conversation waits there
    /// ([`Core::ingress_accounted`]), so neither the human nor a Stop is
    /// overtaken by it. False (no journal): it goes on at once.
    pub ingress_gate: bool,
    /// The owner's files that direct this conversation, given back after a
    /// compaction.
    pub direction: Option<std::sync::Arc<dyn crate::direction::Direction>>,
    /// The release that is to serve instead of this one, as the entry sees
    /// it. None: this core never leaves by itself.
    pub successor: Option<std::sync::Arc<dyn Successor>>,
    /// Where projects and their guides are read (#1914). None: no project
    /// can be named here.
    pub projects: Option<std::sync::Arc<dyn crate::project::Projects>>,
    /// How many turns of a conversation and of those it keeps for projects
    /// (#1784) run at once.
    pub project_conversations: usize,
    /// A project's conversation with nothing to do ends its harness after
    /// this long (milliseconds); its session stays.
    pub project_rest_ms: u64,
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            turn_deadline_ms: 30 * 60 * 1000,
            turn_max_ms: 12 * 60 * 60 * 1000,
            interrupt_grace_ms: 5_000,
            prepare_deadline_ms: 3 * 60 * 1000,
            retry_backoff_ms: 30_000,
            retry_backoff_max_ms: 60 * 60 * 1000,
            consultation_deadline_ms: 30 * 60 * 1000,
            commission_checks: 4,
            outside_consult: false,
            coordinates: true,
            general: false,
            open_requests_limit: 20,
            arbiter_quota: ArbiterQuota::default(),
            require_binding: false,
            require_conformance: false,
            progress_message: false,
            app_home: None,
            shown_to: None,
            automatic_limit: 200,
            automatic_limits: BTreeMap::new(),
            failure_trials_ms: [30, 60, 120, 360].map(|m| m * 60 * 1000).into(),
            consult_chain_limit: 5,
            human_goal_limit: 500,
            idle_limit: 5,
            quick_limit: 20,
            quick_ms: 20_000,
            outbox_max_age_ms: 7 * 24 * 3600 * 1000,
            outbox_max_rows: 100_000,
            progress_keep: 8,
            adapter: AdapterConfig::default(),
            id_space: String::new(),
            wait_backoff_ms: 60_000,
            wait_backoff_max_ms: 30 * 60 * 1000,
            wait_background_grace_ms: 10 * 60 * 1000,
            wait_background_max_ms: 2 * 60 * 60 * 1000,
            ingress_gate: false,
            direction: None,
            successor: None,
            projects: None,
            project_conversations: 3,
            project_rest_ms: 10 * 60 * 1000,
        }
    }
}

/// What the core asks of the adapter workers. Carried out by the host after
/// the operation that produced it has committed.
#[derive(Debug, Clone, PartialEq, Eq)]
// A handful at a time, each moved once: a box would save nothing.
#[allow(clippy::large_enum_variant)]
pub enum Effect {
    /// Start the worker of a session (or start it again after it went away).
    Start {
        /// Session.
        session: SessionId,
        /// The harness whose adapter executable to start.
        harness: HarnessName,
    },
    /// Send a request to the session's worker.
    Send {
        /// Session.
        session: SessionId,
        /// Request.
        request: Request,
    },
    /// End the session's worker. With `restart`, the host reports the
    /// observed end through `Core::on_adapter_exit` (which also starts a
    /// new worker); events from the ended worker must be ignored.
    End {
        /// Session.
        session: SessionId,
        /// Start a new worker afterwards.
        restart: bool,
    },
    /// Check a wait's condition once, off the core's thread
    /// ([`look`]), and report it with [`Core::watched`].
    Watch {
        /// The conversation that waits.
        conversation: ConversationId,
        /// The check's number, given back in the report.
        check: u64,
        /// What to check.
        watch: Watch,
    },
    /// Read the conversation's own record, off the core's thread, and give it
    /// back with [`Core::recalled`].
    Recall {
        /// The session whose worker asked.
        session: SessionId,
        /// Its call.
        call: crate::ids::RequestId,
        /// What to read.
        recall: Box<crate::history::Recall>,
    },
    /// Cancel that check: its report is not taken. The host still reports
    /// its end ([`Core::watched`]), which a stop waits for.
    Unwatch {
        /// The check's number.
        check: u64,
    },
    /// Read a project's guide ([`crate::project::Projects::look`]), off the
    /// core's thread, and report it with [`Core::looked`].
    Look {
        /// The conversation it is read for.
        conversation: ConversationId,
        /// The look's number, given back in the report.
        look: u64,
        /// The project.
        project: String,
        /// The revisions whose changes since are asked for.
        since: Vec<String>,
    },
}

/// A passing conformance run, recorded per harness version and profile (R4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceRecord {
    /// Harness name from the descriptor.
    pub harness: String,
    /// Harness version.
    pub version: String,
    /// Capability profile.
    pub profile: String,
    /// When it passed.
    pub passed_at: Timestamp,
}

/// Where a request of a project's conversation is of, while an earlier release
/// has it. Apart from the request, which that release writes again without what
/// it does not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LeftThere {
    pub original: OriginalId,
    pub conversation: ConversationId,
    pub project: Option<ProjectMark>,
}

/// Everything the core stores.
#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    pub conversations: BTreeMap<ConversationId, Conversation>,
    /// The project each conversation works for: absent, none ever was given.
    pub projects: BTreeMap<ConversationId, ConversationProject>,
    /// What stands in an earlier release for their requests is written.
    pub given_back: bool,
    /// The requests that nobody began and that an earlier release was left in
    /// the parent's queue: where each one is of.
    pub left_there: BTreeMap<OriginalId, LeftThere>,
    /// What a microphone heard, while an earlier release serves.
    pub heard_aside: Option<heard_aside::HeardAside>,
    pub sessions: BTreeMap<SessionId, Session>,
    pub originals: BTreeMap<OriginalId, Original>,
    pub attempts: BTreeMap<AttemptId, Attempt>,
    pub turns: BTreeMap<TurnId, Turn>,
    pub deliveries: BTreeMap<DeliveryId, Delivery>,
    pub consultations: BTreeMap<ConsultationId, Consultation>,
    pub goals: BTreeMap<ConversationId, Goal>,
    pub holds: BTreeMap<HoldId, Hold>,
    /// Topics conversations asked to create (#1778).
    pub topics: BTreeMap<TopicCreationId, TopicCreation>,
    pub bindings: BTreeMap<String, BindingState>,
    pub conformance: BTreeMap<String, ConformanceRecord>,
    /// Module records (#1823), by `module@conversation`.
    pub modules: BTreeMap<String, ModuleRecord>,
    pub counter: u64,
    /// (conversation, who gave it, surface dedup key) → original; rebuilt at
    /// load ([`Original::key`]).
    pub dedup: HashMap<Key, OriginalId>,
    /// Indexes rebuilt at load and kept by the `put_*` writers, so the work
    /// done on every operation and tick looks only at what is live, not at
    /// the whole history (cross-check a1). Each iterates in id order, as the
    /// maps they index do.
    pub idx: Indexes,
}

/// See [`State::idx`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Indexes {
    /// Queued originals per conversation.
    pub queued: BTreeMap<ConversationId, BTreeSet<OriginalId>>,
    /// Originals waiting for their retry (`retained_unsent`).
    pub retained: BTreeSet<OriginalId>,
    /// Live turns (preparing, running, recovering).
    pub live_turns: BTreeSet<TurnId>,
    /// Turns whose progress message may hold a status line (#1931).
    pub lined: BTreeSet<TurnId>,
    /// Deliveries covering each original.
    pub covering: HashMap<OriginalId, BTreeSet<DeliveryId>>,
    /// Deliveries of each turn.
    pub of_turn: HashMap<TurnId, BTreeSet<DeliveryId>>,
    /// Deliveries still pending.
    pub pending: BTreeSet<DeliveryId>,
    /// Answers that also stand in a progress message, by the delivery that
    /// carries them now (#1931).
    pub moved: HashMap<DeliveryId, BTreeSet<DeliveryId>>,
    /// Consultations still open: what the clock checks.
    pub asked: BTreeSet<ConsultationId>,
    /// Requests of other entries whose commission has a check date here.
    pub owed: BTreeSet<OriginalId>,
    /// Latest visible human original or published/settled answer/file per conversation.
    pub last_exchange: HashMap<ConversationId, Timestamp>,
}

impl Indexes {
    fn note_exchange(&mut self, conv: &ConversationId, at: Timestamp) {
        self.last_exchange
            .entry(conv.clone())
            .and_modify(|prev| {
                if at > *prev {
                    *prev = at;
                }
            })
            .or_insert(at);
    }

    fn delivery_exchange(
        d: &Delivery,
        conversations: &BTreeMap<ConversationId, Conversation>,
        turns: &BTreeMap<TurnId, Turn>,
    ) -> Option<(ConversationId, Timestamp)> {
        if !matches!(d.kind, DeliveryKind::Answer | DeliveryKind::File) {
            return None;
        }
        let at = match &d.state {
            DeliveryState::Published { at, .. } => *at,
            DeliveryState::Resolved {
                action: ResolveAction::Settled,
            } => d.created_at,
            _ => return None,
        };
        let conv = d
            .turn
            .as_ref()
            .and_then(|t| turns.get(t))
            .map(|t| t.conversation.clone())
            .or_else(|| d.conversation.clone())
            .or_else(|| {
                (d.destination.surface.capabilities().place == Place::OfEach)
                    .then(|| ConversationId::new(&d.destination.conversation))
            })?;
        let visible = match &d.audience {
            Audience::Everyone => true,
            Audience::Human { id } => conversations
                .get(&conv)
                .is_some_and(|c| c.participants.contains(id)),
            Audience::Conversation { .. } => false,
        };
        (d.destination.shows(&conv.0) && visible).then_some((conv, at))
    }

    fn note_delivery(
        &mut self,
        d: &Delivery,
        conversations: &BTreeMap<ConversationId, Conversation>,
        turns: &BTreeMap<TurnId, Turn>,
    ) {
        if let Some((conv, at)) = Self::delivery_exchange(d, conversations, turns) {
            self.note_exchange(&conv, at);
        }
    }

    fn consultation(&mut self, c: &Consultation, add: bool) {
        if add && c.state == ConsultationState::Open {
            self.asked.insert(c.id.clone());
        } else {
            self.asked.remove(&c.id);
        }
    }

    fn original(&mut self, o: &Original, add: bool) {
        if add && o.author.is_human() {
            self.note_exchange(&o.conversation, o.receipts.reception);
        }
        if add && o.commission.as_ref().is_some_and(|m| m.check_at.is_some()) {
            self.owed.insert(o.id.clone());
        } else {
            self.owed.remove(&o.id);
        }
        match &o.phase {
            Phase::Queued => {
                if add {
                    self.queued
                        .entry(o.conversation.clone())
                        .or_default()
                        .insert(o.id.clone());
                } else if let Some(set) = self.queued.get_mut(&o.conversation) {
                    set.remove(&o.id);
                    if set.is_empty() {
                        self.queued.remove(&o.conversation);
                    }
                }
            }
            Phase::RetainedUnsent { .. } => {
                if add {
                    self.retained.insert(o.id.clone());
                } else {
                    self.retained.remove(&o.id);
                }
            }
            _ => {}
        }
    }

    fn turn(&mut self, t: &Turn, add: bool) {
        if add && t.is_live() {
            self.live_turns.insert(t.id.clone());
        } else if !add {
            self.live_turns.remove(&t.id);
        }
        if add && t.status_line.as_ref().is_some_and(|l| l.message.is_some()) {
            self.lined.insert(t.id.clone());
        } else {
            self.lined.remove(&t.id);
        }
    }

    fn delivery(&mut self, d: &Delivery, add: bool) {
        for o in &d.covers {
            if add {
                self.covering
                    .entry(o.clone())
                    .or_default()
                    .insert(d.id.clone());
            } else if let Some(set) = self.covering.get_mut(o) {
                set.remove(&d.id);
                if set.is_empty() {
                    self.covering.remove(o);
                }
            }
        }
        if let Some(t) = &d.turn {
            if add {
                (self.of_turn.entry(t.clone()).or_default()).insert(d.id.clone());
            } else if let Some(set) = self.of_turn.get_mut(t) {
                set.remove(&d.id);
                if set.is_empty() {
                    self.of_turn.remove(t);
                }
            }
        }
        if add && d.state == DeliveryState::Pending {
            self.pending.insert(d.id.clone());
        } else if !add {
            self.pending.remove(&d.id);
        }
        if let Some(ProgressText::Moved { to }) = &d.progress {
            if add {
                (self.moved.entry(to.clone()).or_default()).insert(d.id.clone());
            } else if let Some(set) = self.moved.get_mut(to) {
                set.remove(&d.id);
                if set.is_empty() {
                    self.moved.remove(to);
                }
            }
        }
    }
}

/// What the core knows about a session's live worker (not stored).
#[derive(Debug, Clone, Default)]
pub(crate) struct Link {
    pub descriptor: Option<Descriptor>,
    pub open_sent: bool,
    /// The voice that its model was told (voice.rs), and with what it was told
    /// after it opened.
    pub voice: voice::Told,
    pub opened: bool,
    /// When it opened.
    pub since: Option<Timestamp>,
    pub probe: Option<ProbeResult>,
    /// When the last probe answered.
    pub probe_at: Option<Timestamp>,
    /// The last answer to a writer yield: its handover, evidence and time.
    pub writer_yield: Option<(Option<String>, Option<String>, Timestamp)>,
    /// When the core asked the host to end this worker, whose end it has not
    /// observed yet.
    pub ending: Option<Listened>,
    /// It did not open, and says that all an earlier one ran has ended.
    pub alone: bool,
    /// It did not open, and does not say that it waits to (1.29).
    pub gave_up: bool,
    /// Its process, once the host tried to end it and could not see that it
    /// and all it started have ended, and since when.
    pub unended: Option<(u32, Listened)>,
    /// The human who waits for that end was told that it takes long.
    pub end_told: bool,
    /// A project's conversation with nothing to do, since when.
    pub idle: Option<Listened>,
    /// Its turn is over and a steer of it has no answer yet: since when that
    /// is waited for.
    pub steers_since: Option<Listened>,
    /// The harness's own background work, as this worker last reported it
    /// (`None`: it never did).
    pub background: Option<Vec<String>>,
    /// The harness's id of each of them, where it gives them.
    pub task_ids: Vec<String>,
    /// Those that ended and whose end its model reads now, in a native turn
    /// that still runs (1.28).
    pub reading: Vec<String>,
    /// Its `history` calls with no answer yet: the turn that made each and the
    /// one person who read it alone then, if one did.
    pub recalls: BTreeMap<crate::ids::RequestId, Option<(TurnId, HumanId)>>,
    /// A Stop asked its harness to end every turn (1.15).
    pub halt: Option<Halt>,
    /// It is ended by a Stop, for what it ran by itself.
    pub stays_ended: bool,
    /// The receipt of the continuity block a prepared turn carries (1.13):
    /// given once that turn is committed.
    pub reseed: Option<crate::model::Restoration>,
    /// The request whose answer the harness is taking, and its receipt
    /// (1.24).
    pub restoring: Option<(crate::ids::RequestId, crate::model::Restoration)>,
    /// The last it said is that its session did not move: that it does not
    /// open after that is said of where it was.
    pub unmoved: bool,
    /// Why the last move that it was asked for was not made.
    pub not_moved: Option<String>,
    /// It was started then, anew or with the session it had: its next prompt
    /// carries the owner's files as they are when it is prepared.
    pub began: Option<(crate::model::RestoreCause, Timestamp)>,
    /// It was asked whether its harness rests, to cross to another release.
    pub rest: Option<crossing::Rest>,
    /// The same, to end it for something else ([`Core::may_end`]).
    pub end_rest: Option<crossing::Rest>,
}

/// What a harness was asked by a Stop, and what it answered.
#[derive(Debug, Clone)]
pub(crate) struct Halt {
    /// The Stop it was asked for: only its answers count.
    pub order: u64,
    pub asked: Listened,
    /// The work of its own that still runs, as the adapter names it.
    pub runs: Option<String>,
    /// The last answer is that no turn runs. The next may be another.
    pub over: bool,
    /// The commands in the background, as last told.
    pub background: Vec<String>,
    /// All that was told to run in the background since it was asked.
    pub held: Vec<String>,
}

impl Halt {
    pub(crate) fn hold(&mut self, tasks: &[String]) {
        let new = tasks.iter().filter(|t| !self.held.contains(t)).cloned();
        self.held.extend(new.collect::<Vec<_>>());
    }
}

/// Work that was found after its conversation was told that it stopped.
#[derive(Debug, Clone, Default)]
pub(crate) struct Found {
    /// As the adapter named it; none where a new worker did not say what its
    /// harness runs.
    pub what: Option<String>,
    /// The worker was ended for it, and what its background held.
    pub ended: Option<Vec<String>>,
}

impl Link {
    /// Since when its worker is to end, if its end was not observed yet.
    pub(crate) fn leaving(&self) -> Option<Listened> {
        self.ending.or(self.unended.map(|(_, at)| at))
    }
}

/// A goal the core continues by itself (not stored: see `recover`). After
/// the core opened, or after a worker that served went away on its own, no
/// stop hook is left to ask for the goal's next continuation: the core asks
/// itself once, when the conversation is idle (`Core::resume_goal_turn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resume {
    /// Not before then: a refused resume is tried again later.
    pub due: Timestamp,
    /// Resumes refused before work in a row.
    pub refused: u32,
    /// The resume turn started for it, while it runs.
    pub turn: Option<TurnId>,
}

impl Link {
    pub fn caps(&self) -> Capabilities {
        self.descriptor
            .as_ref()
            .map(|d| d.capabilities.clone())
            .unwrap_or_default()
    }
}

/// The continuity core.
pub struct Core {
    pub(crate) state: State,
    store: Store,
    pub(crate) config: CoreConfig,
    pub(crate) links: BTreeMap<SessionId, Link>,
    /// The conversations that owe a count of cut trials and have nowhere to
    /// tell it, until a person's message arrives (not stored).
    pub(crate) nowhere: BTreeSet<ConversationId>,
    /// The moment of rest to cross to another release (not stored).
    pub(crate) gathers: crossing::Gathers,
    /// The sessions that did not open, and how often in a row (not stored).
    pub(crate) failures: BTreeMap<SessionId, crate::model::Failures>,
    /// How many tools each live turn runs, by its adapter's last word (not
    /// stored: a worker that opens says it again).
    pub(crate) tools: BTreeMap<TurnId, u32>,
    /// Texts to take out of a progress message now: their answer arrived
    /// (not stored: derived). One whose answer may not have arrived costs a
    /// pass nothing.
    pub(crate) to_take_out: BTreeSet<DeliveryId>,
    /// Sessions whose last turn was lost: it may go on in its harness until
    /// a new worker opened (not stored: see `recover`).
    pub(crate) left: BTreeSet<SessionId>,
    /// What was found at work after its conversation was told that it stopped,
    /// until its person is told (not stored).
    pub(crate) found: BTreeMap<ConversationId, Found>,
    /// Sessions whose worker a Stop ended: the resume starts another (not
    /// stored: a core that opens starts them all).
    pub(crate) ended_by_stop: BTreeSet<SessionId>,
    /// Sessions whose worker is to be replaced at rest, and whether their
    /// person knows what holds that (not stored: [`Core::restart_at_rest`]).
    pub(crate) restarts: BTreeMap<SessionId, bool>,
    /// The number of the last Stop an adapter was asked for (not stored: no
    /// worker outlives the core that asked it).
    pub(crate) halt_order: u64,
    /// Writer evidence taken by [`Core::end_writer`] for a handover in
    /// progress (not stored: a restart takes it again).
    pub(crate) handover_evidence: BTreeMap<ConversationId, handover::WriterYield>,
    /// The handover a writer yield was asked for, by conversation (not
    /// stored: after a restart the yield is asked again).
    pub(crate) yield_requested: BTreeMap<ConversationId, String>,
    /// Goals the core continues by itself once their conversation is idle
    /// (not stored: `recover` derives them again).
    pub(crate) resume: BTreeMap<ConversationId, Resume>,
    /// When each conversation's latest turn that did work ended in this
    /// process: that turn's stop hook may still ask (not stored: after a
    /// restart no earlier worker's hook can ask).
    pub(crate) hook_window: BTreeMap<ConversationId, Listened>,
    /// Conversations whose carried goal waits for the entry to account for
    /// what its journal holds ([`CoreConfig::ingress_gate`]; not stored: a
    /// restart rebuilds it for every active goal, since the entry replays
    /// its journal beside the recovered workers).
    pub(crate) ingress_owed: BTreeSet<ConversationId>,
    /// The checks and wake prompts of waiting goals (not stored: derived
    /// from the goals' durable waits).
    pub(crate) waits: wait::Waits,
    /// The looks at projects' guides asked for, and what waits for them
    /// (not stored: asked again).
    pub(crate) looks: project::Looks,
    effects: Vec<Effect>,
    events: Vec<CoreEvent>,
    dirty: BTreeSet<(&'static str, String)>,
    pub(crate) now: Timestamp,
    /// The listened clock. Stored in every commit, so never behind a moment
    /// stored on it; it writes nothing by itself.
    pub(crate) listened: Listened,
    ticks: u64,
    /// Nesting of [`Core::run`]: an operation made of public operations
    /// (as [`Core::apply_once`]) commits once, as one.
    depth: u32,
    /// Meta values written with the operation's commit.
    meta_writes: Vec<(String, String)>,
    /// Marks not kept yet, by name: every commit takes them along
    /// ([`Core::owe_mark`]).
    pub(crate) owed_marks: BTreeMap<String, String>,
    /// Files kept (or dropped, `None`) with it, by digest.
    pub(crate) file_writes: BTreeMap<String, Option<Vec<u8>>>,
    /// The directories files are read from, held (not stored).
    pub(crate) output_root: Option<Root>,
    pub(crate) workspaces: BTreeMap<String, Root>,
    /// Calls of [`Core::observe`] (the full view), for the benchmark.
    pub(crate) observe_calls: std::cell::Cell<u64>,
    /// The operation changed state in memory only ([`Core::put_turn_volatile`]).
    volatile: bool,
    /// Bumped after every operation that changed something (a6).
    wake: std::sync::Arc<Wake>,
    /// Who knows how long everything was paused ([`Core::ask_paused`]).
    paused_ms: Option<PausedMs>,
    /// Who knows what holds other conversations ([`Core::ask_holdings`]).
    holdings: Option<AskHoldings>,
}

/// The key of the listened clock in the store.
const LISTENED: &str = "listened_ms";

/// Counters of the core's own work since it was opened (the latency
/// benchmark reads them to tell CPU, disk and transport apart).
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct CoreStats {
    /// Full observation views built.
    pub observe_calls: u64,
    /// What the store wrote.
    pub store: crate::store::StoreStats,
    /// Originals held now (history included).
    pub originals: u64,
    /// Deliveries held now (history included).
    pub deliveries: u64,
}

fn decode<T: DeserializeOwned>(store: &Store, kind: &str) -> Result<Vec<T>, CoreError> {
    store
        .load(kind)?
        .iter()
        .map(|body| stored(|| serde_json::from_str(body)).map_err(CoreError::from))
        .collect()
}

/// Where what belongs to a project's conversation (#1784) is stored: apart
/// from the others, under kinds an earlier release does not read. It serves
/// its conversation as before, and finds nothing half known; this one finds
/// them all again.
pub(crate) const APART: [(&str, &str); 7] = [
    ("conversation", "project_conversation"),
    ("session", "project_session"),
    ("original", "project_original"),
    ("attempt", "project_attempt"),
    ("turn", "project_turn"),
    ("delivery", "project_delivery"),
    ("consultation", "project_consultation"),
];

/// What the id ends with of what stands for a project's request in an earlier
/// release (`State::stand_in`). Only that one reads it.
pub(crate) const STANDS: &str = "!stands";

/// The documents of a kind, those kept apart first: what an earlier release
/// wrote since stands over them.
fn both<T: DeserializeOwned>(store: &Store, kind: &str) -> Result<Vec<T>, CoreError> {
    let mut all = Vec::new();
    if let Some((_, apart)) = APART.iter().find(|(k, _)| *k == kind) {
        all = decode(store, apart)?;
    }
    all.extend(decode(store, kind)?);
    Ok(all)
}

#[derive(Serialize, Deserialize)]
struct Keyed<T> {
    key: String,
    value: T,
}

impl State {
    /// What each original is found by, from the originals themselves.
    fn index_keys(&mut self) {
        let keyed = (self.originals.values()).filter_map(|o| Some((o.key()?, o.id.clone())));
        self.dedup = keyed.collect();
    }

    fn load(store: &Store) -> Result<Self, CoreError> {
        let mut state = State::default();
        for c in both::<Conversation>(store, "conversation")? {
            state.conversations.insert(c.id.clone(), c);
        }
        for p in decode::<ConversationProject>(store, "conversation_project")? {
            state.projects.insert(p.conversation.clone(), p);
        }
        for l in decode::<LeftThere>(store, "left_there")? {
            state.left_there.insert(l.original.clone(), l);
        }
        state.heard_aside = decode(store, heard_aside::KIND)?.pop();
        for s in both::<Session>(store, "session")? {
            state.sessions.insert(s.id.clone(), s);
        }
        for o in both::<Original>(store, "original")? {
            if o.id.0.ends_with(STANDS) {
                state.given_back = true;
                continue;
            }
            state.idx.original(&o, true);
            state.originals.insert(o.id.clone(), o);
        }
        state.index_keys();
        for a in both::<Attempt>(store, "attempt")? {
            state.attempts.insert(a.id.clone(), a);
        }
        for t in both::<Turn>(store, "turn")? {
            state.idx.turn(&t, true);
            state.turns.insert(t.id.clone(), t);
        }
        for d in both::<Delivery>(store, "delivery")? {
            state.idx.delivery(&d, true);
            state
                .idx
                .note_delivery(&d, &state.conversations, &state.turns);
            state.deliveries.insert(d.id.clone(), d);
        }
        for c in both::<Consultation>(store, "consultation")? {
            state.idx.consultation(&c, true);
            state.consultations.insert(c.id.clone(), c);
        }
        for g in decode::<Goal>(store, "goal")? {
            state.goals.insert(g.conversation.clone(), g);
        }
        for h in decode::<Hold>(store, "hold")? {
            state.holds.insert(h.id.clone(), h);
        }
        for t in decode::<TopicCreation>(store, "topic")? {
            state.topics.insert(t.id.clone(), t);
        }
        for b in decode::<Keyed<BindingState>>(store, "binding")? {
            state.bindings.insert(b.key, b.value);
        }
        for r in decode::<Keyed<ConformanceRecord>>(store, "conformance")? {
            state.conformance.insert(r.key, r.value);
        }
        for m in decode::<ModuleRecord>(store, "module")? {
            state
                .modules
                .insert(module::record_id(&m.conversation, &m.module), m);
        }
        state.counter = store
            .meta("counter")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        Ok(state)
    }

    pub(crate) fn recompute_exchange(&mut self, conv: &ConversationId) {
        self.idx.last_exchange.remove(conv);
        for o in self.originals.values() {
            if &o.conversation == conv && o.author.is_human() {
                self.idx.note_exchange(conv, o.receipts.reception);
            }
        }
        for d in self.deliveries.values() {
            if let Some((_, at)) = Indexes::delivery_exchange(d, &self.conversations, &self.turns)
                .filter(|(c, _)| c == conv)
            {
                self.idx.note_exchange(conv, at);
            }
        }
    }

    /// Whether a conversation is one that another keeps for a project.
    pub(crate) fn is_child(&self, id: &ConversationId) -> bool {
        self.projects.get(id).is_some_and(|p| p.parent.is_some())
    }

    /// What an earlier release that is to serve reads of a request that a
    /// project's conversation had: that its own has it, settled. The ledger
    /// offers it every request again whose answer was not received yet, and
    /// one it does not know it would work a second time. Nothing while this
    /// release serves.
    fn stand_in(&self, id: &str) -> Option<Original> {
        let o = self.originals.get(&OriginalId::new(id))?;
        let record = self.projects.get(&o.conversation)?;
        if !self.given_back {
            return None;
        }
        Some(Original {
            id: OriginalId::new(format!("{id}{STANDS}")),
            conversation: record.parent.clone()?,
            attachments: Vec::new(),
            phase: Phase::Answered,
            obligation: None,
            attempts: Vec::new(),
            commission: None,
            project: None,
            ..o.clone()
        })
    }

    /// Whether a document belongs to a project's conversation.
    fn apart(&self, kind: &str, id: &str) -> bool {
        let turn = |t: &TurnId| {
            self.turns
                .get(t)
                .is_some_and(|t| self.is_child(&t.conversation))
        };
        match kind {
            "conversation" => self.is_child(&ConversationId::new(id)),
            "session" => self
                .sessions
                .get(&SessionId::new(id))
                .is_some_and(|s| self.is_child(&s.conversation)),
            "original" => self
                .originals
                .get(&OriginalId::new(id))
                .is_some_and(|o| self.is_child(&o.conversation)),
            "attempt" => self
                .attempts
                .get(&AttemptId::new(id))
                .is_some_and(|a| turn(&a.turn)),
            "turn" => turn(&TurnId::new(id)),
            // One that leaves is seen by whoever sends it, whatever release.
            "delivery" => self.deliveries.get(&DeliveryId::new(id)).is_some_and(|d| {
                d.destination.surface == crate::model::Surface::Internal
                    && (d.turn.as_ref().is_some_and(turn)
                        || d.conversation.as_ref().is_some_and(|c| self.is_child(c)))
            }),
            "consultation" => self
                .consultations
                .get(&ConsultationId::new(id))
                .is_some_and(|c| self.is_child(&c.from)),
            _ => false,
        }
    }

    fn body(&self, kind: &str, id: &str) -> Result<Option<String>, serde_json::Error> {
        fn enc<T: Serialize>(v: Option<&T>) -> Result<Option<String>, serde_json::Error> {
            v.map(serde_json::to_string).transpose()
        }
        match kind {
            "conversation" => enc(self.conversations.get(&ConversationId::new(id))),
            "conversation_project" => enc(self.projects.get(&ConversationId::new(id))),
            heard_aside::KIND => enc(self.heard_aside.as_ref()),
            "left_there" => enc(self.left_there.get(&OriginalId::new(id))),
            "session" => enc(self.sessions.get(&SessionId::new(id))),
            "original" => match id.strip_suffix(STANDS) {
                Some(id) => enc(self.stand_in(id).as_ref()),
                None => enc(self.originals.get(&OriginalId::new(id))),
            },
            "attempt" => enc(self.attempts.get(&AttemptId::new(id))),
            "turn" => enc(self.turns.get(&TurnId::new(id))),
            "delivery" => enc(self.deliveries.get(&DeliveryId::new(id))),
            "consultation" => enc(self.consultations.get(&ConsultationId::new(id))),
            "goal" => enc(self.goals.get(&ConversationId::new(id))),
            "hold" => enc(self.holds.get(&HoldId::new(id))),
            "topic" => enc(self.topics.get(&TopicCreationId::new(id))),
            "module" => enc(self.modules.get(id)),
            "binding" => enc(self
                .bindings
                .get(id)
                .map(|value| Keyed {
                    key: id.to_string(),
                    value: value.clone(),
                })
                .as_ref()),
            "conformance" => enc(self
                .conformance
                .get(id)
                .map(|value| Keyed {
                    key: id.to_string(),
                    value: value.clone(),
                })
                .as_ref()),
            _ => Ok(None),
        }
    }
}

impl Core {
    /// Opens the core on a store and recovers from whatever the last process
    /// left: deliveries handed to a surface without a receipt become
    /// uncertain, attempts never exposed are proven not sent, and running
    /// turns wait for their adapter's recovered evidence.
    pub fn open(store: Store, config: CoreConfig, now: Timestamp) -> Result<Self, CoreError> {
        let state = State::load(&store)?;
        // From 1: the clock of a turn that has none reads as 0.
        let listened = store.meta(LISTENED)?.and_then(|v| v.parse().ok());
        let listened = Listened(listened.unwrap_or(1));
        let outputs = config.adapter.outputs.as_ref();
        let output_root = outputs.and_then(|dir| Root::made(dir.as_ref()).ok());
        let mut core = Self {
            state,
            store,
            config,
            links: BTreeMap::new(),
            nowhere: BTreeSet::new(),
            gathers: crossing::Gathers::default(),
            failures: BTreeMap::new(),
            tools: BTreeMap::new(),
            to_take_out: BTreeSet::new(),
            left: BTreeSet::new(),
            found: BTreeMap::new(),
            ended_by_stop: BTreeSet::new(),
            restarts: BTreeMap::new(),
            halt_order: 0,
            handover_evidence: BTreeMap::new(),
            yield_requested: BTreeMap::new(),
            hook_window: BTreeMap::new(),
            resume: BTreeMap::new(),
            ingress_owed: BTreeSet::new(),
            waits: wait::Waits::default(),
            looks: project::Looks::default(),
            effects: Vec::new(),
            events: Vec::new(),
            dirty: BTreeSet::new(),
            now,
            listened,
            ticks: 0,
            depth: 0,
            meta_writes: Vec::new(),
            owed_marks: BTreeMap::new(),
            file_writes: BTreeMap::new(),
            output_root,
            workspaces: BTreeMap::new(),
            observe_calls: std::cell::Cell::new(0),
            volatile: false,
            wake: std::sync::Arc::default(),
            paused_ms: None,
            holdings: None,
        };
        core.see_all_taken_out();
        core.run(now, |core| {
            core.adopt_turns();
            core.recover();
            Ok(())
        })?;
        Ok(core)
    }

    /// Effects decided by the operations so far, in order. The host carries
    /// them out.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    /// The store (read access for consumers of the outbox).
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Whether the indexes match the state they index (tests check it
    /// after operations and after a reopen).
    #[doc(hidden)]
    pub fn indexes_consistent(&self) -> bool {
        let mut fresh = Indexes::default();
        for o in self.state.originals.values() {
            fresh.original(o, true);
        }
        for t in self.state.turns.values() {
            fresh.turn(t, true);
        }
        for d in self.state.deliveries.values() {
            fresh.delivery(d, true);
        }
        for c in self.state.consultations.values() {
            fresh.consultation(c, true);
        }
        fresh == self.state.idx
    }

    /// Wakes other threads after each operation that changed something, so
    /// a consumer (a surface writer) waits for a change instead of polling.
    pub fn wake(&self) -> std::sync::Arc<Wake> {
        self.wake.clone()
    }

    /// Counters of the core's work since it was opened.
    pub fn stats(&self) -> CoreStats {
        CoreStats {
            observe_calls: self.observe_calls.get(),
            store: self.store.stats(),
            originals: self.state.originals.len() as u64,
            deliveries: self.state.deliveries.len() as u64,
        }
    }

    /// The configuration.
    pub fn config(&self) -> &CoreConfig {
        &self.config
    }

    /// Runs one operation: apply, pump the queues, commit. On error the
    /// state is reloaded from the store and pending effects are dropped.
    pub(crate) fn run<T>(
        &mut self,
        now: Timestamp,
        f: impl FnOnce(&mut Self) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        self.now = now;
        if self.depth > 0 {
            // Inside another operation: it pumps, commits or recovers.
            return f(self);
        }
        let mark = self.effects.len();
        let links = self.links.clone();
        let failures = self.failures.clone();
        let left = self.left.clone();
        let found = self.found.clone();
        let ended_by_stop = self.ended_by_stop.clone();
        let restarts = self.restarts.clone();
        let evidence = self.handover_evidence.clone();
        let requested = self.yield_requested.clone();
        let resume = self.resume.clone();
        let waits = self.waits.clone();
        let owed = self.ingress_owed.clone();
        let looks = self.looks.clone();
        self.depth = 1;
        let outcome = f(self).and_then(|value| {
            self.pump();
            let changed = self.volatile || !self.dirty.is_empty() || !self.events.is_empty();
            self.commit().map(|()| (value, changed))
        });
        self.depth = 0;
        self.volatile = false;
        let outcome = outcome.map(|(value, changed)| {
            if changed {
                self.wake.bump();
            }
            value
        });
        if outcome.is_err() {
            self.meta_writes.clear();
            self.file_writes.clear();
            // One recovery for a failed operation and a failed commit: no
            // effect of this operation reaches an adapter, the worker links
            // are as they were, the handover evidence and yield requests are
            // as they were, and the state is the committed one.
            self.effects.truncate(mark);
            self.events.clear();
            self.dirty.clear();
            self.links = links;
            self.failures = failures;
            self.left = left;
            self.found = found;
            self.ended_by_stop = ended_by_stop;
            self.restarts = restarts;
            self.handover_evidence = evidence;
            self.yield_requested = requested;
            self.resume = resume;
            self.waits = waits;
            self.ingress_owed = owed;
            self.looks = looks;
            self.state = State::load(&self.store)?;
            self.see_all_taken_out();
        }
        outcome
    }

    /// Applies an item from outside (an ingress journal entry) exactly once:
    /// `key` is recorded in the same commit as the item's effect. `None`
    /// when it was already applied; on error nothing is recorded and the
    /// item can be applied again.
    pub fn apply_once<T>(
        &mut self,
        now: Timestamp,
        key: &str,
        f: impl FnOnce(&mut Self, Timestamp) -> Result<T, CoreError>,
    ) -> Result<Option<T>, CoreError> {
        if self.applied(key)? {
            return Ok(None);
        }
        self.run(now, |core| {
            let value = f(core, now)?;
            let marker = format!("applied:{key}");
            core.meta_writes.push((marker, now.0.to_string()));
            Ok(Some(value))
        })
    }

    /// Whether [`Core::apply_once`] applied the item of this key.
    pub fn applied(&self, key: &str) -> Result<bool, CoreError> {
        Ok(self.store.meta(&format!("applied:{key}"))?.is_some())
    }

    /// Fault injection: the next `n` commits fail as a store write would.
    /// For tests of the recovery path only.
    pub fn inject_commit_failures(&mut self, n: u32) {
        self.store.fail_next_commits(n);
    }

    /// Fault injection: after `pass` more commits succeed, the next `n`
    /// fail. For tests of the recovery path only.
    pub fn inject_commit_failures_after(&mut self, pass: u32, n: u32) {
        self.store.fail_commits_after(pass, n);
    }

    fn commit(&mut self) -> Result<(), CoreError> {
        if self.dirty.is_empty() && self.events.is_empty() && self.meta_writes.is_empty() {
            return Ok(());
        }
        self.drop_files()?;
        let mut docs = Vec::with_capacity(self.dirty.len());
        let split = self.state.projects.values().any(|p| p.parent.is_some());
        for (kind, id) in &self.dirty {
            let apart = (APART.iter())
                .find(|(k, _)| split && k == kind)
                .filter(|_| self.state.apart(kind, id));
            docs.push(DocWrite {
                kind: apart.map_or(kind, |(_, apart)| apart),
                id: id.clone(),
                body: self.state.body(kind, id)?,
            });
            // One that went from a project's conversation to its parent's, or
            // back, is in one place.
            if split && *kind == "original" {
                docs.push(DocWrite {
                    kind: apart.map_or("project_original", |_| "original"),
                    id: id.clone(),
                    body: None,
                });
            }
        }
        let mut meta = vec![
            ("counter", self.state.counter.to_string()),
            (LISTENED, self.listened.0.to_string()),
        ];
        meta.extend(
            self.meta_writes
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone())),
        );
        // One this operation writes itself is not taken along.
        let owed: Vec<_> = self
            .owed_marks
            .iter()
            .map(|(name, value)| (control::mark_keys(name), value.as_str()))
            .filter(|(keys, _)| !self.meta_writes.iter().any(|(k, _)| k == &keys[0]))
            .collect();
        let every = owed.len() == self.owed_marks.len();
        let kept = self
            .store
            .commit(&docs, &self.file_writes, &meta, &self.events, &owed)?;
        if kept && every {
            self.owed_marks.clear();
        }
        self.meta_writes.clear();
        self.file_writes.clear();
        self.dirty.clear();
        self.events.clear();
        Ok(())
    }

    pub(crate) fn emit(&mut self, kind: EventKind) {
        self.events.push(CoreEvent { at: self.now, kind });
    }

    pub(crate) fn effect(&mut self, effect: Effect) {
        self.effects.push(effect);
    }

    pub(crate) fn send(&mut self, session: &SessionId, request: Request) {
        self.effects.push(Effect::Send {
            session: session.clone(),
            request,
        });
    }

    pub(crate) fn next_id(&mut self, prefix: &str) -> String {
        self.state.counter += 1;
        format!(
            "{prefix}-{}{:010}",
            self.config.id_space, self.state.counter
        )
    }

    // ---- writes (each marks its document dirty) -------------------------

    pub(crate) fn put_conversation(&mut self, v: Conversation) {
        self.dirty.insert(("conversation", v.id.0.clone()));
        self.state.conversations.insert(v.id.clone(), v);
    }
    pub(crate) fn put_project(&mut self, v: ConversationProject) {
        let id = v.conversation.clone();
        self.dirty.insert(("conversation_project", id.0.clone()));
        self.state.projects.insert(id, v);
    }
    pub(crate) fn put_session(&mut self, v: Session) {
        self.dirty.insert(("session", v.id.0.clone()));
        self.state.sessions.insert(v.id.clone(), v);
    }
    pub(crate) fn put_original(&mut self, v: Original) {
        if !self.state.originals.contains_key(&v.id) && v.wake == crate::model::WakeClass::Evidence
        {
            // Any inbound item wakes a waiting goal, except routine
            // attention (#1823): its own turn runs, and the goal still waits.
            self.inbound_arrived(&v.conversation);
            self.message_came(&v);
        }
        self.store_original(v);
    }
    /// Stores an original without treating it as an arrival: a handover's
    /// import restores history, which wakes no goal (#1823 review).
    pub(crate) fn store_original(&mut self, v: Original) {
        self.dirty.insert(("original", v.id.0.clone()));
        if v.author.is_human() {
            self.nowhere.remove(&v.conversation);
        }
        if let Some(key) = v.key() {
            self.state.dedup.insert(key, v.id.clone());
        }
        if let Some(old) = self.state.originals.remove(&v.id) {
            self.state.idx.original(&old, false);
        }
        self.state.idx.original(&v, true);
        self.state.originals.insert(v.id.clone(), v);
    }
    pub(crate) fn put_attempt(&mut self, v: Attempt) {
        self.dirty.insert(("attempt", v.id.0.clone()));
        self.state.attempts.insert(v.id.clone(), v);
    }
    pub(crate) fn put_turn(&mut self, v: Turn) {
        self.dirty.insert(("turn", v.id.0.clone()));
        self.put_turn_volatile(v);
    }
    /// Changes a turn in memory only: what it changes is replaceable and
    /// is not written (the drafts of a running turn, cross-check a4). It is
    /// written with the turn's next durable change; a restart loses it.
    pub(crate) fn put_turn_volatile(&mut self, v: Turn) {
        if let Some(old) = self.state.turns.remove(&v.id) {
            self.state.idx.turn(&old, false);
        }
        self.state.idx.turn(&v, true);
        self.state.turns.insert(v.id.clone(), v);
        self.volatile = true;
    }
    pub(crate) fn put_delivery(&mut self, mut v: Delivery) {
        let turn = v.turn.as_ref().and_then(|t| self.state.turns.get(t));
        if turn.is_some_and(|t| t.took_unsaid) {
            v.speaks_to = Some(SpeaksTo::Unknown);
        }
        self.dirty.insert(("delivery", v.id.0.clone()));
        if let Some(old) = self.state.deliveries.remove(&v.id) {
            self.state.idx.delivery(&old, false);
        }
        self.state.idx.delivery(&v, true);
        self.state
            .idx
            .note_delivery(&v, &self.state.conversations, &self.state.turns);
        let id = v.id.clone();
        self.state.deliveries.insert(id.clone(), v);
        self.see_taken_out(&id);
    }
    pub(crate) fn put_consultation(&mut self, v: Consultation) {
        self.dirty.insert(("consultation", v.id.0.clone()));
        self.state.idx.consultation(&v, true);
        self.state.consultations.insert(v.id.clone(), v);
    }
    pub(crate) fn put_goal(&mut self, v: Goal) {
        self.dirty.insert(("goal", v.conversation.0.clone()));
        self.state.goals.insert(v.conversation.clone(), v);
    }
    pub(crate) fn put_hold(&mut self, v: Hold) {
        self.dirty.insert(("hold", v.id.0.clone()));
        self.state.holds.insert(v.id.clone(), v);
    }
    pub(crate) fn put_topic(&mut self, v: TopicCreation) {
        self.dirty.insert(("topic", v.id.0.clone()));
        self.state.topics.insert(v.id.clone(), v);
    }
    pub(crate) fn put_module(&mut self, id: String, v: ModuleRecord) {
        self.dirty.insert(("module", id.clone()));
        self.state.modules.insert(id, v);
    }
    pub(crate) fn drop_hold(&mut self, id: &HoldId) {
        self.dirty.insert(("hold", id.0.clone()));
        self.state.holds.remove(id);
    }
    pub(crate) fn put_binding(&mut self, key: String, v: BindingState) {
        self.dirty.insert(("binding", key.clone()));
        self.state.bindings.insert(key, v);
    }
    pub(crate) fn put_conformance(&mut self, key: String, v: ConformanceRecord) {
        self.dirty.insert(("conformance", key.clone()));
        self.state.conformance.insert(key, v);
    }

    // ---- reads ----------------------------------------------------------

    pub(crate) fn conversation(&self, id: &ConversationId) -> Result<Conversation, CoreError> {
        self.state
            .conversations
            .get(id)
            .cloned()
            .ok_or_else(|| CoreError::UnknownConversation(id.clone()))
    }

    pub(crate) fn original(&self, id: &OriginalId) -> Result<Original, CoreError> {
        self.state
            .originals
            .get(id)
            .cloned()
            .ok_or_else(|| CoreError::UnknownOriginal(id.clone()))
    }

    /// The live turn of a session, if any (at most one).
    pub(crate) fn live_turn(&self, session: &SessionId) -> Option<Turn> {
        self.live_turns()
            .find(|t| &t.session == session && t.is_live())
            .cloned()
    }

    /// The live turns, in id order (indexed: a1).
    pub(crate) fn live_turns(&self) -> impl Iterator<Item = &Turn> {
        self.state
            .idx
            .live_turns
            .iter()
            .filter_map(|id| self.state.turns.get(id))
    }

    /// The live turn of a conversation's current session.
    pub(crate) fn live_turn_of(&self, conversation: &ConversationId) -> Option<Turn> {
        self.live_turns()
            .find(|t| &t.conversation == conversation && t.is_live())
            .cloned()
    }

    /// The queued originals of a conversation, in id order (indexed: a1).
    pub(crate) fn queued_of(
        &self,
        conversation: &ConversationId,
    ) -> impl Iterator<Item = &Original> {
        self.state
            .idx
            .queued
            .get(conversation)
            .into_iter()
            .flatten()
            .filter_map(|id| self.state.originals.get(id))
    }

    pub(crate) fn link(&self, session: &SessionId) -> Link {
        self.links.get(session).cloned().unwrap_or_default()
    }

    /// Bytes of attachments charged to originals that have not reached a
    /// terminal phase (F12: released at any terminal phase).
    pub fn reserved_attachment_bytes(&self) -> u64 {
        self.state
            .originals
            .values()
            .filter(|o| !o.phase.is_terminal())
            .flat_map(|o| o.attachments.iter())
            .map(|a| a.bytes)
            .sum()
    }

    /// Ticks the clock: retries, deadlines, hold expiry, consultation
    /// expiry and outbox bounds.
    pub fn tick(&mut self, now: Timestamp) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.on_tick();
            Ok(())
        })?;
        self.ticks += 1;
        // Compaction by measured age and volume (a4): every 600 ticks the
        // outbox is measured (a read), and compacted only when over a bound.
        let (age, rows) = (self.config.outbox_max_age_ms, self.config.outbox_max_rows);
        if self.ticks % 600 == 0 && self.store.outbox_over(now, age, rows)? {
            self.compact(now)?;
        }
        Ok(())
    }

    /// Applies the outbox bounds now. Returns the rows dropped.
    pub fn compact(&mut self, now: Timestamp) -> Result<u64, CoreError> {
        let (age, rows) = (self.config.outbox_max_age_ms, self.config.outbox_max_rows);
        self.store.compact_outbox(now, age, rows)
    }
}

/// Key of an identity binding.
pub(crate) fn binding_key(e: &crate::model::Embodiment) -> String {
    format!("{}/{}", e.being, e.embodiment)
}

/// Key of a conformance record.
pub(crate) fn conformance_key(harness: &str, version: &str, profile: &str) -> String {
    format!("{harness}@{version}#{profile}")
}
