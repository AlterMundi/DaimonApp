//! The engine-neutral observation view: what journeys and the continuity
//! bundle assert on. It uses the outcome vocabulary of the M1 bundle
//! (`settled`, `held`, `in_flight`, `retained_unsent`, `uncertain`, ...).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::engine::{Core, Incoming};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConsultationId, ConversationId, OriginalId, SessionId, Timestamp, TurnId};
use crate::model::{
    Attempt, AttemptState, Author, ClientSurface, Commission, Consultation, Delivery, DeliveryKind,
    DeliveryState, EarlyStop, Goal, Hold, InputKind, KeptText, LoopPause, Obligation, Phase,
    Producer, Receipts, Restoration, RestoreRoute, ReturnAddress, SessionState, Shown, Surface,
    TurnKind, TurnProject, TurnResult, TurnState,
};

/// Everything observable about the core's state.
#[derive(Debug, Clone, Serialize)]
pub struct Observation {
    /// Conversations. Those a conversation keeps for its projects are in
    /// `projects`: nobody addresses them.
    pub conversations: Vec<ConversationView>,
    /// The conversations kept for projects, each where it stands (#1784).
    pub projects: Vec<crate::engine::ProjectView>,
    /// Originals with their outcomes.
    pub originals: Vec<OriginalView>,
    /// Turns.
    pub turns: Vec<TurnView>,
    /// Deliveries.
    pub deliveries: Vec<Delivery>,
    /// Consultations.
    pub consultations: Vec<Consultation>,
    /// Goals.
    pub goals: Vec<Goal>,
    /// Holds.
    pub holds: Vec<Hold>,
    /// Topics conversations asked to create (#1778).
    pub topics: Vec<crate::model::TopicCreation>,
    /// Attachment bytes still reserved.
    pub reserved_attachment_bytes: u64,
}

/// One conversation.
#[derive(Debug, Clone, Serialize)]
pub struct ConversationView {
    /// Identifier.
    pub id: ConversationId,
    /// Selected harness.
    pub harness: Option<String>,
    /// Current session.
    pub session: Option<SessionId>,
    /// Revision.
    pub revision: u64,
    /// Session state name.
    pub session_state: String,
    /// How often in a row its session did not open, in this process.
    pub failed_opens: u32,
    /// Who had it the last time it did not open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_by: Option<crate::contract::Holder>,
    /// A worker has the session open now.
    pub serving: bool,
    /// Stopped by the human (durable from the request on).
    pub stopped: bool,
    /// `stopping` while the interrupt is requested but not confirmed,
    /// `stopped` once confirmed, `None` when not stopped.
    pub stop_state: Option<String>,
    /// Workspace.
    pub workspace: String,
    /// A relocation the adapter has not confirmed.
    pub relocating_to: Option<String>,
    /// Native session reference.
    pub native_session: Option<String>,
    /// Identity recorded at open.
    pub identity: Option<String>,
    /// Another writer may have written between turns.
    pub external_writes: bool,
    /// Paused by the loop brake, with its reason, until a human message or
    /// a new external result (#1636).
    pub loop_paused: Option<LoopPause>,
    /// What lets it, or its goal, go on while something of these holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifted_by: Option<String>,
    /// Held for its failed automatic turns, until a person writes or a turn
    /// completes (#1833).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failures_held: Option<LoopPause>,
    /// When one thing that waits is tried while held so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failures_retry_at: Option<Timestamp>,
    /// What is tried by itself while held so and when, or why nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failures_trial: Option<String>,
    /// Its goal waits: `goal waiting: <reason>, wakes on <condition>`, so
    /// the human sees the state without the model saying anything.
    pub goal_waiting: Option<String>,
    /// Texts written outside any turn and kept, unpublished, because the
    /// request that started the work is not certain (#1680).
    pub kept_texts: Vec<KeptText>,
    /// The harness compacted its context at this time, and the continuity
    /// block that repairs it has not reached it yet (#1802).
    pub compacted: Option<crate::ids::Timestamp>,
    /// What it was given back after its latest compactions (#1914).
    pub restorations: Vec<crate::model::Restoration>,
}

