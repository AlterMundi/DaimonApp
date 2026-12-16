//! The engine-neutral observation view: what journeys and the continuity
//! bundle assert on. It uses the outcome vocabulary of the M1 bundle
//! (`settled`, `held`, `in_flight`, `retained_unsent`, `uncertain`, ...).

use std::collections::BTreeSet;

use serde::Serialize;

use crate::engine::Core;
use crate::ids::{ConversationId, OriginalId, SessionId, TurnId};
use crate::model::{
    Attempt, Author, Consultation, Delivery, DeliveryKind, Goal, Hold, InputKind, LoopPause,
    Obligation, Phase, Receipts, SessionState, Surface, TurnKind, TurnResult, TurnState,
};

/// Everything observable about the core's state.
#[derive(Debug, Clone, Serialize)]
pub struct Observation {
    /// Conversations.
    pub conversations: Vec<ConversationView>,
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
            .filter(|t| t.state == TurnState::Running)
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

    /// The observation view of the whole state.
    pub fn observe(&self) -> Observation {
        self.observe_calls.set(self.observe_calls.get() + 1);
        let s = &self.state;
        let conversations = s
            .conversations
            .values()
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
                    native_session: session.and_then(|s| s.native_session.clone()),
                    identity: session.and_then(|s| s.identity.clone()),
                    external_writes: session.is_some_and(|s| s.external_writes),
                    loop_paused: c.automatic.paused.clone(),
                }
            })
            .collect();
        let originals = s
            .originals
            .values()
            .map(|o| {
                let stopped = s
                    .conversations
                    .get(&o.conversation)
                    .is_some_and(|c| c.stop.is_some());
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
            })
            .collect();
        Observation {
            conversations,
            originals,
            turns,
            deliveries: s.deliveries.values().cloned().collect(),
            consultations: s.consultations.values().cloned().collect(),
            goals: s.goals.values().cloned().collect(),
            holds: s.holds.values().cloned().collect(),
            reserved_attachment_bytes: self.reserved_attachment_bytes(),
        }
    }
}
