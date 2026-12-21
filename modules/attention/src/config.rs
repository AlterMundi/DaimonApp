//! The attention configuration of one conversation (design §5.6): its
//! sources, batch and backlog bounds and wake budget, validated at load.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// How serious an item is. Unknown words read as no severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Information only.
    Info,
    /// Worth a look.
    Notice,
    /// A problem.
    Warning,
    /// A serious problem.
    Critical,
}

impl Severity {
    /// Reads a producer's word (`error` and `high` read as critical).
    pub fn parse(word: &str) -> Option<Self> {
        match word.to_ascii_lowercase().as_str() {
            "info" | "information" | "low" | "ok" => Some(Self::Info),
            "notice" | "medium" => Some(Self::Notice),
            "warning" | "warn" => Some(Self::Warning),
            "critical" | "error" | "high" | "fatal" => Some(Self::Critical),
            _ => None,
        }
    }
}

/// What a report file contributes (design §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    /// The selected fields, whole: one item.
    #[default]
    Whole,
    /// A selected field holding incidents is one item per incident, by its
    /// actionable identity (the #1514 rule); any other field is one item.
    IncidentSet,
    /// A `daimon.attention-report/v1` document: its `items`.
    AttentionReport,
}

/// The kind of a source and what it reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceKind {
    /// A level-triggered document a host producer rewrites.
    ReportFile {
        /// Absolute path of the document.
        path: PathBuf,
        /// JSON pointers of the significant fields.
        pointers: Vec<String>,
        /// How the fields become items.
        #[serde(default)]
        projection: Projection,
    },
    /// The clock: one occurrence per slot, never a catch-up burst.
    Schedule {
        /// A slot every this many milliseconds.
        #[serde(default)]
        every_ms: Option<u64>,
        /// Or slots at these UTC times of day (`HH:MM`).
        #[serde(default)]
        utc_slots: Vec<String>,
        /// What the conversation reads at each slot.
        text: String,
    },
    /// The being's Matrix inbox (#1823 P4): one owner-selected channel read
    /// page by page through the configured `matrix_operator` command
    /// (`--inbox`, `daimon.matrix-inbox-page/v1`), from the cursor committed
    /// with what was retained. Replayable: nothing is lost to backpressure.
    MatrixInbox {
        /// The host command (absolute program path, then its arguments);
        /// the entry appends `--inbox`, `--respond` or `--response-status`.
        command: Vec<String>,
        /// The answering owner: the body whose inbox is read.
        owner: InboxOwner,
        /// The channel.
        channel_id: String,
        /// Each host call's deadline, in milliseconds.
        #[serde(default = "host_timeout")]
        timeout_ms: u64,
        /// Message ids never offered (the old engine's exclusions).
        #[serde(default)]
        exclude: Vec<String>,
    },
}

/// A Matrix body: the inbox owner, an author.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxOwner {
    /// `dm:being:v1:…`.
    pub being_ref: String,
    /// The embodiment.
    pub embodiment_id: String,
}

fn host_timeout() -> u64 {
    10_000
}

/// One source of a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceConfig {
    /// Its id, stable: it names the source in keys and cursors.
    pub id: String,
    /// What it reads.
    #[serde(flatten)]
    pub kind: SourceKind,
    /// Items below this severity are not offered (none: all are).
    #[serde(default)]
    pub min_severity: Option<Severity>,
    /// An item still open is offered again after this long (none: never).
    #[serde(default)]
    pub remind_after_ms: Option<u64>,
    /// The source promises every crossing (allowed only for replayable
    /// input, design §10.2).
    #[serde(default)]
    pub every_crossing: bool,
    /// The version of its instructions (a digest), pinned in every batch.
    #[serde(default)]
    pub instructions_version: Option<String>,
    /// The size of its instructions file when the host keeps its exact
    /// bytes in the content store under `instructions_version` (a
    /// `sha256:` digest): every batch of the source then attaches them, so
    /// the receiving turn reads the instructions themselves, not only their
    /// version (review #1857 §5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions_bytes: Option<u64>,
}

/// Bounds of one batch (design §9.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchLimits {
    /// Members of one batch.
    #[serde(default = "four")]
    pub max_items: usize,
    /// Inline text of one batch, in bytes.
    #[serde(default = "inline")]
    pub max_inline_bytes: usize,
}

