//! # daimon-engine-flag
//!
//! The engine flag of core-spec §5 M4: one record per conversation names the
//! engine that owns it (the old engine or the new core) and its revision.
//! Every entry point of either engine resolves the owner here. A conversation
//! without a record belongs to the old engine at revision 0, so nothing
//! changes until it is moved; where the old engine is switched off
//! ([`FlagStore::old_engine_off`]) it belongs to nobody: it sleeps.
//!
//! It also holds the two other pieces of R2/R3 (§5.1, review B1):
//!
//! - **One durable ingress journal.** While a conversation is handed over,
//!   or while its owner is an engine that reads it from here, every ingress
//!   item (a human original, a return, a control) is appended to the journal
//!   instead of being given to an engine. An engine takes journal items only
//!   when it owns the conversation and no handover is in progress, by
//!   *claiming* them (its cursor moves in the same transaction), then accepts
//!   them idempotently under the dedup key [`JournalEntry::dedup_key`].
//! - **The handover.** Hold, rest, external-writer evidence, export, journal
//!   position, import, verify, then owner and revision changed by **one
//!   conditional write** that succeeds only if owner, revision and journal
//!   position are still the expected ones. A human stop before that write
//!   aborts the handover and leaves the conversation where it was; a crash at
//!   any point leaves exactly one owner, the one the record names.
//!
//! The crate depends on neither engine: both depend on it.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod acceptance;
mod aside;
mod away;
mod bot;
mod commands;
mod gateway;
mod given;
mod handover;
pub mod heard;
mod holds;
pub mod installed;
mod intent;
mod journal;
mod local_topics;
pub mod notice;
mod obligation;
mod outbox;
mod pauses;
// The `<daimon-result>` contract the core reads too (cross-check item 8):
// one source, compiled into both crates, so neither depends on the other.
#[path = "../../daimon-core/src/declaration/result.rs"]
mod result;
mod stop_phrase;
mod store;
pub mod transcriber;
mod typed;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use aside::READS_HEARD;
pub use away::PutAway;
pub use bot::BotBudget;
pub use commands::{COMMAND_WAIT_MS, ClosedCommand, CommandAdmission};
pub use gateway::{
    GatewayDelivery, GatewayFile, JournalOutcome, all_kept, gateway_files, keep_gateway_file,
    kept_files, let_go_gateway_file, read_gateway_file, read_kept_file, stage_gateway_file,
};
pub use given::{Gave, Given, Giving, Known, Way, identity};
pub use handover::{Handover, Step, StopOutcome, WriterEvidence};
pub use holds::{HoldRow, HoldSaid};
pub use intent::WithdrawalIntent;
pub use journal::{
    Admission, EntryPoint, IngressKind, JournalEntry, explicit_selector, typed_command, was_read,
};
pub use obligation::{
    Asked, EffectAdmission, OPENER, OVER_MATRIX, Obligation, ObligationEvent, OnHeard, Request,
    SWEPT, TakenConsultation, request_content,
};
pub use outbox::{OutItem, OutState};
pub use pauses::{Pause, PauseAnswer, PauseAsk, PauseCame, PauseState, writer_lock};
// The shared contract: `EventKind` is its `Disposition`, `declaration` its
// reader, `disposition` its rule (the old engine computes the rule's four
// inputs from its records), `declared_disposition` the rule applied to a
// declaration.
pub use result::{
    Declaration, Disposition as EventKind, disposition as declared_disposition,
    rule as disposition, split as declaration,
};
pub use stop_phrase::is_stop_order;
pub use store::{FlagStore, Held, canonical_key, explicit_key};
pub use typed::{
    Chosen, Is, OWN_COMMANDS, OfAll, Typed, called, control, for_a_harness, meant, of_all,
};

/// An engine that can own a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// The current Gateway engine.
    Old,
    /// The new core (daimon-core).
    New,
}

impl Engine {
    /// The stored name (its serde name).
    pub fn as_str(self) -> &'static str {
        ["old", "new"][self as usize]
    }

    /// The other engine.
    #[must_use]
    pub fn other(self) -> Engine {
        match self {
            Engine::Old => Engine::New,
            Engine::New => Engine::Old,
        }
    }

    /// Parses a stored or configured name.
    pub fn parse(s: &str) -> Result<Engine, FlagError> {
        named(s)
    }
}

/// A stored name of one of this crate's enums, by its serde name.
pub(crate) fn named<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, FlagError> {
    serde_json::from_value(serde_json::Value::from(s))
        .map_err(|_| FlagError::Corrupt(format!("unknown name {s}")))
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A conversation as both engines name it: the old engine's topic key
/// (`CHAT:THREAD`) is the new core's conversation id after a move, so one
/// key resolves on every entry point.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConversationKey(pub String);

impl ConversationKey {
    /// Wraps a key.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The key of an old-engine topic.
    pub fn topic(chat: i64, thread: i64) -> Self {
        Self(format!("{chat}:{thread}"))
    }

    /// The key as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ConversationKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What waits for a conversation of the new engine
/// ([`FlagStore::waiting`]): counts, never what it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waiting {
    /// The conversation.
    pub conversation: ConversationKey,
    /// The new engine owns it since it was created: it never moved.
    pub born_here: bool,
    /// Journal items its entry has not applied.
    pub items: u64,
    /// When the oldest came (milliseconds).
    pub since: u64,
    /// The name it is registered under.
    pub name: Option<String>,
}

/// Who owns a conversation now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    /// The owning engine. `None`: nobody's. It has no record and the old
    /// engine is switched off here, so it sleeps until it is moved.
    pub engine: Option<Engine>,
    /// Incremented by every committed flip.
    pub revision: u64,
    /// The journal position recorded by the last flip: the incoming engine
    /// took journal items after it, the outgoing engine never saw them.
    pub position: u64,
}