/// How a conversation stands with the compactions of its harness (#1914).
#[derive(Debug, Clone, Serialize)]
pub struct CompactionView {
    /// Conversation.
    pub conversation: ConversationId,
    /// Its harness reports them. `false`: one passes unseen and nothing is
    /// given back. Absent: its adapter did not say yet.
    pub reported: Option<bool>,
    /// What one loses can be given before the model goes on.
    pub at_once: bool,
    /// The harness compacted then, and nothing was given back yet.
    pub pending_since: Option<crate::ids::Timestamp>,
    /// Why it was not given at once, where the harness waited for it.
    pub pending_why: Option<String>,
    /// The latest receipt.
    pub last: Option<crate::model::Restoration>,
    /// When it compacted and nothing was given back before it compacted
    /// again, of the latest ones.
    pub not_given: Vec<crate::ids::Timestamp>,
}

/// One original.
#[derive(Debug, Clone, Serialize)]
pub struct OriginalView {
    /// Identifier.
    pub id: OriginalId,
    /// Conversation.
    pub conversation: ConversationId,
    /// Author.
    pub author: Author,
    /// Surface.
    pub surface: Surface,
    /// Kind.
    pub kind: InputKind,
    /// Text.
    pub text: String,
    /// Its files.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::model::Attachment>,
    /// Engine-neutral outcome.
    pub outcome: String,
    /// Phase.
    pub phase: Phase,
    /// Obligation.
    pub obligation: Option<Obligation>,
    /// Reference to the original it answers for.
    pub refers_to: Option<OriginalId>,
    /// Attempts.
    pub attempts: Vec<Attempt>,
    /// Distinct turns whose answer was delivered for it.
    pub answers: usize,
    /// Receipts.
    pub receipts: Receipts,
    /// Surface dedup key.
    pub dedup: Option<String>,
    /// Where its answer goes.
    pub answers_at: ReturnAddress,
    /// What the client that it was written in said of itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientSurface>,
    /// The commission of a request of another entry served here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commission: Option<Commission>,
    /// The person's message this one gives again, alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<OriginalId>,
    /// The project it is about, where it names one (#1914).
    pub project: Option<crate::model::ProjectMark>,
    /// Where it was heard, if a microphone did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<crate::model::Heard>,
}

/// One turn's answer to one original, as authored: its parts in order, all
/// of them there, and the harness's status beside them (#1637).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicalAnswer {
    /// The turn (a delivery without one: itself).
    pub result: String,
    /// The authored parts this original may see: delivery id and text.
    pub parts: Vec<(String, String)>,
    /// The harness stopped the answer early; without parts, before any text.
    pub stopped_early: Option<EarlyStop>,
}

impl LogicalAnswer {
    /// The authored text, the only one a declaration is read from.
    #[must_use]
    pub fn text(&self) -> String {
        let texts: Vec<&str> = self.parts.iter().map(|p| p.1.as_str()).collect();
        texts.join("\n\n")
    }

    /// `body` (the authored text as the receiver may see it) followed by the
    /// harness's status, if any.
    #[must_use]
    pub fn rendered(&self, body: &str) -> String {
        match &self.stopped_early {
            Some(s) if self.parts.is_empty() => s.notice(false),
            Some(s) => format!("{body}\n\n{}", s.notice(true)),
            None => body.to_string(),
        }
    }
}

impl Observation {
    /// The complete answers given to an original, for an executor that
    /// returns them through the obligation ledger. A turn the harness
    /// stopped before any text is one without parts; a turn that wrote
    /// nothing for another reason, or nothing this original may see, gives
    /// none.
    #[must_use]
    pub fn logical_answers(&self, original: &OriginalId) -> Vec<LogicalAnswer> {
        let mut found: BTreeMap<String, Vec<&Delivery>> = BTreeMap::new();
        for d in &self.deliveries {
            if d.kind == DeliveryKind::Answer && d.covers.contains(original) {
                let result = d.turn.as_ref().map_or(&d.id.0, |t| &t.0);
                found.entry(result.clone()).or_default().push(d);
            }
        }
        // Left without an answer by a turn stopped before any text.
        let left = self.originals.iter().find(|o| &o.id == original);
        let stopped = self
            .turns
            .iter()
            .filter(|t| t.stopped_early.is_some())
            .find(|t| match (left.map(|o| &o.phase), &t.result) {
                (Some(Phase::Unanswered { turn }), Some(TurnResult::Completed { parts, .. })) => {
                    &t.id == turn && parts.is_empty()
                }
                (Some(Phase::Interrupted), Some(TurnResult::Interrupted { .. })) => {
                    t.originals.contains(original)
                }
                _ => false,
            });
        if let Some(t) = stopped {
            found.entry(t.id.0.clone()).or_default();
        }
        found
            .into_iter()
            .filter(|(_, ds)| ds.first().is_none_or(|d| d.parts as usize == ds.len()))
            .map(|(result, mut ds)| {
                ds.sort_by_key(|d| d.part);
                LogicalAnswer {
                    stopped_early: self
                        .turns
                        .iter()
                        .find(|t| t.id.0 == result)
                        .and_then(|t| t.stopped_early.clone()),
                    parts: ds
                        .into_iter()
                        .map(|d| (d.id.0.clone(), d.text.clone()))
                        .collect(),
                    result,
                }
            })
            .collect()
    }
}