impl Default for BatchLimits {
    fn default() -> Self {
        Self {
            max_items: four(),
            max_inline_bytes: inline(),
        }
    }
}

/// Bounds of each source's share of the backlog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklogLimits {
    /// Occurrences per source.
    #[serde(default = "backlog_items")]
    pub max_items: usize,
    /// Bytes of text per source.
    #[serde(default = "backlog_bytes")]
    pub max_bytes: usize,
}

impl Default for BacklogLimits {
    fn default() -> Self {
        Self {
            max_items: backlog_items(),
            max_bytes: backlog_bytes(),
        }
    }
}

fn four() -> usize {
    4
}
fn inline() -> usize {
    MAX_INLINE_BYTES
}
fn backlog_items() -> usize {
    32
}
fn backlog_bytes() -> usize {
    32 * 1024
}
fn interval() -> u64 {
    30_000
}
fn stuck() -> u64 {
    3_600_000
}
fn wakes() -> u32 {
    12
}

/// The largest inline text of one batch.
pub const MAX_INLINE_BYTES: usize = 16 * 1024;
/// The most sources of one conversation.
pub const MAX_SOURCES: usize = 16;
/// The most members of one batch.
pub const MAX_BATCH_ITEMS: usize = 8;
/// What the module record may hold, under the core's 256 KiB limit with
/// room to spare: the state of every source, the backlog, the pending
/// batch, the unreconciled batches and the outcome history together.
pub const RECORD_BUDGET: usize = 240 * 1024;
/// The longest occurrence key (source, sequence, item parts, numbers).
pub const KEY_MAX: usize = 512;
/// Per occurrence: its JSON framing beyond key and text.
const OCCURRENCE_FRAME: usize = 400;
/// The version of an instructions file: the digest of its bytes, pinned in
/// every batch of its source (design §5.6).
pub fn instructions_version(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

/// The longest instruction version (a digest such as `sha256:<64 hex>`).
pub const VERSION_MAX: usize = 96;

/// The most bytes of a batch's framing beyond its provenance, measured from
/// what `driver::batch_original` writes (review #1855 r2 §3): the header and
/// its notice (up to 192), per source its name in the list and its
/// instructions line (up to 256 with a source id of at most 64 and a
/// version of at most [`VERSION_MAX`]), a line per re-offered batch and the
/// number before each member. The assembled prompt is also measured before
/// admission; this bound only guarantees that every member fits its share.
pub fn header_max(sources: usize) -> usize {
    192 + 256 * sources + 80 * MAX_BATCH_ITEMS + 8 * MAX_BATCH_ITEMS
}

/// Whether `v` is an instruction version this module can pin: a short
/// digest-like token (`[A-Za-z0-9:._-]`, at most [`VERSION_MAX`] bytes).
pub fn version_ok(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= VERSION_MAX
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'_' | b'-'))
}

/// The attention configuration of one conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionConfig {
    /// The conversation.
    pub conversation: String,
    /// How often the sources are read.
    #[serde(default = "interval")]
    pub interval_ms: u64,
    /// Admitted attention work older than this without settling is raised
    /// in health (never dismissed).
    #[serde(default = "stuck")]
    pub stuck_after_ms: u64,
    /// New batches per rolling hour (the wake budget).
    #[serde(default = "wakes")]
    pub max_wakes_per_hour: u32,
    /// Bounds of one batch.
    #[serde(default)]
    pub batch: BatchLimits,
    /// Bounds of each source's backlog share.
    #[serde(default)]
    pub backlog: BacklogLimits,
    /// The sources.
    #[serde(default)]
    pub sources: Vec<SourceConfig>,
    /// Who authorized this standing attention, carried in every batch as
    /// its provenance (design §5.6: attention is never self-authorized).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
    /// Every commit needs the record's active transfer receipt (#1823 P3,
    /// review #1857 §4): verified, not given back, for exactly these
    /// sources. Checked inside each step and control against the record it
    /// commits on, so a receipt cleared or changed since is never written
    /// past. The production entry sets it; a host without a transfer does
    /// not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transfer_required: bool,
}