impl Owner {
    /// The owner of a conversation that was never moved, where the old engine
    /// runs.
    pub const DEFAULT: Owner = Owner {
        engine: Some(Engine::Old),
        revision: 0,
        position: 0,
    };

    /// The same where the old engine is switched off: nobody.
    pub const NOBODY: Owner = Owner {
        engine: None,
        ..Self::DEFAULT
    };

    /// The engine whose store holds the conversation: the old one's also while
    /// it sleeps. Never who runs it: that is [`Owner::engine`].
    #[must_use]
    pub fn kept_by(&self) -> Engine {
        self.engine.unwrap_or(Engine::Old)
    }
}

/// A typed error of the flag store (§7.3).
#[derive(Debug, thiserror::Error)]
pub enum FlagError {
    /// The store failed.
    #[error("flag store")]
    Store(#[from] rusqlite::Error),
    /// Who asks knows of another store than the one that is there.
    #[error("another flag store is there")]
    AnotherStore,
    /// A record could not be encoded or decoded.
    #[error("encoding")]
    Encoding(#[from] serde_json::Error),
    /// A stored value is not one this version writes.
    #[error("corrupt flag store: {0}")]
    Corrupt(String),
    /// A handover is already in progress for the conversation.
    #[error("conversation {0} already has a handover in progress")]
    HandoverInProgress(ConversationKey),
    /// The conversation is already owned by the requested engine.
    #[error("conversation {0} is already owned by {1}")]
    AlreadyOwned(ConversationKey, Engine),
    /// No such handover (finished, aborted by a stop, or expired).
    #[error("handover {0} is not in progress")]
    NoHandover(String),
    /// A handover step was taken out of order.
    #[error("handover {id}: step {wanted:?} needs {needs:?}, but it is at {at:?}")]
    OutOfOrder {
        /// The handover.
        id: String,
        /// The step asked for.
        wanted: Step,
        /// The step it needs first.
        needs: Step,
        /// Where the handover is.
        at: Step,
    },
    /// Its acceptance report does not speak for the conversation any more, or
    /// a word of it served another move: the owner did not change.
    #[error("{0} does not go to the new core: {1}")]
    Unaccepted(String, String),
    /// The conditional write found owner, revision or position changed.
    #[error("conversation {0}: owner, revision or journal position changed; nothing was written")]
    Conflict(ConversationKey),
    /// The external writer gave no evidence that it yielded: the
    /// conversation stays on its engine.
    #[error("conversation {0}: no evidence that the external writer yielded")]
    WriterNotYielded(ConversationKey),
    /// An obligation or event id already names other content.
    #[error("obligation {0}: another content under the same id")]
    ObligationConflict(String),
    /// A delivery handed to the Gateway under the same conversation and id
    /// carries other content (#1785): nothing was written.
    #[error("conversation {0}: delivery {1} was handed with other content")]
    DeliveryConflict(ConversationKey, String),
    /// A file of a Gateway delivery could not be staged or read whole.
    #[error("gateway file: {0}")]
    File(String),
    /// Verify was not clean: the conversation stays on its engine.
    #[error("conversation {0}: verify was not clean")]
    VerifyNotClean(ConversationKey),
    /// A direct admission granted before the handover is not confirmed yet.
    #[error("conversation {0}: a direct admission is not confirmed yet")]
    AdmissionsPending(ConversationKey),
    /// The outgoing engine reserved journal items it has not applied yet.
    #[error("conversation {0}: journal items reserved but not applied")]
    UnappliedJournal(ConversationKey),
    /// A stop of the conversation is still settling (an open withdrawal
    /// intent): its owner completes it first; retry the handover then.
    #[error("conversation {0}: a stop is still settling; retry once it is resolved")]
    StopSettling(ConversationKey),
    /// The engine does not own the conversation, or a handover is in
    /// progress: it may not take journal items.
    #[error("{1} does not own conversation {0} now")]
    NotOwner(ConversationKey, Engine),
    /// The entry that serves it is of a release that would take this as
    /// something else: nothing was written.
    #[error(
        "{0} is not served by a release that knows what is `{1}`, so nothing was written. Give it again once `daimon-release status` has it on one that does: a conversation crosses at its first rest, and one that is closed when somebody writes there"
    )]
    NotRead(ConversationKey, &'static str),
    /// It may come to a release that does not know what it is, or that is not
    /// known ([`installed`]): what, and why, in words.
    #[error("{0} is not taken yet, and nothing was written: {1}. Give it again once that is over")]
    NotYet(&'static str, String),
    /// Who holds a lock could not be read: it is not that nobody does.
    #[error("whether a conversation is served now is not known: {0}")]
    Locks(std::io::Error),
    /// A request made on something heard is open, by its words.
    #[error("{0} is open, and an earlier release would lose where it was heard")]
    OpenOnHeard(String),
}
