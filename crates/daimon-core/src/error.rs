//! Typed errors of the core (§7.3). Causes are kept in the chain.

use crate::ids::{ConversationId, DeliveryId, HoldId, OriginalId};

/// An error of a core operation.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// The store failed.
    #[error("store")]
    Store(#[from] rusqlite::Error),
    /// A stored document could not be encoded or decoded.
    #[error("encoding")]
    Encoding(#[from] serde_json::Error),
    /// An adapter process could not be started or written to.
    #[error("adapter process")]
    Io(#[from] std::io::Error),
    /// No such conversation.
    #[error("unknown conversation {0}")]
    UnknownConversation(ConversationId),
    /// The conversation already exists.
    #[error("conversation {0} already exists")]
    ConversationExists(ConversationId),
    /// No such original.
    #[error("unknown original {0}")]
    UnknownOriginal(OriginalId),
    /// No such delivery.
    #[error("unknown delivery {0}")]
    UnknownDelivery(DeliveryId),
    /// No such hold.
    #[error("unknown hold {0}")]
    UnknownHold(HoldId),
    /// The operation needs the conversation at rest.
    #[error("conversation {0} has a running turn")]
    Busy(ConversationId),
    /// No harness was selected; there is no default harness (F9).
    #[error("conversation {0} has no selected harness")]
    NoHarness(ConversationId),
    /// Only an uncertain original (or delivery) can be resolved.
    #[error("{0} is not uncertain")]
    NotUncertain(String),
    /// A conversation bundle could not be imported (M4 handover).
    #[error("import refused: {0}")]
    Import(String),
    /// A delivery receipt arrived in a state that cannot take it.
    #[error("delivery {0} cannot take this receipt in its current state")]
    DeliveryTransition(DeliveryId),
}
