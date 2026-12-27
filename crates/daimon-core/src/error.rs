//! Typed errors of the core (§7.3). Causes are kept in the chain.

use crate::ids::{ConsultationId, ConversationId, DeliveryId, HoldId, OriginalId};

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
    /// A stop of it is not confirmed: what it waits for.
    #[error("conversation {0} is still stopping: {1}")]
    StillStopping(ConversationId, String),
    /// No harness was selected; there is no default harness (F9).
    #[error("conversation {0} has no selected harness")]
    NoHarness(ConversationId),
    /// Only an uncertain original (or delivery) can be resolved.
    #[error("{0} is not uncertain")]
    NotUncertain(String),
    /// The resolution names another attempt of this uncertain delivery: it
    /// was settled and became uncertain again since someone looked.
    #[error("{0}: uncertain again since that revision was read; look again, nothing changed")]
    AnotherAttempt(DeliveryId),
    /// An operation an entry point asked for that the core does not know or
    /// refuses (an unknown control).
    #[error("refused: {0}")]
    Rejected(String),
    /// A topic creation that cannot take that step (#1778).
    #[error("topic creation {0} cannot take that step")]
    TopicTransition(crate::ids::TopicCreationId),
    /// The external writer gave no evidence that it yielded (M4 handover):
    /// the conversation stays on its engine.
    #[error("conversation {0}: no evidence that the external writer yielded")]
    NoWriterEvidence(ConversationId),
    /// A conversation bundle could not be imported (M4 handover).
    #[error("import refused: {0}")]
    Import(String),
    /// Two copies of a consultation disagree (requester, target, original,
    /// request or outcome): the import is refused before the owner changes.
    #[error("consultation {0}: the two copies disagree; import refused")]
    ConsultationConflict(ConsultationId),
    /// A delivery receipt arrived in a state that cannot take it.
    #[error("delivery {0} cannot take this receipt in its current state")]
    DeliveryTransition(DeliveryId),
    /// A module commit was refused (#1823): a stale expectation, a spent
    /// budget or an oversized record. Nothing was written.
    #[error("module commit refused: {0}")]
    ModuleRefused(crate::engine::ModuleRefusal),
}

impl CoreError {
    /// The core could not write the record (the store, an encoding, a file):
    /// nothing of the operation was kept, and the same record may land on a
    /// later try. Every other error is the core's answer to the operation
    /// itself (unknown, or not in a state that takes it), which a retry
    /// cannot change (see [`crate::report`]).
    pub fn unrecorded(&self) -> bool {
        matches!(self, Self::Store(_) | Self::Encoding(_) | Self::Io(_))
    }
}
