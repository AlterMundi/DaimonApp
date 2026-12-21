//! # daimon-attention
//!
//! The attention module (core-spec §2.1 J6; classes F1, F2, F10; #1823,
//! design §5): it offers attention (a heartbeat on a schedule, report
//! changes, alerts, inbox and mailbox items) to a conversation as **module
//! originals**, through the core's public API only.
//!
//! - Configured sources are read model-free ([`source`]); a gate turns
//!   their observations into occurrences whose keys never collide with an
//!   earlier one ([`gate`]); occurrences wait in a bounded backlog and are
//!   drained fairly into batches of at most four items and 16 KiB inline,
//!   one pending batch per conversation ([`driver`]).
//! - All of it lives in the conversation's module record, committed with
//!   the batch original and its wake-budget charge in one conditional
//!   `Core::commit_module`: a cursor, an episode or a backlog never
//!   disagrees with what the core admitted, across restarts and handovers.
//! - Human originals go first: module originals are not first-class in the
//!   core's queue. Attention is routine: it never lifts a goal's brake or
//!   ends a goal's wait.
//! - A proven fact is never relabeled: `retained_unsent` is retried by the
//!   core's delivery loop, not by the module (F10).
//! - An attention original whose outcome is lost (uncertain) is never
//!   resent and never dismissed by age (design §9.1): it frees its slot, is
//!   kept as unreconciled and raised in health ([`health`]).
//!
//! [`offer`] is the direct producer path of the test entry (a web or
//! journaled offer), outside the record: one original per producer key.

#![forbid(unsafe_code)]

pub mod config;
pub mod driver;
pub mod gate;
pub mod health;
mod schedule;
pub mod source;
pub mod state;
pub mod transfer;

use daimon_core::Core;
use daimon_core::engine::Incoming;
use daimon_core::ids::{ConversationId, OriginalId, Timestamp};
use daimon_core::model::{Audience, Author, InputKind, ReturnAddress, Surface};
use serde::{Deserialize, Serialize};

pub use config::{AttentionConfig, SourceConfig, SourceKind};

const PREFIX: &str = gate::PREFIX;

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

/// The legacy configuration of the test entry (J6): a plain heartbeat for
/// some conversations. Each maps to an [`AttentionConfig`] with one interval
/// schedule source, run by the shared driver.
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
    /// Admitted attention older than this is raised in health (never
    /// dismissed: design §9.1).
    #[serde(default = "default_stuck")]
    pub stuck_after_ms: u64,
}

fn default_text() -> String {
    "Heartbeat: look at your goal, your inbox and anything waiting.".into()
}

fn default_stuck() -> u64 {
    600_000
}

impl Config {
    /// The module configuration of each heartbeat conversation. The wake
    /// budget keeps the legacy cadence (at least 12 an hour, at most 1024).
    pub fn attention(&self) -> Vec<AttentionConfig> {
        if self.heartbeat_ms == 0 {
            return Vec::new();
        }
        let per_hour = (driver::WAKE_WINDOW_MS / self.heartbeat_ms).clamp(12, 1024) as u32;
        self.heartbeat
            .iter()
            .map(|conversation| AttentionConfig {
                conversation: conversation.clone(),
                interval_ms: self.heartbeat_ms.min(30_000),
                stuck_after_ms: self.stuck_after_ms,
                offer_within_ms: None,
                source_failing_after_ms: None,
                max_wakes_per_hour: per_hour,
                batch: config::BatchLimits::default(),
                backlog: config::BacklogLimits::default(),
                provenance: None,
                transfer_required: false,
                sources: vec![SourceConfig {
                    id: "heartbeat".into(),
                    kind: SourceKind::Schedule {
                        every_ms: Some(self.heartbeat_ms),
                        utc_slots: Vec::new(),
                        text: self.heartbeat_text.clone(),
                    },
                    min_severity: None,
                    remind_after_ms: None,
                    every_crossing: false,
                    instructions_version: None,
                    instructions_bytes: None,
                }],
            })
            .collect()
    }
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
