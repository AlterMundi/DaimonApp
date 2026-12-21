//! The durable ingress journal's vocabulary.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ConversationKey, Engine};

/// The entry point an ingress item arrived through (§5 M4: every one of
/// them resolves the owner from the flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryPoint {
    /// A Telegram update (directly or through `TeleDaimon`'s owner socket).
    Telegram,
    /// The web client or the Gateway client API.
    Web,
    /// The Matrix host (foreground and inbox).
    Matrix,
    /// The mailbox (attention returns read from the inbox or mailbox).
    Mailbox,
    /// An agent-to-agent request.
    A2a,
    /// A session request from another conversation, or its return.
    SessionRequest,
    /// A controller call from a native session.
    Controller,
    /// A heartbeat producer.
    Heartbeat,
    /// An alert producer.
    Alert,
    /// An owner-socket command that targets one conversation.
    OwnerSocket,
}

impl EntryPoint {
    /// Every entry point.
    pub const ALL: [EntryPoint; 10] = [
        EntryPoint::Telegram,
        EntryPoint::Web,
        EntryPoint::Matrix,
        EntryPoint::Mailbox,
        EntryPoint::A2a,
        EntryPoint::SessionRequest,
        EntryPoint::Controller,
        EntryPoint::Heartbeat,
        EntryPoint::Alert,
        EntryPoint::OwnerSocket,
    ];

    /// The stored name (its serde name).
    pub fn as_str(self) -> &'static str {
        let names = [
            "telegram",
            "web",
            "matrix",
            "mailbox",
            "a2a",
            "session_request",
        ];
        [
            &names[..],
            &["controller", "heartbeat", "alert", "owner_socket"],
        ]
        .concat()[self as usize]
    }
}

/// What an ingress item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IngressKind {
    /// A human original (C4).
    Human,
    /// A return owed to the conversation: a consultation answer, a session
    /// request's result, a heartbeat or alert return.
    Return,
    /// A control: stop, resume, a goal control, a controller call.
    Control,
}

impl IngressKind {
    /// The stored name (its serde name).
    pub fn as_str(self) -> &'static str {
        ["human", "return", "control"][self as usize]
    }
}

/// One journaled ingress item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    /// Its position in the journal (strictly increasing, never reused).
    pub seq: u64,
    /// The conversation.
    pub conversation: ConversationKey,
    /// Where it arrived.
    pub entry: EntryPoint,
    /// What it is.
    pub kind: IngressKind,
    /// The transport's own identity of the item (a Telegram update id, a web
    /// client id): the same item is journaled once.
    pub dedup: String,
    /// The item as the entry point received it.
    pub payload: Value,
    /// When it was journaled (milliseconds since the epoch).
    pub at: u64,
}

impl JournalEntry {
    /// The key under which an engine accepts this item, so that taking it
    /// again after a crash never makes a second original.
    pub fn dedup_key(&self) -> String {
        format!("journal:{}", self.seq)
    }
}

/// Where an entry point hands an ingress item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "admission")]
pub enum Admission {
    /// The receiving engine owns the conversation, no handover is in
    /// progress and nothing is waiting in the journal: it accepts the item
    /// now, as it always did.
    Direct {
        /// The engine (always the receiving one).
        engine: Engine,
        /// This admission's id: the entry point releases exactly it once
        /// its handler is done ([`crate::FlagStore::release_direct`]).
        id: u64,
    },
    /// The item is in the journal. The owner takes it from there; during a
    /// handover nobody does until the conditional write names the owner.
    Journaled {
        /// Its position.
        seq: u64,
        /// It was already journaled under the same dedup key.
        duplicate: bool,
        /// The owner at the time of the admission.
        owner: Engine,
        /// A handover was in progress.
        handover: bool,
    },
}

/// An item for the conversation's owner, written only while `owner` owns it
/// with no handover in progress ([`crate::FlagStore::admit_owned`], #1826):
/// one the owner could not read is never left for another engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnedAdmission {
    /// The item is in the journal: written now, or found under its key
    /// (`duplicate`), whoever owns the conversation now.
    Journaled {
        /// Its position.
        seq: u64,
        /// It was already there under the same key.
        duplicate: bool,
    },
    /// A handover of the conversation is in progress: nothing was written;
    /// ask again once it ends.
    Handover,
    /// Another engine owns the conversation: nothing was written, and no
    /// item is there under the key.
    Owner(crate::Engine),
}
