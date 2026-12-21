//! The module's state of one conversation: the body of its module record
//! (`Core::commit_module`), committed with any original it admits, so a
//! cursor, an item's episode and transition, the backlog and the pending
//! batch never disagree with what the core holds.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::Severity;

/// The schema of the body.
pub const SCHEMA: u32 = 1;
/// Batch outcomes kept for traceability.
pub const MAX_OUTCOMES: usize = 16;
/// Unreconciled batches kept (older ones are counted).
pub const MAX_UNRECONCILED: usize = 32;
/// Items tracked per source (closed ones are forgotten first).
pub const MAX_TRACKED: usize = 256;

/// The module record body.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Body {
    /// Its schema.
    pub schema: u32,
    /// Per source.
    #[serde(default)]
    pub sources: BTreeMap<String, SourceState>,
    /// Occurrences retained and not yet offered, in order.
    #[serde(default)]
    pub backlog: Vec<Occurrence>,
    /// The batch admitted and not yet settled: at most one.
    #[serde(default)]
    pub pending: Option<Batch>,
    /// Batches whose work may have had effects without a review
    /// (uncertain, reconciliation, unanswered): kept, raised, never offered
    /// again.
    #[serde(default)]
    pub unreconciled: Vec<Settled>,
    /// Unreconciled batches forgotten past the bound.
    #[serde(default)]
    pub unreconciled_dropped: u64,
    /// The last batch outcomes, newest last.
    #[serde(default)]
    pub outcomes: Vec<Settled>,
    /// Paused by the operator (no new batch; the sources are still read).
    #[serde(default)]
    pub paused: bool,
    /// The wake budget was spent at this instant (and still is).
    #[serde(default)]
    pub throttled_since: Option<u64>,
    /// A batch a Stop dropped, offered again: its id and next admission
    /// number.
    #[serde(default)]
    pub redrive: Option<(String, u32)>,
    /// The source the last batch began its round-robin with.
    #[serde(default)]
    pub drained_after: Option<String>,
    /// When the driver last ticked (committed).
    #[serde(default)]
    pub last_tick_at: u64,
    /// When a batch was last admitted.
    #[serde(default)]
    pub last_offer_at: Option<u64>,
}

impl Body {
    /// An empty body of this schema.
    pub fn new() -> Self {
        Self {
            schema: SCHEMA,
            ..Self::default()
        }
    }
}

/// How a source is doing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceHealth {
    /// The last read, successful or not.
    pub last_check_at: Option<u64>,
    /// The last successful read.
    pub last_success_at: Option<u64>,
    /// Failed reads in a row.
    pub failures: u32,
    /// Why the last read failed.
    pub reason: Option<String>,
    /// The first failure of the current run of failures.
    pub failing_since: Option<u64>,
}

/// Occurrences a full backlog share could not retain (design §10.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// How many.
    pub count: u64,
    /// The first one's instant.
    pub from: u64,
    /// The last one's instant.
    pub to: u64,
}

/// One source's state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceState {
    /// Its items by `scope\nid`.
    #[serde(default)]
    pub items: BTreeMap<String, ItemState>,
    /// Its health.
    #[serde(default)]
    pub health: SourceHealth,
    /// The last schedule slot offered (or seeded).
    #[serde(default)]
    pub last_slot: Option<u64>,
    /// Occurrences lost to a full share, not yet signalled.
    #[serde(default)]
    pub gap: Option<Gap>,
    /// The backlog share was full at the last observation.
    #[serde(default)]
    pub backlog_full: bool,
}

/// One item's state: its episode and transition numbers are durable, so a
/// key is never reused within an episode (design §10.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemState {
    /// Its scope.
    pub scope: String,
    /// Its id.
    pub id: String,
    /// The revision last seen.
    pub revision: String,
    /// Open now.
    pub open: bool,
    /// Its episode: increments on each open transition.
    pub episode: u32,
    /// Its transition within the episode.
    pub transition: u32,
    /// Its severity.
    pub severity: Option<Severity>,
    /// When the current episode opened.
    pub opened_at: u64,
    /// When it was last seen.
    pub seen_at: u64,
    /// Reminders offered in this episode.
    #[serde(default)]
    pub reminders: u64,
}

/// What kind of occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OccurrenceKind {
    /// An item opened (a state entry): latched.
    Opened,
    /// An open item changed: replaceable by a newer change before its offer.
    Changed,
    /// An open item closed or went away in a complete read: latched.
    Cleared,
    /// An item still open after `remind_after_ms`.
    Reminder,
    /// A schedule slot: replaceable by a newer slot (no catch-up burst).
    Slot,
    /// Occurrences lost to a full backlog share.
    Gap,
}

/// An occurrence retained for an offer (design §9.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    /// Its key, unique for ever: the dedup identity of what it says.
    pub key: String,
    /// Its source.
    pub source: String,
    /// What kind.
    pub kind: OccurrenceKind,
    /// A replaceable occurrence's identity: a newer one of the same
    /// identity takes its place before the offer.
    #[serde(default)]
    pub replaces: Option<String>,
    /// Its severity.
    #[serde(default)]
    pub severity: Option<Severity>,
    /// What the conversation reads.
    pub text: String,
    /// When it was observed.
    pub observed_at: u64,
    /// Its full evidence pinned in the core's content store, when the text
    /// had to be cut (`sha256:…`, bytes).
    #[serde(default)]
    pub pinned: Option<(String, u64)>,
    /// The evidence observed with it, until the driver folds it into the
    /// text (and pins what does not fit): never stored.
    #[serde(skip)]
    pub evidence: Option<String>,
}

impl Occurrence {
    /// Its weight in a backlog share.
    pub fn bytes(&self) -> usize {
        self.text.len() + self.key.len()
    }
}

/// A batch: its identity is its membership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    /// Digest of the member keys.
    pub id: String,
    /// The dedup key of its original (the id and an admission number: a
    /// batch a Stop dropped is admitted again under the next number).
    pub dedup: String,
    /// Its members, in order.
    pub members: Vec<Occurrence>,
    /// When it was admitted.
    pub admitted_at: u64,
    /// Its admission number.
    pub admission: u32,
}

/// What became of a batch (#1797's review semantics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    /// Answered: reviewed; its members are done.
    Reviewed,
    /// A Stop or hold interrupted it before any result: its members are
    /// offered again.
    Dropped,
    /// It may have had effects but nothing proves a review: kept as
    /// unreconciled, never offered again.
    Unreviewed,
    /// A human resolved its original explicitly.
    Resolved,
}

/// A batch's outcome as kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settled {
    /// The batch.
    pub batch: String,
    /// Its original's dedup key.
    pub dedup: String,
    /// Its member keys.
    pub members: Vec<String>,
    /// What became of it.
    pub review: Review,
    /// The original's phase name.
    pub phase: String,
    /// When it was admitted.
    pub admitted_at: u64,
    /// When the module saw the outcome.
    pub settled_at: u64,
}