impl AttentionConfig {
    /// Refuses a configuration the module cannot honour.
    pub fn validate(&self) -> Result<(), String> {
        if self.conversation.is_empty() {
            return Err("attention needs its conversation".into());
        }
        if self.interval_ms == 0 {
            return Err("interval_ms must be at least 1".into());
        }
        if !(1..=1024).contains(&self.max_wakes_per_hour) {
            return Err("max_wakes_per_hour must be 1 to 1024".into());
        }
        if !(1..=MAX_BATCH_ITEMS).contains(&self.batch.max_items) {
            return Err(format!("batch.max_items must be 1 to {MAX_BATCH_ITEMS}"));
        }
        if self.batch.max_inline_bytes > MAX_INLINE_BYTES {
            return Err(format!(
                "batch.max_inline_bytes must be at most {MAX_INLINE_BYTES}"
            ));
        }
        if self.backlog.max_items == 0
            || self.backlog.max_items > 128
            || !(1024..=64 * 1024).contains(&self.backlog.max_bytes)
        {
            return Err(
                "backlog.max_items must be 1 to 128 and backlog.max_bytes 1 KiB to 64 KiB".into(),
            );
        }
        if self.sources.len() > MAX_SOURCES {
            return Err(format!("at most {MAX_SOURCES} sources"));
        }
        if self.provenance.as_ref().is_some_and(|p| p.len() > 512) {
            return Err("the provenance is over 512 bytes".into());
        }
        if self.share() < 1024 {
            return Err(format!(
                "batch.max_inline_bytes leaves under 1 KiB per member after the batch's framing ({} bytes)",
                self.framing()
            ));
        }
        if self.source_budget() < 4096 {
            return Err(format!(
                "the bounds leave under 4 KiB of the {RECORD_BUDGET}-byte record for each source's state"
            ));
        }
        let mut ids = std::collections::BTreeSet::new();
        for s in &self.sources {
            let valid = !s.id.is_empty()
                && s.id.len() <= 64
                && s.id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if !valid || !ids.insert(&s.id) {
                return Err(format!("source id {:?} is invalid or repeated", s.id));
            }
            if s.instructions_version
                .as_deref()
                .is_some_and(|v| !version_ok(v))
            {
                return Err(format!(
                    "source {}: instructions_version must be a digest-like token of at most {VERSION_MAX} bytes",
                    s.id
                ));
            }
            if s.instructions_bytes.is_some()
                && !s.instructions_version.as_deref().is_some_and(|v| {
                    v.strip_prefix("sha256:")
                        .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                })
            {
                return Err(format!(
                    "source {}: attached instructions need a sha256 instructions_version",
                    s.id
                ));
            }
            if s.min_severity.is_some()
                && matches!(
                    s.kind,
                    SourceKind::Schedule { .. }
                        | SourceKind::MatrixInbox { .. }
                        | SourceKind::ReportFile {
                            projection: Projection::Whole,
                            ..
                        }
                )
            {
                return Err(format!(
                    "source {}: min_severity filters only incidents or report items",
                    s.id
                ));
            }
            if s.remind_after_ms.is_some()
                && matches!(
                    s.kind,
                    SourceKind::Schedule { .. } | SourceKind::MatrixInbox { .. }
                )
            {
                return Err(format!(
                    "source {}: a schedule or an inbox has no open items to remind",
                    s.id
                ));
            }
            if s.remind_after_ms == Some(0) {
                return Err(format!(
                    "source {}: remind_after_ms must be at least 1",
                    s.id
                ));
            }
            match &s.kind {
                SourceKind::ReportFile { path, pointers, .. } => {
                    if s.every_crossing {
                        // A mutable report cannot replay a crossing once a
                        // full backlog drains (design §10.2).
                        return Err(format!(
                            "source {}: a report file cannot promise every crossing",
                            s.id
                        ));
                    }
                    if !path.is_absolute() {
                        return Err(format!("source {}: the path must be absolute", s.id));
                    }
                    if pointers.is_empty()
                        || pointers.len() > 16
                        || pointers
                            .iter()
                            .any(|p| !p.starts_with('/') || p.len() > 256)
                    {
                        return Err(format!(
                            "source {}: one to sixteen JSON pointers, each from /",
                            s.id
                        ));
                    }
                }
                SourceKind::MatrixInbox {
                    command,
                    owner,
                    channel_id,
                    timeout_ms,
                    exclude,
                } => {
                    crate::inbox::validate(
                        &s.id,
                        command,
                        owner,
                        channel_id,
                        *timeout_ms,
                        exclude,
                    )?;
                }
                SourceKind::Schedule {
                    every_ms,
                    utc_slots,
                    text,
                } => {
                    if s.every_crossing {
                        return Err(format!(
                            "source {}: a schedule has no crossings to promise",
                            s.id
                        ));
                    }
                    match (every_ms, utc_slots.is_empty()) {
                        (Some(ms), true) if *ms > 0 => {}
                        (None, false) => {
                            for slot in utc_slots {
                                crate::schedule::slot_minutes(slot).ok_or_else(|| {
                                    format!("source {}: slot {slot:?} is not HH:MM", s.id)
                                })?;
                            }
                        }
                        _ => {
                            return Err(format!(
                                "source {}: a schedule needs every_ms or utc_slots, not both",
                                s.id
                            ));
                        }
                    }
                    if text.trim().is_empty() || text.len() + 160 > self.share() {
                        return Err(format!(
                            "source {}: the text must be 1 to {} bytes (its share of a batch)",
                            s.id,
                            self.share().saturating_sub(160)
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// The digest of the sources a transfer receipt is bound to (review
    /// #1857 §1): a receipt verified for other sources authorizes nothing.
    pub fn sources_digest(&self) -> String {
        let canonical = serde_json::to_vec(&self.sources).unwrap_or_default();
        format!("sha256:{:x}", Sha256::digest(canonical))
    }

    /// The digest every commit binds (a changed configuration refuses a
    /// poll that read the old one).
    pub fn digest(&self) -> String {
        let canonical = serde_json::to_vec(self).unwrap_or_default();
        format!("sha256:{:x}", Sha256::digest(canonical))
    }

    /// The bytes each source's state may take in the record, after the
    /// backlog, the pending and unreconciled batches, the gaps and the
    /// outcome history are reserved: a source over it is refused (and
    /// said so) without blocking the others.
    pub fn source_budget(&self) -> usize {
        let b = &self.batch;
        let reserve = self.backlog.max_bytes
            + self.backlog.max_items * OCCURRENCE_FRAME
            + MAX_SOURCES * (KEY_MAX + OCCURRENCE_FRAME)
            + b.max_inline_bytes
            + b.max_items * (KEY_MAX + OCCURRENCE_FRAME)
            + crate::state::MAX_UNRECONCILED * (b.max_items * (KEY_MAX + 96) + OCCURRENCE_FRAME)
            + crate::state::MAX_OUTCOMES * OCCURRENCE_FRAME
            + 4096;
        RECORD_BUDGET.saturating_sub(reserve) / self.sources.len().max(1)
    }

    /// What the record may hold before the reserve (review #1855 r2 §1):
    /// room kept for settling the pending batch into the unreconciled list
    /// and the outcome history, a batch's framing, a gap signal per source
    /// and the churn of every source's health. Retention never takes it, so
    /// a settlement and a failure signal always fit.
    pub fn record_limit(&self) -> usize {
        let reserve = self.batch.max_items * (KEY_MAX + 96)
            + 2048
            + MAX_SOURCES * (KEY_MAX + 512)
            + MAX_SOURCES * 512
            + 1024;
        RECORD_BUDGET.saturating_sub(reserve)
    }

    /// The most bytes of this configuration's batch framing.
    pub fn framing(&self) -> usize {
        header_max(self.sources.len()) + self.provenance.as_ref().map_or(0, |p| p.len() + 16)
    }

    /// The bytes each member of a batch may take inline, after the batch's
    /// framing: the final prompt never exceeds `max_inline_bytes`.
    pub fn share(&self) -> usize {
        self.batch.max_inline_bytes.saturating_sub(self.framing()) / self.batch.max_items.max(1)
    }

    /// The source of this id.
    pub fn source(&self, id: &str) -> Option<&SourceConfig> {
        self.sources.iter().find(|s| s.id == id)
    }
}