/// The stage a surface may show on a person's message (#1776), each backed
/// by the core's own evidence, never by a guess.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptStage {
    /// The core received it (its reception receipt).
    Received,
    /// The harness acknowledged it: it has it and works on it (incorporation).
    Incorporated,
    /// Its answer was published, every part of it (publication).
    Answered,
    /// Retained unsent until capacity or a usage window allows it.
    Held,
    /// Its turn ended without an answer for it: uncertain, kept for
    /// reconciliation, or with nothing it may see.
    Failed,
    /// Its turn was interrupted: the person's own Stop, not a failure, so
    /// nothing is shown.
    Withdrawn,
}

/// One person's message and the stage a surface may show on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SurfaceReceipt {
    /// The original.
    pub original: OriginalId,
    /// Its conversation.
    pub conversation: ConversationId,
    /// The surface's own message (for Telegram, its message id).
    pub message: Option<String>,
    /// Its stage now.
    pub stage: ReceiptStage,
}

/// The stage of a person's message; none for anything else (a module, a
/// conversation, a session) or one settled by an explicit resolve.
fn surface_receipt(o: &crate::model::Original) -> Option<SurfaceReceipt> {
    if !matches!(o.author, Author::Human { .. }) {
        return None;
    }
    let taken = o.receipts.incorporation.is_some();
    let stage = match &o.phase {
        Phase::Queued | Phase::Submitting | Phase::Accepted if taken => ReceiptStage::Incorporated,
        Phase::Queued | Phase::Submitting | Phase::Accepted => ReceiptStage::Received,
        Phase::Answered if o.receipts.publication.is_some() => ReceiptStage::Answered,
        Phase::Answered => ReceiptStage::Incorporated,
        Phase::RetainedUnsent { .. } => ReceiptStage::Held,
        Phase::Uncertain { .. } | Phase::Reconciliation { .. } | Phase::Unanswered { .. } => {
            ReceiptStage::Failed
        }
        Phase::Interrupted => ReceiptStage::Withdrawn,
        Phase::Resolved { .. } => return None,
    };
    Some(SurfaceReceipt {
        original: o.id.clone(),
        conversation: o.conversation.clone(),
        message: o.return_address.message.clone(),
        stage,
    })
}

/// A message whose final stage its surface has not confirmed showing.
fn owed_final(o: &crate::model::Original) -> Option<SurfaceReceipt> {
    let shown = o.receipts.shown?;
    let r = surface_receipt(o)?;
    let final_stage = matches!(
        r.stage,
        ReceiptStage::Answered | ReceiptStage::Failed | ReceiptStage::Withdrawn
    );
    (final_stage && shown.stage != Some(r.stage)).then_some(r)
}

