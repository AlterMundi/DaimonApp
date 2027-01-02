//! # daimon-engine-flag
//!
//! What the Gateway and the entries of the conversations share (core-spec
//! §5 M4): one record per conversation names who serves it, an entry of the
//! new core or the Gateway. Every entry point resolves the owner here. A
//! conversation without a record is nobody's: what comes for it waits.
//!
//! Its journal takes every ingress item (a human original, a return, a
//! control) that arrives where its conversation is not served: the entry that
//! serves it *claims* it (its cursor moves in the same transaction) and accepts
//! it idempotently under the dedup key [`JournalEntry::dedup_key`].
//!
//! The crate depends on neither of them: both depend on it.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod acceptance;
mod aside;
mod away;
mod bot;
mod commands;
mod gateway;
mod given;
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
pub use holds::{HoldRow, HoldSaid};
pub use intent::WithdrawalIntent;
pub use journal::{
    Admission, EntryPoint, IngressKind, JournalEntry, explicit_selector, typed_command, was_read,
};
pub use obligation::{
    Asked, EffectAdmission, OPENER, OVER_MATRIX, Obligation, ObligationEvent, OnHeard, Request,
    TakenConsultation, request_content,
};
pub use outbox::{OutItem, OutState};
pub use pauses::{Pause, PauseAnswer, PauseAsk, PauseCame, PauseState, writer_lock};
// The shared contract: `EventKind` is its `Disposition`, `declaration` its
// reader, `disposition` its rule (the Gateway computes the rule's four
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
    /// The Gateway, and its store: who takes what comes. In the stores it is `old`.
    #[serde(rename = "old")]
    Gateway,
    /// The new core (daimon-core).
    New,
}

impl Engine {
    /// The stored name (its serde name).
    pub fn as_str(self) -> &'static str {
        ["old", "new"][self as usize]
    }

    /// The Gateway.
    #[must_use]
    pub fn other(self) -> Engine {
        match self {
            Engine::Gateway => Engine::New,
            Engine::New => Engine::Gateway,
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

/// A conversation as the Gateway and the entry name it: the Gateway's topic key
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

    /// The key of a topic of the Gateway.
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

/// What waits for a conversation of the core
/// ([`FlagStore::waiting`]): counts, never what it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waiting {
    /// The conversation.
    pub conversation: ConversationKey,
    /// The new core owns it since it was created: it never moved.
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
    /// The owning engine. `None`: nobody's. It has no record.
    pub engine: Option<Engine>,
    /// Incremented by every committed flip.
    pub revision: u64,
    /// The journal position recorded by the last flip: the incoming engine
    /// took journal items after it, the outgoing engine never saw them.
    pub position: u64,
}

impl Owner {
    /// Nobody's: it has no record.
    pub const NOBODY: Owner = Owner {
        engine: None,
        revision: 0,
        position: 0,
    };

    /// Whose work in the ledger the conversation is: its entry's, or the
    /// Gateway's for every other. Never who runs it: that is [`Owner::engine`].
    #[must_use]
    pub fn kept_by(&self) -> Engine {
        self.engine.unwrap_or(Engine::Gateway)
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
    /// Its acceptance report does not speak for it: nothing was written.
    #[error("{0} is not the new core's: {1}")]
    Unaccepted(String, String),
    /// Something of the conversation is recorded already, or it is not the
    /// asker's.
    #[error("conversation {0}: it has another owner or a record; nothing was written")]
    Conflict(ConversationKey),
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
