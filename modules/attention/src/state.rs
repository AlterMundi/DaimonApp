//! The module's state of one conversation: the body of its module record
//! (`Core::commit_module`), committed with any original it admits, so a
//! cursor, an item's episode and transition, the backlog and the pending
//! batch never disagree with what the core holds.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::Severity;

/// The schema of the body.
pub const SCHEMA: u32 = 2;
/// Batch outcomes kept for traceability (settled work only, without their
/// members: a bounded history).
pub const MAX_OUTCOMES: usize = 16;
/// Unreconciled batches kept, each with its whole membership: at this
/// bound no new batch is admitted (review #1855 §1); none is forgotten.
pub const MAX_UNRECONCILED: usize = 16;
/// Items tracked per source (closed ones are forgotten first; their keys
/// never repeat, the sequence is the record's).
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
    /// Batches whose work may have had effects without a review (an
    /// interruption, uncertain, reconciliation, unanswered): the slot is
    /// free, the membership kept and raised, never offered again; each is
    /// checked again at every step until its original is answered or
    /// resolved.
    #[serde(default)]
    pub unreconciled: Vec<Settled>,
    /// The last batch outcomes, newest last.
    #[serde(default)]
    pub outcomes: Vec<Settled>,
    /// Paused by the operator (no new batch; the sources are still read).
    #[serde(default)]
    pub paused: bool,
    /// The wake budget was spent at this instant (and still is).
    #[serde(default)]
    pub throttled_since: Option<u64>,
    /// The record's sequence: every occurrence key carries the next number,
    /// so no key repeats, whatever was pruned, removed or restored.
    #[serde(default)]
    pub next_seq: u64,
    /// The source the last batch began its round-robin with.
    #[serde(default)]
    pub drained_after: Option<String>,
    /// When the driver last ticked (committed).
    #[serde(default)]
    pub last_tick_at: u64,
    /// When a batch was last admitted.
    #[serde(default)]
    pub last_offer_at: Option<u64>,
    /// The obligation transfer this record began from (#1823 P3): what was
    /// imported, from which producer, hold and owner revision, and whether
    /// it was verified.
    #[serde(default)]
    pub transfer: Option<Transfer>,
    /// Wake charges the other engine spent in the current window, carried
    /// by the transfer (milliseconds): counted with the core's own, so a
    /// move never doubles the hour's budget.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_charges: Vec<u64>,
}

/// An imported inventory's receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    /// The engine whose producer is held.
    pub producer: String,
    /// Its hold generation.
    pub generation: u64,
    /// The source binding held.
    pub binding: String,
    /// The owner revision the import was made under.
    pub owner_revision: u64,
    /// `sha256:` of the inventory document as imported.
    pub digest: String,
    /// When it was imported.
    pub imported_at: u64,
    /// When `verify` found the record holding exactly the inventory.
    #[serde(default)]
    pub verified_at: Option<u64>,
    /// The configured sources it was imported for
    /// ([`crate::config::AttentionConfig::sources_digest`]): bound in the
    /// same commit as the import, so a receipt never authorizes another
    /// feed (review #1857 §1).
    #[serde(default)]
    pub sources_digest: String,
    /// The transfer was given back (a reverse move began): the receipt is
    /// retired and never authorizes again; the work it holds stays until a
    /// forward import retires it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_back: Option<GivenBack>,
}

impl Transfer {
    /// Whether this receipt authorizes attention for these sources now:
    /// verified, not given back, imported for exactly them.
    pub fn active(&self, sources_digest: &str) -> bool {
        self.verified_at.is_some()
            && self.given_back.is_none()
            && self.sources_digest == sources_digest
    }
}