/// One turn.
#[derive(Debug, Clone, Serialize)]
pub struct TurnView {
    /// Identifier.
    pub id: TurnId,
    /// Conversation.
    pub conversation: ConversationId,
    /// Session.
    pub session: SessionId,
    /// Continuation or originals.
    pub continuation: bool,
    /// State name.
    pub state: String,
    /// Result, once written.
    pub result: Option<TurnResult>,
    /// Originals covered.
    pub originals: Vec<OriginalId>,
    /// Latest drafts.
    pub progress: Vec<String>,
    /// The harness stopped its answer early, as reported (#1637).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_early: Option<EarlyStop>,
    /// The core asked it to end at rest for a person's message that came
    /// meanwhile (emulated steer, contract 1.11).
    pub rest_requested: bool,
    /// The project it was worked for, and how its guide stood (#1914).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Box<TurnProject>>,
    /// Where its result comes from, as whoever receives it is told.
    pub provenance: crate::provenance::Provenance,
    /// When it started.
    pub started_at: Timestamp,
    /// When it finished, once it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<Timestamp>,
    /// For a continuation, the goal revision it was checked against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_revision: Option<u64>,
    /// As it ended, the conversation acted for somebody else than the paired
    /// person.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub for_another: bool,
    /// The latest time its harness compacted while it ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compacting: Option<crate::model::Compacting>,
}

/// A running turn's latest draft, for a surface's projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftView {
    /// The turn.
    pub turn: TurnId,
    /// The conversation of its first original from the surface.
    pub conversation: ConversationId,
    /// The latest draft.
    pub text: String,
}

impl Core {
    /// The latest draft of each running turn that serves an original from
    /// `surface` (the first such original names the conversation). Only
    /// live turns are looked at (a1), not the history.
    pub fn drafts(&self, surface: Surface) -> Vec<DraftView> {
        self.live_turns()
            .filter(|t| self.may_speak(t))
            .filter_map(|t| {
                let text = t.progress.last()?.clone();
                let first = t
                    .originals
                    .iter()
                    .filter_map(|id| self.state.originals.get(id))
                    .filter(|o| o.surface == surface)
                    .min_by(|a, b| a.id.cmp(&b.id))?;
                Some(DraftView {
                    turn: t.id.clone(),
                    conversation: first.conversation.clone(),
                    text,
                })
            })
            .collect()
    }

    /// Whether a worker has a session open now, of any conversation here.
    #[must_use]
    pub fn serves(&self) -> bool {
        self.links.values().any(|l| l.opened)
    }

    /// The originals that a module brought, whose surface dedup key starts with `prefix` and that no
    /// automatic step changes any more (terminal, or covered by a result that
    /// had nothing for them): their conversation, dedup key, phase, and whether
    /// it may have reached a harness: false only when every attempt is proven
    /// not sent. For an entry that tells a producer what became of the work it
    /// handed over (#1785).
    pub fn settled_by_dedup(&self, prefix: &str) -> Vec<(ConversationId, String, Phase, bool)> {
        self.state
            .originals
            .values()
            .filter(|o| o.producer() == Producer::Module)
            .filter(|o| o.phase.is_terminal() || matches!(o.phase, Phase::Unanswered { .. }))
            .filter_map(|o| {
                let dedup = o.dedup.as_ref().filter(|d| d.starts_with(prefix))?;
                let reached = o.receipts.incorporation.is_some()
                    || o.attempts.iter().any(|id| {
                        let attempt = self.state.attempts.get(id);
                        attempt.is_none_or(|a| a.state != AttemptState::NotSent)
                    });
                Some((
                    o.conversation.clone(),
                    dedup.clone(),
                    o.phase.clone(),
                    reached,
                ))
            })
            .collect()
    }

    /// Of these originals, the ones from `surface` the harness has
    /// incorporated, with their surface dedup keys: recovered by id, for a
    /// consumer woken by the outbox (a1).
    pub fn incorporated(
        &self,
        ids: &[OriginalId],
        surface: Surface,
    ) -> Vec<(OriginalId, Option<String>)> {
        ids.iter()
            .filter_map(|id| self.state.originals.get(id))
            .filter(|o| o.surface == surface && o.receipts.incorporation.is_some())
            .map(|o| (o.id.clone(), o.dedup.clone()))
            .collect()
    }

    /// Originals from `surface` still in progress that the harness has
    /// incorporated: what a consumer whose outbox cursor fell behind (the
    /// outbox was compacted past it) rebuilds from.
    pub fn incorporated_in_progress(&self, surface: Surface) -> Vec<(OriginalId, Option<String>)> {
        self.state
            .originals
            .values()
            .filter(|o| !o.phase.is_terminal())
            .filter(|o| o.surface == surface && o.receipts.incorporation.is_some())
            .map(|o| (o.id.clone(), o.dedup.clone()))
            .collect()
    }

