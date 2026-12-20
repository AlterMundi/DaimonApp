//! The event outbox: events written in the same transaction as the state
//! change, delivered to consumers by cursor (A.3 Event outbox).

use serde::{Deserialize, Serialize};

use crate::ids::{
    ConsultationId, ConversationId, DeliveryId, HoldId, OriginalId, SessionId, Timestamp, TurnId,
};

/// One outbox event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreEvent {
    /// When it happened.
    pub at: Timestamp,
    /// What happened.
    pub kind: EventKind,
}

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EventKind {
    /// An original was received.
    OriginalReceived {
        /// Original.
        original: OriginalId,
        /// Conversation.
        conversation: ConversationId,
    },
    /// An original changed phase.
    PhaseChanged {
        /// Original.
        original: OriginalId,
        /// New phase name.
        phase: String,
    },
    /// A turn started.
    TurnStarted {
        /// Turn.
        turn: TurnId,
        /// Conversation.
        conversation: ConversationId,
    },
    /// A turn finished with its result.
    TurnFinished {
        /// Turn.
        turn: TurnId,
        /// Result kind.
        result: String,
    },
    /// A delivery was created or changed.
    Delivery {
        /// Delivery.
        delivery: DeliveryId,
        /// State name.
        state: String,
    },
    /// A goal changed.
    GoalChanged {
        /// Conversation.
        conversation: ConversationId,
        /// Revision.
        revision: u64,
    },
    /// A continuation was decided.
    ContinuationDecided {
        /// Conversation.
        conversation: ConversationId,
        /// Allowed or the refusal reason.
        decision: String,
    },
    /// A consultation was opened.
    ConsultationOpened {
        /// Consultation.
        consultation: ConsultationId,
    },
    /// A consultation returned or expired.
    ConsultationClosed {
        /// Consultation.
        consultation: ConsultationId,
    },
    /// The human stopped or resumed a conversation.
    StopChanged {
        /// Conversation.
        conversation: ConversationId,
        /// Stopped now.
        stopped: bool,
    },
    /// A harness was selected: a new session at a new revision.
    HarnessSelected {
        /// Conversation.
        conversation: ConversationId,
        /// New session.
        session: SessionId,
    },
    /// A conversation's native session was renewed on the same harness: a
    /// new session at a new revision, the old one archived read-only.
    SessionRenewed {
        /// Conversation.
        conversation: ConversationId,
        /// The archived session.
        previous: SessionId,
        /// New session.
        session: SessionId,
        /// Who decided it.
        by: crate::model::Author,
        /// Why.
        reason: String,
        /// The new session starts from a handover the conversation wrote
        /// (#1822); otherwise from the core's own seed.
        #[serde(default)]
        handover: bool,
    },
    /// A renewal of the conversation's session became due (#1822): it runs
    /// at the next rest.
    RenewalDue {
        /// Conversation.
        conversation: ConversationId,
        /// The session to renew.
        session: SessionId,
        /// Who decided it.
        by: crate::model::Author,
        /// Why.
        reason: String,
    },
    /// The conversation and its human were told that a renewal is coming
    /// (#1822).
    RenewalWarned {
        /// Conversation.
        conversation: ConversationId,
        /// The session.
        session: SessionId,
        /// Why it is coming.
        reason: String,
    },
    /// A coming automatic renewal was postponed once (#1822).
    RenewalPostponed {
        /// Conversation.
        conversation: ConversationId,
        /// The session.
        session: SessionId,
        /// Who postponed it.
        by: crate::model::Author,
    },
    /// A session changed state.
    SessionState {
        /// Session.
        session: SessionId,
        /// State name.
        state: String,
    },
    /// A relocation settled.
    Relocated {
        /// Conversation.
        conversation: ConversationId,
        /// Workspace.
        workspace: String,
    },
    /// A topic creation was asked or changed (#1778).
    Topic {
        /// The creation.
        topic: crate::ids::TopicCreationId,
        /// State name.
        state: String,
    },
    /// A person's message came while a turn ran, on a harness that cannot
    /// take it into that turn: the core asked the turn to end at rest, so the
    /// message runs next (contract 1.11, emulated steer).
    RestRequested {
        /// The running turn.
        turn: TurnId,
        /// The message that asked for it.
        original: OriginalId,
    },
    /// A hold was placed, renewed or released.
    Hold {
        /// Hold.
        hold: HoldId,
        /// Placed, renewed, released or expired.
        change: String,
    },
}