/// A transfer given back (review #1857 §3, §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GivenBack {
    /// When.
    pub at: u64,
    /// The `sha256:` digest of the reverse inventory exported from it, once
    /// exported. A forward import that names this digest as the one it
    /// retires (the other engine imported and verified it, then handed the
    /// work forward again) replaces the work held here; nothing else does.
    #[serde(default)]
    pub exported: Option<String>,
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
    /// The last successful read was partial (truncated, invalid entries or
    /// over the bound): nothing was cleared by it.
    #[serde(default)]
    pub partial: Option<String>,
    /// A member of this source waits, and why: its staged evidence is not
    /// in the content store yet (never offered claiming what the harness
    /// cannot read; each step tries again, review #1855 r2 §4), or it does
    /// not fit a batch (§3).
    #[serde(default)]
    pub held: Option<String>,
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
    /// The fields (encoded pointers) seen holding a collection: a later
    /// read where such a field holds something else is partial, never a
    /// whole-field value clearing its members (review #1855 r2 §2).
    #[serde(default)]
    pub collections: std::collections::BTreeSet<String>,
    /// A Matrix inbox's cursor and per-message obligations (#1823 P4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<crate::inbox::InboxState>,
}

/// One item's state: its episode and transition numbers are durable, so a
/// key is never reused within an episode (design §10.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemState {
    /// Its scope.
    pub scope: String,
    /// Its id.
    pub id: String,
    /// The revision last seen (an imported item carries the revision the
    /// other engine last offered, so a change between the export and the
    /// first read is a transition, review #1857 §2).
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
    /// An open item changed: replaceable by a newer change of the same
    /// episode, when nothing of the item follows it in the backlog.
    Changed,
    /// An open item closed or went away in a complete read: latched.
    Cleared,
    /// An item still open after `remind_after_ms`.
    Reminder,
    /// A schedule slot (each distinct slot is kept; only the current one
    /// is ever produced, so downtime makes no burst).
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
    /// A replaceable occurrence's identity (item and episode): a newer one
    /// takes its place before the offer, when nothing of the item follows.
    #[serde(default)]
    pub replaces: Option<String>,
    /// The item it is about (`source\nscope\nid`), if any.
    #[serde(default)]
    pub item: Option<String>,
    /// Its severity.
    #[serde(default)]
    pub severity: Option<Severity>,
    /// What the conversation reads.
    pub text: String,
    /// When it was observed.
    pub observed_at: u64,
    /// Its whole evidence, staged by digest, when it does not fit inline
    /// (`sha256:…`, bytes): the file is kept while a committed reference
    /// names it and handed to the core with the batch.
    #[serde(default)]
    pub pinned: Option<(String, u64)>,
    /// The evidence observed with it, until the driver folds it into the
    /// text (and pins what does not fit): never stored.
    #[serde(skip)]
    pub evidence: Option<String>,
    /// The unreconciled batch the operator offered it again from (its
    /// batch says so; review #1855 r2 §5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<String>,
}

impl Occurrence {
    /// Its weight in a backlog share and in the record: its bytes as the
    /// record stores it (review #1855 r2 §1).
    pub fn bytes(&self) -> usize {
        serde_json::to_vec(self).map_or(usize::MAX, |b| b.len())
    }
}

/// A batch: its identity is its membership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    /// Digest of the member keys (unique: keys never repeat).
    pub id: String,
    /// The dedup key of its original.
    pub dedup: String,
    /// Its members, in order.
    pub members: Vec<Occurrence>,
    /// When it was admitted.
    pub admitted_at: u64,
}

/// What became of a batch (#1797's review semantics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    /// Answered: reviewed; its members are done.
    Reviewed,
    /// Interrupted (a Stop or a hold): #1797's "dropped". An interruption
    /// does not prove that no work ran (a tool may have), so its members are
    /// kept unreconciled, never offered again on that inference alone.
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
    /// Its member keys (empty in the bounded outcome history).
    pub members: Vec<String>,
    /// How many members it had.
    #[serde(default)]
    pub size: usize,
    /// The evidence files it references (staged digests).
    #[serde(default)]
    pub pins: Vec<String>,
    /// Its members whole (text, severity, source, item, pins), staged by
    /// digest when it was kept unreconciled: what an operator re-offer
    /// offers again (review #1855 r2 §5). None: not kept, and a re-offer is
    /// refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<(String, u64)>,
    /// What became of it.
    pub review: Review,
    /// The original's phase name.
    pub phase: String,
    /// When it was admitted.
    pub admitted_at: u64,
    /// When the module saw the outcome.
    pub settled_at: u64,
}