    /// What a surface may show on a person's own messages (#1776): the stage
    /// of each of these originals from `surface`, read from the core's
    /// evidence only. Recovered by id, for a consumer woken by the outbox (a1).
    pub fn surface_receipts(&self, ids: &[OriginalId], surface: Surface) -> Vec<SurfaceReceipt> {
        ids.iter()
            .filter_map(|id| self.state.originals.get(id))
            .filter(|o| o.surface == surface)
            .filter_map(surface_receipt)
            .collect()
    }

    /// The same for every original from `surface` still in progress: what a
    /// consumer that starts, or whose outbox cursor fell behind, rebuilds
    /// from (the history needs none).
    pub fn surface_receipts_in_progress(&self, surface: Surface) -> Vec<SurfaceReceipt> {
        self.state
            .originals
            .values()
            .filter(|o| o.surface == surface)
            .filter(|o| !o.phase.is_terminal() || self.awaits_publication(o))
            .filter_map(surface_receipt)
            .chain(
                // A final stage the surface has not confirmed it shows
                // (review of #1777, round 2): a restart between the
                // publication and the reaction loses nothing.
                self.state
                    .originals
                    .values()
                    .filter(|o| o.surface == surface && o.phase.is_terminal())
                    .filter(|o| !self.awaits_publication(o))
                    .filter_map(owed_final),
            )
            .collect()
    }

    /// The surface confirms it shows `stage` on a person's message (review
    /// of #1777, round 2). Only a final stage is recorded (the others are
    /// rebuilt from what is in progress): once it is, the message is no
    /// longer owed its reaction. A stage that is not the message's own is
    /// ignored.
    pub fn surface_receipt_shown(
        &mut self,
        now: Timestamp,
        original: &OriginalId,
        stage: ReceiptStage,
    ) -> Result<(), CoreError> {
        let final_stage = matches!(
            stage,
            ReceiptStage::Answered | ReceiptStage::Failed | ReceiptStage::Withdrawn
        );
        self.run(now, |core| {
            let o = core
                .state
                .originals
                .get(original)
                .ok_or_else(|| CoreError::UnknownOriginal(original.clone()))?;
            let current = surface_receipt(o).map(|r| r.stage);
            if !final_stage
                || current != Some(stage)
                || o.receipts.shown.is_none_or(|s| s.stage == Some(stage))
            {
                return Ok(());
            }
            let mut o = o.clone();
            o.receipts.shown = Some(Shown { stage: Some(stage) });
            core.put_original(o);
            Ok(())
        })
    }

    /// An answered original whose answer is not published yet: its stage
    /// still changes, with the publication (review of #1777, item 1).
    fn awaits_publication(&self, o: &crate::model::Original) -> bool {
        matches!(o.phase, Phase::Answered)
            && o.receipts.publication.is_none()
            && (self.state.idx.covering.get(&o.id).into_iter().flatten())
                .filter_map(|id| self.state.deliveries.get(id))
                .any(|d| {
                    matches!(d.kind, DeliveryKind::Answer | DeliveryKind::File)
                        && !matches!(d.state, DeliveryState::Published { .. })
                })
    }

    /// What changed on a person's messages from `surface` since the outbox
    /// position `after` (a1): the stage of every original an event after it
    /// names, and of those in `follow`; rebuilt from what is in progress
    /// when the outbox was compacted past `after`. Returns the position read
    /// up to.
    pub fn surface_receipt_changes(
        &self,
        after: u64,
        follow: Vec<OriginalId>,
        surface: Surface,
    ) -> (u64, Vec<SurfaceReceipt>) {
        let (first, last) = self.store().outbox_bounds().unwrap_or((0, 0));
        let mut ids = follow;
        let next = if first > after + 1 {
            ids.extend(
                self.surface_receipts_in_progress(surface)
                    .into_iter()
                    .map(|r| r.original),
            );
            last
        } else {
            let events = self.store().events_after(after, 1_000).unwrap_or_default();
            let next = events.last().map_or(after, |(seq, _)| *seq);
            ids.extend(events.into_iter().flat_map(|(_, e)| {
                match e.kind {
                    EventKind::OriginalReceived { original, .. }
                    | EventKind::PhaseChanged { original, .. } => vec![original],
                    // A publication settles the originals it covers without a
                    // phase change: the delivery event names them.
                    EventKind::Delivery { delivery, .. } => self
                        .state
                        .deliveries
                        .get(&delivery)
                        .map(|d| d.covers.clone())
                        .unwrap_or_default(),
                    _ => Vec::new(),
                }
            }));
            next
        };
        ids.sort();
        ids.dedup();
        (next, self.surface_receipts(&ids, surface))
    }

