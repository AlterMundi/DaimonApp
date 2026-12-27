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
        /// Who settled an uncertain one. Both optional, so an earlier
        /// release reads the event as before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<crate::model::Author>,
        /// Why.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// A goal changed.
    GoalChanged {
        /// Conversation.
        conversation: ConversationId,
        /// Revision.
        revision: u64,
        /// Who changed it. Optional, so that an event of an earlier release
        /// reads as before, and an earlier release reads this one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<crate::model::Author>,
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
        /// Who stopped or resumed it. Optional, as a goal's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<crate::model::Author>,
        /// What the door said of `by`: `presumed` where it named nobody.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<crate::model::AuthorEvidence>,
    },
    /// A harness was selected: a new session at a new revision. The first
    /// selection binds the conversation; a switch of a bound conversation to
    /// another harness (`Core::switch_harness`) also names the archived
    /// session and why. The fields after `session` are optional so that an
    /// earlier release reads the event as it always did.
    HarnessSelected {
        /// Conversation.
        conversation: ConversationId,
        /// New session.
        session: SessionId,
        /// The archived session, when a bound conversation switched.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<SessionId>,
        /// Who decided it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<crate::model::Author>,
        /// Why (a switch always names its reason).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Originals of unknown outcome the decider sent again to the new
        /// session with the switch.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sent_again: Vec<OriginalId>,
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
        /// The archived session whose native session it goes on with, when it
        /// is not a new one (`Core::bind_session`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bound: Option<SessionId>,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A harness selection journaled by an earlier release reads as one
    /// without a previous session, author or reason; a first selection is
    /// written with no previous session and no reason; a switch is read back
    /// with all three. An earlier release ignores the fields it does not know
    /// (the variant does not deny them), so the outbox stays readable after a
    /// rollback.
    #[test]
    fn harness_selected_reads_across_releases() {
        let earlier = r#"{"event":"harness_selected","conversation":"c","session":"c~1"}"#;
        let read: EventKind = serde_json::from_str(earlier).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            read,
            EventKind::HarnessSelected {
                conversation: ConversationId::new("c"),
                session: SessionId::new("c~1"),
                previous: None,
                by: None,
                reason: None,
                sent_again: Vec::new(),
            }
        );
        assert_eq!(
            serde_json::to_string(&read).unwrap_or_default(),
            earlier,
            "unchanged when there is nothing more to say"
        );
        let switched = EventKind::HarnessSelected {
            conversation: ConversationId::new("c"),
            session: SessionId::new("c~2"),
            previous: Some(SessionId::new("c~1")),
            by: Some(crate::model::Author::Module {
                name: "operator".into(),
            }),
            reason: Some("quota".into()),
            sent_again: vec![OriginalId::new("o-1")],
        };
        let text = serde_json::to_string(&switched).unwrap_or_default();
        let back: EventKind = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(back, switched);
    }
}
