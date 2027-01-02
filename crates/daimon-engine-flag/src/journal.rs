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

    /// Where who sent it reads the answer: `telegram`, in the conversation
    /// itself, or `web:` and the conversation of the app they wrote in (empty:
    /// its general).
    #[must_use]
    pub fn address(&self) -> String {
        if self.entry == EntryPoint::Telegram {
            return "telegram".into();
        }
        let place = &self.payload["return"]["conversation"];
        format!("web:{}", place.as_str().unwrap_or_default())
    }

    /// Whether it is a Stop of a person, as the engine that owns the
    /// conversation applies it: the one rule for whoever reads the journal. A
    /// `/stop` or `/interrupt` with arguments is a command, which is answered
    /// and stops nothing.
    #[must_use]
    pub fn is_stop(&self) -> bool {
        let p = &self.payload;
        let bare = |name: &str, args: &str| {
            matches!(name.to_lowercase().as_str(), "/stop" | "/interrupt") && args.trim().is_empty()
        };
        match (self.entry, self.kind) {
            // Only what the Gateway recognized, and never in what a person
            // forwards, which is quoted.
            (EntryPoint::Telegram, _) => {
                let c = &p["x_control"];
                let other = p["callback_query"].is_object()
                    || p["forwarded_origin"].is_object()
                    || p["message"]["forum_topic_edited"].is_object();
                !other
                    && match c["command"].as_str() {
                        Some(name) => bare(name, c["args"].as_str().unwrap_or_default()),
                        None => c["stop_phrase"] == true,
                    }
            }
            (_, IngressKind::Control) => p["op"] == "stop",
            // Typed in the app, and journaled as a message by an older Gateway.
            (EntryPoint::Web, IngressKind::Human) => {
                !self.was_read()
                    && p["files"].as_array().is_none_or(Vec::is_empty)
                    && p["voice"] != true
                    && p["text"]
                        .as_str()
                        .and_then(typed_command)
                        .is_some_and(|(name, args)| bare(&name, args))
            }
            _ => false,
        }
    }

    /// Whether a door read what the person typed, and wrote it as what it is
    /// ([`crate::Is`]): nobody looks for an order in its words again.
    #[must_use]
    pub fn was_read(&self) -> bool {
        was_read(&self.payload)
    }
}

/// [`JournalEntry::was_read`], of what the item says.
#[must_use]
pub fn was_read(payload: &serde_json::Value) -> bool {
    payload["door"].is_object()
}

/// A text typed in the app read as the Gateway reads every command
/// (`normalize_command`): its name in any case, without the bot it may name,
/// its arguments trimmed. The path of a file (`/a/b.txt`) begins like one and is
/// none: no command has another `/` in its name.
#[must_use]
pub fn typed_command(text: &str) -> Option<(String, &str)> {
    let text = text.trim();
    let (name, args) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let name = name.strip_prefix('/')?.trim_start_matches('/');
    if name.contains('/') {
        return None;
    }
    let name = name.split_once('@').map_or(name, |(name, _)| name);
    Some((format!("/{}", name.to_lowercase()), args.trim()))
}

/// A selector is deliberate only at the beginning of the human's message.
/// Quoted text, code blocks and incidental mentions remain ordinary content.
#[must_use]
pub fn explicit_selector(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let selected = text
        .strip_prefix("/self#")
        .or_else(|| text.strip_prefix('#'))?;
    let end = selected.find(char::is_whitespace).unwrap_or(selected.len());
    let selector = &selected[..end];
    if selector.is_empty()
        || selector
            .chars()
            .any(|c| matches!(c, '#' | '`' | '"' | '\'' | '<' | '>'))
    {
        return None;
    }
    Some((selector, selected[end..].trim_start()))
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
        /// The owner at the time of the admission ([`crate::Owner::engine`]).
        owner: Option<Engine>,
        /// A handover was in progress.
        handover: bool,
    },
}