    /// The conversations where a turn serving a person's message from
    /// `surface` is at work now and may still speak (#1776): a running turn,
    /// not being interrupted, not held, not stopped. Only live turns are
    /// looked at (a1).
    pub fn working(&self, surface: Surface) -> Vec<ConversationId> {
        let mut found: Vec<ConversationId> = self
            .live_turns()
            .filter(|t| self.may_speak(t))
            .filter(|t| {
                t.originals.iter().any(|id| {
                    self.state.originals.get(id).is_some_and(|o| {
                        o.surface == surface && matches!(o.author, Author::Human { .. })
                    })
                })
            })
            .map(|t| t.conversation.clone())
            .collect();
        found.sort();
        found.dedup();
        found
    }

    /// The conversation of an original, or of the first original a
    /// delivery covers (looked up by id, not through the full view).
    pub fn conversation_of(
        &self,
        original: Option<&OriginalId>,
        delivery: Option<&crate::ids::DeliveryId>,
    ) -> Option<ConversationId> {
        let original = match (original, delivery) {
            (Some(o), _) => o,
            (None, Some(d)) => self.state.deliveries.get(d)?.covers.first()?,
            _ => return None,
        };
        self.state
            .originals
            .get(original)
            .map(|o| o.conversation.clone())
    }

    /// What each conversation loses when its harness compacts, and what it
    /// was given back: no model is asked.
    #[must_use]
    pub fn compactions(&self) -> Vec<CompactionView> {
        let sessions = self.state.conversations.values().filter_map(|c| {
            let sid = c.session.as_ref()?;
            Some((c, sid, self.state.sessions.get(sid)?))
        });
        let given = |r: &Restoration| r.route != RestoreRoute::NotGiven;
        sessions
            .map(|(c, sid, s)| {
                let descriptor = self.links.get(sid).and_then(|l| l.descriptor.as_ref());
                CompactionView {
                    conversation: c.id.clone(),
                    reported: descriptor.map(|d| d.capabilities.compaction.is_some()),
                    at_once: descriptor
                        .and_then(|d| d.capabilities.compaction)
                        .is_some_and(|c| c.at_once),
                    pending_since: s.compacted,
                    pending_why: s.not_restored.clone(),
                    last: s.restorations.iter().rfind(|r| given(r)).cloned(),
                    not_given: (s.restorations.iter().filter(|r| !given(r)))
                        .map(|r| r.compacted)
                        .collect(),
                }
            })
            .collect()
    }

    /// One consultation, by its id.
    pub fn consultation(&self, id: &ConsultationId) -> Option<&Consultation> {
        self.state.consultations.get(id)
    }

    /// The original that its conversation has of this one, given before by the
    /// same producer under the same surface key, if any.
    pub fn received_before(&self, incoming: &Incoming) -> Option<&OriginalId> {
        let key = incoming.dedup.clone()?;
        self.state
            .dedup
            .get(&(incoming.conversation.clone(), incoming.producer(), key))
    }

    /// The surface key of an original.
    pub fn key_of(&self, original: &OriginalId) -> Option<&str> {
        self.state.originals.get(original)?.dedup.as_deref()
    }

