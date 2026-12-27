//! # daimon-attention
//!
//! The attention module (core-spec §2.1 J6; classes F1, F2, F10): it offers
//! attention returns (a heartbeat on a schedule, alerts, inbox and mailbox
//! items) to a conversation as **module originals**, through the core's
//! public API only, and keeps none of them stuck.
//!
//! - Each return is an original authored by the module, on the internal
//!   surface, with a dedup key: a producer offering the same item again
//!   (after a restart, a retry) never queues it twice.
//! - Human originals go first: module originals are not first-class in the
//!   core's queue.
//! - A heartbeat is offered only when the conversation's previous heartbeat
//!   has settled, so heartbeats never pile up behind a stop or a slow turn
//!   (F1: no global epoch; F2: whatever harness serves the conversation).
//! - A proven fact is never relabeled: `retained_unsent` is retried by the
//!   core's delivery loop, not by the module (F10).
//! - The module's obligation, not a human's: an attention return left
//!   `uncertain` longer than `stuck_after_ms` is resolved `dismissed` by the
//!   module (never sent again), so the next heartbeat does not wait for it.
//!
//! The module keeps no state of its own: everything it needs is read back
//! from the core's observation view, so it survives any restart.

#![forbid(unsafe_code)]

use daimon_core::Core;
use daimon_core::engine::Incoming;
use daimon_core::ids::{ConversationId, OriginalId, Timestamp};
use daimon_core::model::{Audience, Author, InputKind, ResolveAction, ReturnAddress, Surface};
use daimon_core::observe::OriginalView;
use serde::{Deserialize, Serialize};

/// The kinds of attention return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The periodic heartbeat.
    Heartbeat,
    /// An operational alert for this conversation.
    Alert,
    /// An item from the being's inbox.
    Inbox,
    /// A mailbox message from another being.
    Mailbox,
}

impl Kind {
    /// The module author name.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Heartbeat => "heartbeat",
            Kind::Alert => "alert",
            Kind::Inbox => "inbox",
            Kind::Mailbox => "mailbox",
        }
    }
}

/// Configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Conversations that receive a heartbeat.
    #[serde(default)]
    pub heartbeat: Vec<String>,
    /// Heartbeat interval in milliseconds (0: no heartbeat).
    #[serde(default)]
    pub heartbeat_ms: u64,
    /// The heartbeat's text.
    #[serde(default = "default_text")]
    pub heartbeat_text: String,
    /// An attention return uncertain this long is dismissed by the module.
    #[serde(default = "default_stuck")]
    pub stuck_after_ms: u64,
}

fn default_text() -> String {
    "Heartbeat: look at your goal, your inbox and anything waiting.".into()
}

fn default_stuck() -> u64 {
    600_000
}

/// One return offered by a producer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Offer {
    /// The conversation.
    pub conversation: String,
    /// Its kind.
    pub kind: Kind,
    /// The producer's own key for the item (stable across retries).
    pub key: String,
    /// The text the session reads.
    pub text: String,
}

/// What one tick did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Tick {
    /// Heartbeats offered.
    pub heartbeats: Vec<OriginalId>,
    /// Stuck returns dismissed.
    pub dismissed: Vec<OriginalId>,
}

const PREFIX: &str = "attention:";
const DONE: [&str; 5] = [
    "settled",
    "resolved",
    "interrupted",
    "reconciliation",
    "unanswered",
];

fn ours(o: &OriginalView) -> bool {
    matches!(o.author, Author::Module { .. })
        && o.dedup.as_deref().is_some_and(|d| d.starts_with(PREFIX))
}

/// Offers one return. Offering the same producer key again returns the
/// original already queued for it.
pub fn offer(
    core: &mut Core,
    now: Timestamp,
    offer: &Offer,
) -> Result<OriginalId, daimon_core::CoreError> {
    let received = core.receive(
        now,
        Incoming {
            conversation: ConversationId::new(&offer.conversation),
            author: Author::Module {
                name: offer.kind.name().into(),
            },
            surface: Surface::Internal,
            kind: InputKind::Text,
            text: format!("[{}] {}", offer.kind.name(), offer.text),
            attachments: Vec::new(),
            return_address: ReturnAddress {
                surface: Surface::Internal,
                conversation: offer.conversation.clone(),
                message: None,
            },
            audience: Audience::Everyone,
            dedup: Some(format!("{PREFIX}{}:{}", offer.kind.name(), offer.key)),
            envelope: None,
            // Attention is routine (#1823, design §9.3): it never lifts a
            // goal's brake or ends a goal's wait.
            wake: daimon_core::model::WakeClass::Routine,
        },
    )?;
    Ok(received.original)
}

/// The module's periodic step: due heartbeats and stuck returns.
pub fn tick(
    core: &mut Core,
    now: Timestamp,
    config: &Config,
) -> Result<Tick, daimon_core::CoreError> {
    tick_where(core, now, config, &|_| true)
}

/// As [`tick`], writing only to conversations `allowed` names (an entry
/// with an engine flag: the conversations this engine may write now).
pub fn tick_where(
    core: &mut Core,
    now: Timestamp,
    config: &Config,
    allowed: &dyn Fn(&str) -> bool,
) -> Result<Tick, daimon_core::CoreError> {
    let mut out = Tick::default();
    let view = core.observe();
    for o in view
        .originals
        .iter()
        .filter(|o| ours(o) && o.outcome == "uncertain" && allowed(o.conversation.as_str()))
    {
        if now.0.saturating_sub(o.receipts.reception.0) >= config.stuck_after_ms {
            core.resolve(now, &o.id, ResolveAction::Dismissed)?;
            out.dismissed.push(o.id.clone());
        }
    }
    if config.heartbeat_ms == 0 {
        return Ok(out);
    }
    for conv in config.heartbeat.iter().filter(|c| allowed(c)) {
        let beats: Vec<&OriginalView> = view
            .originals
            .iter()
            .filter(|o| o.conversation.as_str() == conv && ours(o))
            .filter(|o| matches!(&o.author, Author::Module { name } if name == "heartbeat"))
            .collect();
        if beats.iter().any(|o| !DONE.contains(&o.outcome.as_str())) {
            continue; // the previous heartbeat has not settled: never pile up
        }
        let last = beats.iter().map(|o| o.receipts.reception.0).max();
        if last.is_some_and(|t| now.0 < t + config.heartbeat_ms) {
            continue;
        }
        let id = offer(
            core,
            now,
            &Offer {
                conversation: conv.clone(),
                kind: Kind::Heartbeat,
                key: now.0.to_string(),
                text: config.heartbeat_text.clone(),
            },
        )?;
        out.heartbeats.push(id);
    }
    Ok(out)
}