    /// The observation view of the whole state.
    pub fn observe(&self) -> Observation {
        self.observe_calls.set(self.observe_calls.get() + 1);
        let s = &self.state;
        let conversations = s
            .conversations
            .values()
            .filter(|c| !s.is_child(&c.id))
            .map(|c| {
                let session = c.session.as_ref().and_then(|id| s.sessions.get(id));
                ConversationView {
                    id: c.id.clone(),
                    harness: c.harness.as_ref().map(|h| h.0.clone()),
                    session: c.session.clone(),
                    revision: c.revision,
                    session_state: session.map_or("none".into(), |s| match &s.state {
                        SessionState::Opening => "opening".into(),
                        SessionState::Open => "open".into(),
                        SessionState::Fenced { reason } => format!("fenced:{reason:?}"),
                        SessionState::Archived => "archived".into(),
                    }),
                    failed_opens: (c.session.as_ref())
                        .and_then(|id| self.failures.get(id))
                        .map_or(0, |f| f.count),
                    held_by: (c.session.as_ref())
                        .and_then(|id| self.failures.get(id)?.holder.clone()),
                    serving: (c.session.as_ref())
                        .and_then(|id| self.links.get(id))
                        .is_some_and(|l| l.opened),
                    stopped: c.stop.is_some(),
                    stop_state: c.stop.as_ref().map(|s| {
                        if s.confirmed_at.is_some() {
                            "stopped".to_string()
                        } else {
                            "stopping".to_string()
                        }
                    }),
                    workspace: c.workspace.clone(),
                    relocating_to: session.and_then(|s| s.relocating_to.clone()),
                    compacted: session.and_then(|s| s.compacted),
                    restorations: session.map_or_else(Vec::new, |s| s.restorations.clone()),
                    native_session: session.and_then(|s| s.native_session.clone()),
                    identity: session.and_then(|s| s.identity.clone()),
                    external_writes: session.is_some_and(|s| s.external_writes),
                    loop_paused: c.automatic.paused.clone(),
                    lifted_by: self.lifted_by(c).map(String::from),
                    failures_held: c.automatic.failing.clone(),
                    failures_retry_at: c.automatic.failures.retry_at,
                    failures_trial: (c.automatic.failing.as_ref()).map(|_| self.trial_told(c)),
                    goal_waiting: s
                        .goals
                        .get(&c.id)
                        .filter(|g| g.status == crate::model::GoalStatus::Active)
                        .and_then(|g| g.waiting.as_ref())
                        .map(crate::model::GoalWait::describe),
                    kept_texts: c.kept_texts.clone(),
                }
            })
            .collect();
        let originals = s
            .originals
            .values()
            .map(|o| {
                let stopped = self.stopped(&o.conversation);
                let outcome = if o.phase == Phase::Queued && stopped {
                    "held".to_string()
                } else {
                    o.phase.name().to_string()
                };
                // Indexed by original (a1): the view no longer scans every
                // delivery for every original.
                let answers: BTreeSet<&TurnId> = s
                    .idx
                    .covering
                    .get(&o.id)
                    .into_iter()
                    .flatten()
                    .filter_map(|d| s.deliveries.get(d))
                    .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&o.id))
                    .filter_map(|d| d.turn.as_ref())
                    .collect();
                OriginalView {
                    id: o.id.clone(),
                    conversation: o.conversation.clone(),
                    author: o.author.clone(),
                    surface: o.surface,
                    kind: o.kind.clone(),
                    text: o.text.clone(),
                    attachments: o.attachments.clone(),
                    outcome,
                    phase: o.phase.clone(),
                    obligation: o.obligation.clone(),
                    refers_to: o.refers_to.clone(),
                    attempts: o
                        .attempts
                        .iter()
                        .filter_map(|a| s.attempts.get(a).cloned())
                        .collect(),
                    answers: answers.len(),
                    receipts: o.receipts.clone(),
                    dedup: o.dedup.clone(),
                    answers_at: o.return_address.clone(),
                    client: o.envelope.as_ref().and_then(|e| e.client.clone()),
                    commission: o.commission.clone(),
                    again: o.again.clone(),
                    project: o.project.clone(),
                    heard: o.heard().cloned(),
                }
            })
            .collect();
        let turns = s
            .turns
            .values()
            .map(|t| TurnView {
                id: t.id.clone(),
                conversation: t.conversation.clone(),
                session: t.session.clone(),
                continuation: matches!(t.kind, TurnKind::Continuation { .. }),
                state: match &t.state {
                    TurnState::Preparing => "preparing",
                    TurnState::Running => "running",
                    TurnState::Recovering => "recovering",
                    TurnState::Withdrawn => "withdrawn",
                    TurnState::Finished { .. } => "finished",
                }
                .into(),
                result: match &t.state {
                    TurnState::Finished { result, .. } => Some(result.clone()),
                    _ => None,
                },
                originals: t.originals.clone(),
                progress: t.progress.clone(),
                stopped_early: t.stopped_early.clone(),
                rest_requested: t.rest_requested.is_some(),
                project: t.project.clone(),
                provenance: crate::provenance::Provenance::of(crate::provenance::Born::Turn(t)),
                started_at: t.started_at,
                for_another: t.for_another,
                compacting: t.compacting,
                finished_at: match &t.state {
                    TurnState::Finished { at, .. } => Some(*at),
                    _ => None,
                },
                goal_revision: match t.kind {
                    TurnKind::Continuation { goal_revision } => Some(goal_revision),
                    TurnKind::Originals => None,
                },
            })
            .collect();
        Observation {
            conversations,
            projects: self.projects(),
            originals,
            turns,
            deliveries: s.deliveries.values().cloned().collect(),
            consultations: s.consultations.values().cloned().collect(),
            goals: s.goals.values().cloned().collect(),
            holds: s.holds.values().cloned().collect(),
            topics: s.topics.values().cloned().collect(),
            reserved_attachment_bytes: self.reserved_attachment_bytes(),
        }
    }

    /// Compact live status of one conversation for health/status readers:
    /// goal, execution, running tools, human wait, stop/error flags and latest
    /// exchange, without scanning or serializing the conversation's history.
    #[must_use]
    pub fn topic_status(&self, id: &ConversationId) -> Option<TopicStatus> {
        let c = self.state.conversations.get(id)?;
        let harness = c.harness.as_ref().map(|h| h.0.clone());
        let failed_opens = c
            .session
            .as_ref()
            .and_then(|sid| self.failures.get(sid))
            .map_or(0, |f| f.count);
        let live_turn = self.live_turns().find(|t| &t.conversation == id);
        let queued = self.state.idx.queued.get(id).map_or(0, BTreeSet::len)
            + self
                .state
                .idx
                .retained
                .iter()
                .filter(|oid| {
                    self.state
                        .originals
                        .get(*oid)
                        .is_some_and(|o| &o.conversation == id)
                })
                .count();
        let execution = if live_turn.is_some() {
            "working"
        } else if queued > 0 {
            "queued"
        } else {
            "idle"
        };
        let (goal_state, goal_revision) = match self.state.goals.get(id) {
            None => ("absent", None),
            Some(g) => (
                match g.status {
                    crate::model::GoalStatus::Active => "active",
                    crate::model::GoalStatus::Paused => "paused",
                    crate::model::GoalStatus::Complete => "complete",
                },
                Some(g.revision),
            ),
        };
        let tools_running = match live_turn {
            Some(t) => self.tools.get(&t.id).map(|&n| n > 0),
            None => Some(false),
        };
        let waiting_for_human = self.waits_for_person(id);
        let last_conversation_at = self.state.idx.last_exchange.get(id).copied();
        Some(TopicStatus {
            conversation: id.clone(),
            harness,
            execution,
            work_started_at: live_turn.map(|t| t.started_at),
            queued,
            goal_state,
            goal_revision,
            tools_running,
            waiting_for_human,
            stopped: c.stop.is_some(),
            error: c.automatic.failing.is_some() || failed_opens > 0,
            last_conversation_at,
        })
    }
}

/// Compact live status of one conversation served by this core.
#[derive(Debug, Clone, Serialize)]
pub struct TopicStatus {
    /// Conversation identifier (`CHAT:THREAD`).
    pub conversation: ConversationId,
    /// Harness of the current session, when opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// Execution state (`working`, `queued`, `idle`).
    pub execution: &'static str,
    /// Start timestamp of the running turn, when `execution == "working"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_started_at: Option<Timestamp>,
    /// Number of queued or retained-unsent originals in this core.
    pub queued: usize,
    /// Goal state (`absent`, `active`, `paused`, `complete`).
    pub goal_state: &'static str,
    /// Goal revision, when a goal exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_revision: Option<u64>,
    /// Whether tools are running on the live turn (`None` when unreported).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools_running: Option<bool>,
    /// Whether an item that was opened for the person is open. What waits for
    /// another conversation or a worker is in `/pending` too, and asks nothing
    /// of them.
    pub waiting_for_human: bool,
    /// Stopped by the human.
    pub stopped: bool,
    /// Held for repeated failures or failed session opens.
    pub error: bool,
    /// Latest human original reception or published/settled visible answer/file timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_conversation_at: Option<Timestamp>,
}
