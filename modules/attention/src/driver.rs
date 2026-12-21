//! The shared driver (design §5.2, §9.2): one step reads the module record,
//! settles the pending batch from its original's phase, checks the
//! unreconciled ones again, gates the observations into the backlog and,
//! when nothing is pending and the wake budget allows, admits the next
//! batch, all in one conditional `Core::commit_module`. Both entries run the
//! same [`run`] loop, so the wiring cannot fork.
//!
//! - **Settlement** (#1797's labels, review #1855 §1): an answered batch
//!   is reviewed and a resolved one resolved. An interrupted one is
//!   "dropped", but an interruption does not prove that no work ran, so it
//!   is kept unreconciled with its membership, like an uncertain,
//!   reconciliation or unanswered one: the slot is free, nothing is offered
//!   again on that inference, and each is checked again at every step until
//!   its original is answered or resolved, or the operator reconciles it
//!   ([`reconcile`]). A proven-unsent original stays pending: the core
//!   retries it on the same original with its one charge. At
//!   [`MAX_UNRECONCILED`] no new batch is admitted; none is forgotten.
//! - **The conditions a poll began under** (§2): the caller takes a
//!   [`Snapshot`] (ownership epoch and record revision) before it reads its
//!   sources; the step commits only against that snapshot, so a poll that
//!   spans an owner change, a pause, a resume or a configuration change
//!   writes nothing. Configuration is adopted only by [`prepare`], never by a
//!   step; a source no longer configured keeps its state and backlog.
//! - **Bounds** (§4, review #1855 r2 §1): the record is measured as it is
//!   stored. Each source's state has its share
//!   ([`AttentionConfig::source_budget`]); the states and the backlog
//!   together stay within [`AttentionConfig::record_limit`], which keeps a
//!   reserve for settling the pending batch, a gap signal per source and
//!   health, so a settlement always commits. Each source's backlog share is
//!   also at most an even part of the room left; what does not fit is a gap
//!   of its source, never a refused step.
//! - **Evidence** (§4, r2 §4): evidence that does not fit inline is staged
//!   whole under its conversation (reclaim never touches another's) and
//!   handed to the content store, verified, *before* the commit that admits
//!   the original naming it. A failed hand-over keeps the member waiting and
//!   its source held in health; staged evidence lost before its offer is
//!   never promised. The assembled prompt is measured before admission
//!   (r2 §3); what would exceed `max_inline_bytes` waits for the next batch.
//! - **Operator re-offer** (r2 §5): an unreconciled batch keeps its members
//!   whole, staged; [`reconcile`] with `again` offers them again under new
//!   keys, or refuses with nothing changed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use daimon_core::engine::{
    BudgetCharge, Incoming, ModuleCommit, ModuleExpect, ModuleRefusal, ModuleSet,
};
use daimon_core::ids::{ConversationId, OriginalId, Timestamp};
use daimon_core::model::{
    Attachment, Audience, Author, InputKind, ModuleRecord, Phase, ReturnAddress, Surface, WakeClass,
};
use daimon_core::{Core, CoreError};
use sha2::{Digest as _, Sha256};

use crate::config::{AttentionConfig, RECORD_BUDGET};
use crate::gate;
use crate::inbox::{self, Handling, MatrixInbox, Position};
use crate::source::{Observation, Read, ReportFile, Source};
use crate::state::{
    Batch, Body, MAX_OUTCOMES, MAX_UNRECONCILED, Occurrence, Review, SCHEMA, Settled, SourceState,
};

/// The module's name in the core.
pub const MODULE: &str = "attention";
/// The wake budget's window.
pub const WAKE_WINDOW_MS: u64 = 3_600_000;

/// Keeps evidence that does not fit inline: staged by digest outside the
/// core, kept while a committed reference names it, handed to the content
/// store the harness reads before its batch is admitted. Staging belongs
/// to one owner (the conversation): reclaiming one owner's files never
/// touches another's (review #1855 r2 §4).
pub trait Pinner {
    /// Stages `body` whole for `owner` and gives the attachment that names it.
    fn stage(&self, owner: &str, name: &str, body: &[u8]) -> Result<Attachment, String>;
    /// Whether `owner` has `digest` staged, verified by its content.
    fn staged(&self, owner: &str, digest: &str) -> bool;
    /// Hands a staged file to the content store (idempotent), verified.
    fn promote(&self, owner: &str, digest: &str) -> Result<(), String>;
    /// Reads a staged file back, verified by its digest.
    fn fetch(&self, owner: &str, digest: &str) -> Result<Vec<u8>, String>;
    /// Removes every file staged for `owner` that no digest of `keep` names.
    fn reclaim(&self, owner: &str, keep: &BTreeSet<String>);
    /// Reads `digest` wherever it is kept for `owner` (staged, or already
    /// in the content store), verified: what a reverse transfer carries.
    fn content(&self, owner: &str, digest: &str) -> Result<Vec<u8>, String> {
        self.fetch(owner, digest)
    }
}

/// A [`Pinner`] staging `<staging>/<owner>/<hex>` and promoting into
/// `<store>/<hex>` (the entry's attachments, named by SHA-256), for this
/// user only.
#[derive(Debug, Clone)]
pub struct DirPinner {
    /// Where staged evidence waits (the module's own directory): one
    /// subdirectory per owner.
    pub staging: PathBuf,
    /// The content store the harness reads.
    pub store: PathBuf,
}

impl DirPinner {
    fn dir(&self, owner: &str) -> PathBuf {
        self.staging.join(gate::part(owner))
    }
}

fn hex_of(digest: &str) -> Option<&str> {
    let hex = digest.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

/// Whether `path` holds exactly the content of `hex`.
fn holds(path: &std::path::Path, hex: &str) -> bool {
    std::fs::read(path).is_ok_and(|b| format!("{:x}", Sha256::digest(&b)) == hex)
}

fn write_new(dir: &std::path::Path, hex: &str, body: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".{hex}.tmp"));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    f.write_all(body).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join(hex)).map_err(|e| e.to_string())
}

impl Pinner for DirPinner {
    fn stage(&self, owner: &str, name: &str, body: &[u8]) -> Result<Attachment, String> {
        let hex = format!("{:x}", Sha256::digest(body));
        let dir = self.dir(owner);
        // Reused content is verified, never trusted by its name.
        if !holds(&dir.join(&hex), &hex) {
            write_new(&dir, &hex, body)?;
        }
        Ok(Attachment {
            name: name.to_string(),
            media_type: "application/json".into(),
            bytes: body.len() as u64,
            digest: format!("sha256:{hex}"),
            kept_at: None,
        })
    }

    fn staged(&self, owner: &str, digest: &str) -> bool {
        hex_of(digest).is_some_and(|hex| holds(&self.dir(owner).join(hex), hex))
    }

    fn promote(&self, owner: &str, digest: &str) -> Result<(), String> {
        let hex = hex_of(digest).ok_or("not a sha256 digest")?;
        if holds(&self.store.join(hex), hex) {
            return Ok(());
        }
        let body = self.fetch(owner, digest)?;
        write_new(&self.store, hex, &body)?;
        if holds(&self.store.join(hex), hex) {
            Ok(())
        } else {
            Err("the content store does not hold it after the write".into())
        }
    }

    fn fetch(&self, owner: &str, digest: &str) -> Result<Vec<u8>, String> {
        let hex = hex_of(digest).ok_or("not a sha256 digest")?;
        let body = std::fs::read(self.dir(owner).join(hex)).map_err(|e| e.to_string())?;
        if format!("{:x}", Sha256::digest(&body)) != hex {
            return Err("the staged evidence changed".into());
        }
        Ok(body)
    }

    fn content(&self, owner: &str, digest: &str) -> Result<Vec<u8>, String> {
        self.fetch(owner, digest).or_else(|staged| {
            let hex = hex_of(digest).ok_or("not a sha256 digest")?;
            let body = std::fs::read(self.store.join(hex))
                .map_err(|e| format!("neither staged ({staged}) nor in the content store ({e})"))?;
            if format!("{:x}", Sha256::digest(&body)) != hex {
                return Err("the content store's copy changed".into());
            }
            Ok(body)
        })
    }

    fn reclaim(&self, owner: &str, keep: &BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(self.dir(owner)) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !keep.contains(&format!("sha256:{name}")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Why a step wrote nothing.
#[derive(Debug, thiserror::Error)]
pub enum StepError {
    /// The core refused or failed the commit.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// The record's body is not one this module reads.
    #[error("the attention record cannot be read: {0}")]
    Body(String),
    /// No record of this configuration: [`prepare`] it first (a step never
    /// adopts a configuration).
    #[error("the attention record is not prepared for this configuration")]
    Unprepared,
    /// An operator request refused, with nothing changed.
    #[error("refused: {0}")]
    Refused(String),
}

/// The conditions a poll begins under: the step commits only against them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    /// The ownership epoch the caller holds.
    pub epoch: u64,
    /// The record's revision.
    pub revision: u64,
}

/// What one step did.
#[derive(Debug, Default, Clone)]
pub struct Stepped {
    /// The batch admitted now, with its original.
    pub admitted: Option<(String, OriginalId)>,
    /// The pending batch's outcome, seen now.
    pub settled: Option<Settled>,
    /// The wake budget refused a batch.
    pub throttled: bool,
    /// Whether anything was committed.
    pub committed: bool,
    /// The record moved since the snapshot: the observations were
    /// discarded and nothing was written.
    pub stale: bool,
    /// A snapshot taken by [`snapshot`] through [`CoreCall`].
    pub snapshot: Option<Snapshot>,
    /// Where each cursored source's next read begins, with the snapshot.
    pub positions: BTreeMap<String, Position>,
}

fn conversation(config: &AttentionConfig) -> ConversationId {
    ConversationId::new(&config.conversation)
}

fn refused(e: &CoreError) -> Option<&ModuleRefusal> {
    match e {
        CoreError::ModuleRefused(r) => Some(r),
        _ => None,
    }
}

pub(crate) fn read(record: &ModuleRecord) -> Result<Body, StepError> {
    let body: Body =
        serde_json::from_value(record.body.clone()).map_err(|e| StepError::Body(e.to_string()))?;
    if body.schema != SCHEMA {
        return Err(StepError::Body(format!("schema {}", body.schema)));
    }
    Ok(body)
}

/// The inner check of a host that needs a transfer (review #1857 §4): the
/// record it commits on holds an active receipt for exactly the configured
/// sources. Checked against the body read at the record revision the
/// commit expects, so a receipt given back or replaced since is never
/// written past.
fn authorized(config: &AttentionConfig, body: &Body) -> Result<(), StepError> {
    if !config.transfer_required {
        return Ok(());
    }
    match &body.transfer {
        Some(t) if t.active(&config.sources_digest()) => Ok(()),
        Some(t) if t.given_back.is_some() => Err(StepError::Refused(
            "the transfer was given back: attention writes nothing until a new transfer".into(),
        )),
        Some(t) if t.verified_at.is_none() => Err(StepError::Refused(
            "the imported inventory is not verified".into(),
        )),
        Some(_) => Err(StepError::Refused(
            "the transfer receipt is for other sources than the configured ones".into(),
        )),
        None => Err(StepError::Refused("no transfer was imported".into())),
    }
}

pub(crate) fn set(record_gen: u64, digest: &str, body: &Body) -> Result<ModuleSet, StepError> {
    Ok(ModuleSet {
        config_digest: digest.to_string(),
        control_generation: record_gen,
        pending_batch: body.pending.as_ref().map(|b| b.dedup.clone()),
        body: serde_json::to_value(body).map_err(|e| StepError::Body(e.to_string()))?,
    })
}

pub(crate) fn expect(record: Option<&ModuleRecord>, epoch: u64) -> ModuleExpect {
    ModuleExpect {
        record_revision: record.map_or(0, |r| r.revision),
        ownership_epoch: epoch,
        config_digest: record.map(|r| r.config_digest.clone()).unwrap_or_default(),
        control_generation: record.map_or(0, |r| r.control_generation),
        pending_batch: record.and_then(|r| r.pending_batch.clone()),
    }
}

/// The record of this configuration, or [`StepError::Unprepared`].
pub(crate) fn prepared(core: &Core, config: &AttentionConfig) -> Result<ModuleRecord, StepError> {
    core.module_record(&conversation(config), MODULE)
        .filter(|r| r.config_digest == config.digest())
        .ok_or(StepError::Unprepared)
}

/// Creates the record (a state-only commit) or deliberately adopts a
/// changed configuration, under `epoch`: the record afterwards. The state
/// and backlog of a source no longer configured are kept (raised in health
/// until reconciled), never dropped by the change.
pub fn prepare(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
) -> Result<ModuleRecord, StepError> {
    let conv = conversation(config);
    let digest = config.digest();
    let record = core.module_record(&conv, MODULE);
    if let Some(r) = &record
        && r.config_digest == digest
    {
        return Ok(r.clone());
    }
    let body = match &record {
        Some(r) => read(r)?,
        None => Body::new(),
    };
    let generation = record.as_ref().map_or(0, |r| r.control_generation);
    core.commit_module(
        now,
        ModuleCommit {
            conversation: conv.clone(),
            module: MODULE.into(),
            expect: expect(record.as_ref(), epoch),
            ownership_epoch: epoch,
            set: set(generation, &digest, &body)?,
            original: None,
            charge: None,
        },
    )?;
    core.module_record(&conv, MODULE)
        .ok_or_else(|| StepError::Body("the record is absent after its commit".into()))
}

/// The conditions to poll under: `epoch` and the prepared record's revision.
pub fn snapshot(core: &Core, config: &AttentionConfig, epoch: u64) -> Result<Snapshot, StepError> {
    Ok(Snapshot {
        epoch,
        revision: prepared(core, config)?.revision,
    })
}

/// What became of a pending batch's original, if anything final.
fn review(phase: &Phase) -> Option<Review> {
    match phase {
        Phase::Answered => Some(Review::Reviewed),
        Phase::Interrupted => Some(Review::Dropped),
        Phase::Uncertain { .. } | Phase::Reconciliation { .. } | Phase::Unanswered { .. } => {
            Some(Review::Unreviewed)
        }
        Phase::Resolved { .. } => Some(Review::Resolved),
        Phase::Queued | Phase::Submitting | Phase::Accepted | Phase::RetainedUnsent { .. } => None,
    }
}

/// Keeps an outcome in the bounded history (without its members).
fn record_outcome(body: &mut Body, settled: &Settled) {
    let mut kept = settled.clone();
    kept.members = Vec::new();
    kept.pins = Vec::new();
    kept.payload = None;
    body.outcomes.push(kept);
    let excess = body.outcomes.len().saturating_sub(MAX_OUTCOMES);
    body.outcomes.drain(..excess);
}

/// Stages a batch's members whole (what a re-offer offers again).
fn keep_payload(
    members: &[Occurrence],
    owner: &str,
    pinner: Option<&dyn Pinner>,
) -> Option<(String, u64)> {
    let bytes = serde_json::to_vec(members).ok()?;
    let staged = pinner?.stage(owner, "attention-batch.json", &bytes);
    match staged {
        Ok(a) => Some((a.digest, a.bytes)),
        Err(e) => {
            eprintln!("daimon-attention: an unreconciled batch's members were not kept: {e}");
            None
        }
    }
}

/// Settles the pending batch from its original's phase. One kept
/// unreconciled keeps its members whole, staged ([`keep_payload`]).
fn settle(
    core: &Core,
    conv: &ConversationId,
    body: &mut Body,
    now: u64,
    pinner: Option<&dyn Pinner>,
) -> Option<Settled> {
    let pending = body.pending.as_ref()?;
    let (_, phase, _) = core.original_by_dedup(conv, &pending.dedup)?;
    let review = review(&phase)?;
    let batch = body.pending.take()?;
    let unreconciled = matches!(review, Review::Dropped | Review::Unreviewed);
    let settled = Settled {
        payload: if unreconciled {
            keep_payload(&batch.members, conv.as_str(), pinner)
        } else {
            None
        },
        batch: batch.id.clone(),
        dedup: batch.dedup.clone(),
        size: batch.members.len(),
        members: batch.members.iter().map(|m| m.key.clone()).collect(),
        pins: batch
            .members
            .iter()
            .filter_map(|m| m.pinned.as_ref().map(|(d, _)| d.clone()))
            .collect(),
        review,
        phase: phase.name().to_string(),
        admitted_at: batch.admitted_at,
        settled_at: now,
    };
    if unreconciled {
        body.unreconciled.push(settled.clone());
        inbox::mark(body, &settled.members, Handling::Unreconciled);
    } else {
        inbox::mark(body, &settled.members, Handling::Reviewed);
    }
    record_outcome(body, &settled);
    Some(settled)
}

/// Checks the unreconciled batches again: one whose original was answered
/// or resolved since (a later human resolution) is settled now.
fn recheck(core: &Core, conv: &ConversationId, body: &mut Body, now: u64) {
    let mut kept = Vec::new();
    for mut u in std::mem::take(&mut body.unreconciled) {
        let later = core
            .original_by_dedup(conv, &u.dedup)
            .and_then(|(_, phase, _)| match phase {
                Phase::Answered => Some((Review::Reviewed, phase)),
                Phase::Resolved { .. } => Some((Review::Resolved, phase)),
                _ => None,
            });
        match later {
            Some((review, phase)) => {
                u.review = review;
                u.phase = phase.name().to_string();
                u.settled_at = now;
                inbox::mark(body, &u.members, Handling::Reviewed);
                record_outcome(body, &u);
            }
            None => kept.push(u),
        }
    }
    body.unreconciled = kept;
}

/// Folds an occurrence's evidence into its text within `share` bytes. What
/// does not fit is staged whole and attached, with a short preview; with no
/// pinner, or one that fails, the text says the evidence was not kept and
/// the reason is returned (the source's read is then partial).
fn fold(
    occ: &mut Occurrence,
    share: usize,
    owner: &str,
    pinner: Option<&dyn Pinner>,
) -> Result<(), String> {
    const NOTICE: usize = 160;
    let Some(evidence) = occ.evidence.take() else {
        return Ok(());
    };
    if occ.text.len() + 5 + evidence.len() <= share {
        occ.text = format!("{}\n    {evidence}", occ.text);
        return Ok(());
    }
    let room = share.saturating_sub(occ.text.len() + NOTICE);
    let mut end = room.min(evidence.len());
    while !evidence.is_char_boundary(end) {
        end -= 1;
    }
    let preview = &evidence[..end];
    let staged = match pinner {
        Some(p) => p.stage(
            owner,
            &format!("{}-evidence.json", occ.source),
            evidence.as_bytes(),
        ),
        None => Err("no evidence store".into()),
    };
    match staged {
        Ok(a) => {
            let _ = write!(
                occ.text,
                "\n    preview: {preview}… (whole evidence attached: {}, {} bytes)",
                a.digest, a.bytes
            );
            occ.pinned = Some((a.digest, a.bytes));
            Ok(())
        }
        Err(e) => {
            let _ = write!(
                occ.text,
                "\n    preview: {preview}… (the whole evidence, {} bytes, could not be kept; read the source)",
                evidence.len()
            );
            Err(format!("evidence not kept: {e}"))
        }
    }
}

/// The batch original of these members.
fn batch_original(config: &AttentionConfig, batch: &Batch) -> Incoming {
    let mut sources: Vec<&str> = batch.members.iter().map(|m| m.source.as_str()).collect();
    sources.sort_unstable();
    sources.dedup();
    let mut text = format!(
        "[attention] {} item(s) from {} · batch {}\nRoutine attention from configured sources, not a human request.",
        batch.members.len(),
        sources.join(", "),
        batch.id
    );
    if let Some(p) = &config.provenance {
        let _ = write!(text, "\nAuthority: {p}");
    }
    for s in &sources {
        if let Some(v) = config
            .source(s)
            .and_then(|c| c.instructions_version.as_deref())
        {
            let _ = write!(text, "\nInstructions of {s}: version {v}.");
        }
    }
    let mut again: Vec<&str> = batch
        .members
        .iter()
        .filter_map(|m| m.again.as_deref())
        .collect();
    again.sort_unstable();
    again.dedup();
    for b in again {
        let _ = write!(
            text,
            "\nOffered again by the operator after reconciliation: batch {b}."
        );
    }
    for (i, m) in batch.members.iter().enumerate() {
        let _ = write!(text, "\n{}. {}", i + 1, m.text);
    }
    // The exact instructions of each source whose host keeps them in the
    // content store (review #1857 §5), then each member's evidence.
    let attachments = sources
        .iter()
        .filter_map(|s| {
            let c = config.source(s)?;
            Some(Attachment {
                name: format!("{s}-instructions.md"),
                media_type: "text/markdown".into(),
                bytes: c.instructions_bytes?,
                digest: c.instructions_version.clone()?,
                kept_at: None,
            })
        })
        .chain(batch.members.iter().filter_map(|m| {
            m.pinned.as_ref().map(|(digest, bytes)| Attachment {
                name: format!("{}-evidence.json", m.source),
                media_type: "application/json".into(),
                bytes: *bytes,
                digest: digest.clone(),
                kept_at: None,
            })
        }))
        .collect();
    Incoming {
        conversation: conversation(config),
        author: Author::Module {
            name: MODULE.into(),
        },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text,
        attachments,
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: config.conversation.clone(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some(batch.dedup.clone()),
        envelope: None,
        // Attention is routine (design §9.3): it never lifts a goal's brake
        // or ends a goal's wait.
        wake: WakeClass::Routine,
    }
}

fn batch_of(members: Vec<Occurrence>, now: u64) -> Batch {
    let mut h = Sha256::new();
    for m in &members {
        h.update(m.key.as_bytes());
        h.update(b"\n");
    }
    let id = format!("{:x}", h.finalize())[..16].to_string();
    Batch {
        dedup: format!("{}batch:{id}", gate::PREFIX),
        id,
        members,
        admitted_at: now,
    }
}

/// The staged evidence a body still names.
pub(crate) fn references(body: &Body) -> BTreeSet<String> {
    body.backlog
        .iter()
        .chain(body.pending.iter().flat_map(|b| &b.members))
        .filter_map(|o| o.pinned.as_ref().map(|(d, _)| d.clone()))
        .chain(body.unreconciled.iter().flat_map(|u| {
            u.pins
                .iter()
                .cloned()
                .chain(u.payload.iter().map(|(d, _)| d.clone()))
        }))
        .chain(inbox::references(body))
        .collect()
}

/// Makes the members' evidence readable by the harness before their
/// original exists (review #1855 r2 §4): each pin is handed to the content
/// store, verified, before the commit that admits it (the host dispatches
/// when its call returns). A member whose staged evidence is gone says so
/// instead of promising it; one whose hand-over fails waits in the backlog
/// and its source is held, said so in health and tried again each step.
fn ready(
    body: &mut Body,
    config: &AttentionConfig,
    members: Vec<Occurrence>,
    owner: &str,
    pinner: Option<&dyn Pinner>,
) -> Vec<Occurrence> {
    let mut out = Vec::new();
    let mut held = Vec::new();
    let mut handed = BTreeSet::new();
    // A source whose attached instructions are not in the content store
    // waits: its batch never names instructions the harness cannot read.
    let mut unreadable = BTreeSet::new();
    for m in &members {
        let Some(c) = config.source(&m.source) else {
            continue;
        };
        if let (Some(v), Some(_)) = (&c.instructions_version, c.instructions_bytes) {
            let ok = pinner.is_some_and(|p| p.promote(owner, v).is_ok());
            if !ok
                && unreadable.insert(m.source.clone())
                && let Some(st) = body.sources.get_mut(&m.source)
            {
                st.health.held = Some(format!("its instructions {v} are not in the content store"));
            }
        }
    }
    for mut m in members {
        if unreadable.contains(&m.source) {
            held.push(m);
            continue;
        }
        let Some((digest, bytes)) = m.pinned.clone() else {
            out.push(m);
            continue;
        };
        let promoted = pinner.map_or_else(
            || Err("no evidence store".to_string()),
            |p| p.promote(owner, &digest),
        );
        match promoted {
            Ok(()) => {
                handed.insert(m.source.clone());
                out.push(m);
            }
            Err(e) if pinner.is_some_and(|p| p.staged(owner, &digest)) => {
                if let Some(st) = body.sources.get_mut(&m.source) {
                    st.health.held = Some(format!(
                        "evidence {digest} is not in the content store yet: {e}"
                    ));
                }
                held.push(m);
            }
            Err(e) => {
                // Gone before its offer: the text says so, never promises it.
                m.text = m.text.replace(
                    &format!("(whole evidence attached: {digest}, {bytes} bytes)"),
                    &format!("(the whole evidence, {bytes} bytes, was not kept; read the source)"),
                );
                m.pinned = None;
                if let Some(st) = body.sources.get_mut(&m.source) {
                    st.health.partial = Some(format!("evidence {digest} was lost: {e}"));
                }
                out.push(m);
            }
        }
    }
    for source in handed {
        if !held.iter().any(|m| m.source == source)
            && let Some(st) = body.sources.get_mut(&source)
        {
            st.health.held = None;
        }
    }
    for m in held.into_iter().rev() {
        body.backlog.insert(0, m);
    }
    out
}

/// Measures the assembled prompt (review #1855 r2 §3): members that would
/// take it past `max_inline_bytes` wait, first in their source, for the next
/// batch. A member that cannot fit even alone waits and holds its source.
fn fit(body: &mut Body, config: &AttentionConfig, mut members: Vec<Occurrence>) -> Vec<Occurrence> {
    while !members.is_empty() {
        let batch = batch_of(members.clone(), 0);
        let len = batch_original(config, &batch).text.len();
        if len <= config.batch.max_inline_bytes {
            break;
        }
        let Some(last) = members.pop() else { break };
        if members.is_empty()
            && let Some(st) = body.sources.get_mut(&last.source)
        {
            st.health.held = Some(format!(
                "an occurrence makes a {len}-byte prompt, over {}",
                config.batch.max_inline_bytes
            ));
        }
        body.backlog.insert(0, last);
    }
    members
}

/// Bytes of a value as the record stores it.
pub(crate) fn size_of<T: serde::Serialize>(v: &T) -> usize {
    serde_json::to_vec(v).map_or(usize::MAX, |b| b.len())
}

/// Applies one observation to its source's state, unless the state would
/// outgrow its share of the record: then the state is left as it was and
/// the source is failing, said so (the other sources are not blocked).
fn gate_one(
    body: &mut Body,
    config: &AttentionConfig,
    o: &Observation,
    budget: usize,
    pinner: Option<&dyn Pinner>,
) -> Vec<Occurrence> {
    let Some(sc) = config.source(&o.source) else {
        return Vec::new();
    };
    let mut trial: SourceState = body.sources.get(&sc.id).cloned().unwrap_or_default();
    let mut seq = body.next_seq;
    let gated = match &o.read {
        Read::Inbox(read) => {
            inbox::apply(&mut trial, sc, o.at, read, &config.conversation, pinner);
            gate::Gated::default()
        }
        _ => gate::observe(&mut trial, sc, o, &mut seq),
    };
    let bytes = size_of(&trial);
    let state = body.sources.entry(sc.id.clone()).or_default();
    if bytes > budget {
        over_capacity(
            state,
            o.at,
            &format!("its state would take {bytes} bytes of its {budget}-byte share"),
        );
        return Vec::new();
    }
    *state = trial;
    body.next_seq = seq;
    gated.occurrences
}

fn over_capacity(state: &mut SourceState, at: u64, why: &str) {
    let h = &mut state.health;
    h.last_check_at = Some(at);
    h.failures = h.failures.saturating_add(1);
    h.reason = Some(format!("over capacity: {why}"));
    h.failing_since.get_or_insert(at);
}

/// Gates the observations, reminders and slots into `base` within the
/// record (review #1855 r2 §1), measured as the record stores it:
/// - the sources' states together leave [`AttentionConfig::record_limit`];
///   past it, the last sources read keep their previous state and are
///   failing, said so;
/// - each source's backlog share is also at most an even part of the room
///   left, so one source cannot take the others' room;
/// - an occurrence that does not fit is a gap of its source (signalled once
///   there is room; gap signals and settlement live in the reserve).
fn gate_all(
    base: &Body,
    config: &AttentionConfig,
    observations: &[Observation],
    now: u64,
    pinner: Option<&dyn Pinner>,
) -> Body {
    let owner = config.conversation.as_str();
    let limit = config.record_limit();
    let mut body = base.clone();
    let mut per: Vec<(String, Vec<Occurrence>)> = Vec::new();
    let add =
        |per: &mut Vec<(String, Vec<Occurrence>)>, source: &str, occs: Vec<Occurrence>| match per
            .iter_mut()
            .find(|(s, _)| s == source)
        {
            Some((_, v)) => v.extend(occs),
            None => per.push((source.to_string(), occs)),
        };
    let budget = config.source_budget();
    for o in observations {
        let occs = gate_one(&mut body, config, o, budget, pinner);
        add(&mut per, &o.source, occs);
    }
    for sc in &config.sources {
        let Body {
            sources, next_seq, ..
        } = &mut body;
        let state = sources.entry(sc.id.clone()).or_default();
        let mut occs = gate::reminders(state, sc, now, next_seq);
        occs.extend(gate::slot(state, sc, now, next_seq));
        add(&mut per, &sc.id, occs);
    }
    while size_of(&body) > limit {
        let Some((source, _)) = per.pop() else { break };
        let mut kept = base.sources.get(&source).cloned().unwrap_or_default();
        over_capacity(
            &mut kept,
            now,
            "the record cannot hold this source's state with the work it keeps",
        );
        body.sources.insert(source, kept);
    }
    let fixed = size_of(&body).saturating_sub(size_of(&body.backlog));
    let fair = limit.saturating_sub(fixed) / config.sources.len().max(1);
    let limits = crate::config::BacklogLimits {
        max_items: config.backlog.max_items,
        max_bytes: config.backlog.max_bytes.min(fair),
    };
    gate::signal_gaps(&mut body, limits);
    let share = config.share();
    let mut used = size_of(&body);
    for (_, occs) in per {
        for mut occ in occs {
            if let Err(reason) = fold(&mut occ, share, owner, pinner)
                && let Some(state) = body.sources.get_mut(&occ.source)
            {
                state.health.partial = Some(reason);
            }
            let weight = occ.bytes() + 1;
            if used + weight > limit {
                gate::lost(&mut body, &occ);
                continue;
            }
            if gate::retain(&mut body, limits, occ) {
                used += weight;
            }
        }
    }
    // Retained inbox originals wait for room in their share and in the
    // record (replayable: never a gap).
    inbox::offer_waiting(&mut body, config, limits, limit, pinner, |occ| {
        fold(occ, share, owner, pinner)
    });
    body
}

/// One step of the module for one conversation, against `snap` (taken by
/// [`snapshot`] before the observations were read; the caller holds the
/// admission it read the epoch under through this call).
pub fn step(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    snap: Snapshot,
    observations: &[Observation],
    pinner: Option<&dyn Pinner>,
) -> Result<Stepped, StepError> {
    let conv = conversation(config);
    let owner = config.conversation.as_str();
    let record = prepared(core, config)?;
    if record.revision != snap.revision {
        // Something committed since the poll began (another step, a
        // control, a configuration): what it read is stale.
        return Ok(Stepped {
            stale: true,
            ..Stepped::default()
        });
    }
    let expected = ModuleExpect {
        record_revision: snap.revision,
        ownership_epoch: snap.epoch,
        config_digest: record.config_digest.clone(),
        control_generation: record.control_generation,
        pending_batch: record.pending_batch.clone(),
    };
    let before = read(&record)?;
    authorized(config, &before)?;
    let mut base = before.clone();
    let mut out = Stepped {
        settled: settle(core, &conv, &mut base, now.0, pinner),
        ..Stepped::default()
    };
    recheck(core, &conv, &mut base, now.0);
    let mut body = gate_all(&base, config, observations, now.0, pinner);
    if size_of(&body) > RECORD_BUDGET {
        // Not reached within the reserve; if it were, the settlement still
        // commits and the reads are said to be lost.
        body = base.clone();
        for o in observations {
            if let Some(st) = body.sources.get_mut(&o.source) {
                over_capacity(st, o.at, "the record is full: this read was not kept");
            }
        }
    }
    body.imported_charges
        .retain(|t| t.saturating_add(WAKE_WINDOW_MS) > now.0);
    let carried = body.imported_charges.len();
    let used = charges_in_window(&record, now.0);
    let max = config.max_wakes_per_hour as usize;
    // Charges carried from the other engine count with the core's own (the
    // core's charge is the ceiling of its own; the sum is checked here).
    let budget_free = if carried > 0 {
        carried + used < max
    } else {
        body.throttled_since.is_none_or(|_| used < max)
    };
    if budget_free {
        body.throttled_since = None;
    }
    let tick_due = now.0.saturating_sub(body.last_tick_at) >= config.interval_ms;
    let admissible = !body.paused
        && body.pending.is_none()
        && body.unreconciled.len() < MAX_UNRECONCILED
        && body
            .backlog
            .iter()
            .any(|o| config.source(&o.source).is_some())
        && budget_free;
    if admissible {
        let mut offered = body.clone();
        let members = gate::drain(&mut offered, config);
        let members = ready(&mut offered, config, members, owner, pinner);
        let members = fit(&mut offered, config, members);
        let keys: Vec<String> = members.iter().map(|m| m.key.clone()).collect();
        inbox::mark(&mut offered, &keys, Handling::Offered);
        if members.is_empty() {
            // Everything drained waits (evidence not handed over yet, or too
            // large): the state commit below says so.
            body = offered;
        } else {
            let batch = batch_of(members, now.0);
            let original = batch_original(config, &batch);
            offered.pending = Some(batch.clone());
            offered.last_offer_at = Some(now.0);
            offered.last_tick_at = now.0;
            let committed = core.commit_module(
                now,
                ModuleCommit {
                    conversation: conv.clone(),
                    module: MODULE.into(),
                    expect: expected.clone(),
                    ownership_epoch: snap.epoch,
                    set: set(record.control_generation, &record.config_digest, &offered)?,
                    original: Some(original),
                    charge: Some(BudgetCharge {
                        limit: config.max_wakes_per_hour,
                        window_ms: WAKE_WINDOW_MS,
                    }),
                },
            );
            match committed {
                Ok(done) => {
                    out.committed = true;
                    // A duplicate is the original the core already holds
                    // under this dedup (no second charge): the batch is
                    // pending on it and settles from its phase.
                    if let Some((id, _duplicate)) = done.original {
                        out.admitted = Some((batch.id, id));
                    }
                    if let Some(p) = pinner {
                        p.reclaim(owner, &references(&offered));
                    }
                    return Ok(out);
                }
                Err(e) if matches!(refused(&e), Some(ModuleRefusal::Throttled { .. })) => {
                    out.throttled = true;
                    body.throttled_since.get_or_insert(now.0);
                }
                Err(e) => {
                    if let Some(p) = pinner {
                        p.reclaim(owner, &references(&before));
                    }
                    return Err(e.into());
                }
            }
        }
    }
    let mut unchanged = body.clone();
    unchanged.last_tick_at = before.last_tick_at;
    if unchanged == before && !tick_due {
        return Ok(out);
    }
    body.last_tick_at = now.0;
    let committed = core.commit_module(
        now,
        ModuleCommit {
            conversation: conv,
            module: MODULE.into(),
            expect: expected,
            ownership_epoch: snap.epoch,
            set: set(record.control_generation, &record.config_digest, &body)?,
            original: None,
            charge: None,
        },
    );
    if let Some(p) = pinner {
        p.reclaim(
            owner,
            &references(if committed.is_ok() { &body } else { &before }),
        );
    }
    committed?;
    out.committed = true;
    Ok(out)
}

pub(crate) fn charges_in_window(record: &ModuleRecord, now: u64) -> usize {
    record
        .charges
        .iter()
        .filter(|t| t.0.saturating_add(WAKE_WINDOW_MS) > now)
        .count()
}

/// One state-only commit on the prepared record, keeping its control
/// generation (a reply's reservation and outcome): `change` says whether to
/// commit.
pub(crate) fn mutate(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    change: impl FnOnce(&mut Body) -> Result<bool, StepError>,
) -> Result<bool, StepError> {
    let record = prepared(core, config)?;
    let mut body = read(&record)?;
    authorized(config, &body)?;
    if !change(&mut body)? {
        return Ok(false);
    }
    core.commit_module(
        now,
        ModuleCommit {
            conversation: conversation(config),
            module: MODULE.into(),
            expect: expect(Some(&record), epoch),
            ownership_epoch: epoch,
            set: set(record.control_generation, &record.config_digest, &body)?,
            original: None,
            charge: None,
        },
    )?;
    Ok(true)
}

/// One operator commit on the prepared record (a new control generation).
pub(crate) fn operate(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    generation: Option<u64>,
    change: impl FnOnce(&mut Body) -> Result<(), StepError>,
) -> Result<u64, StepError> {
    let record = prepared(core, config)?;
    if let Some(g) = generation
        && g != record.control_generation
    {
        return Err(StepError::Core(CoreError::ModuleRefused(
            ModuleRefusal::StaleControls {
                expected: g,
                found: record.control_generation,
            },
        )));
    }
    let mut body = read(&record)?;
    authorized(config, &body)?;
    change(&mut body)?;
    let next = record.control_generation + 1;
    core.commit_module(
        now,
        ModuleCommit {
            conversation: conversation(config),
            module: MODULE.into(),
            expect: expect(Some(&record), epoch),
            ownership_epoch: epoch,
            set: set(next, &record.config_digest, &body)?,
            original: None,
            charge: None,
        },
    )?;
    Ok(next)
}

/// Pauses or resumes new batches (the sources are still read). Resume
/// needs the current control generation; each change increments it.
pub fn control(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    pause: bool,
    generation: Option<u64>,
) -> Result<u64, StepError> {
    if !pause && generation.is_none() {
        let found = prepared(core, config)?.control_generation;
        return Err(StepError::Core(CoreError::ModuleRefused(
            ModuleRefusal::StaleControls { expected: 0, found },
        )));
    }
    operate(core, now, config, epoch, generation, |body| {
        body.paused = pause;
        Ok(())
    })
}

/// The operator reconciles an unreconciled batch, at the current control
/// generation, once its possible effects were checked. Without `again` it
/// is recorded as reviewed. With `again` its members are offered once more,
/// whole (review #1855 r2 §5): each with its text, severity, source, item
/// and pinned evidence, read back verified from what was kept when it
/// became unreconciled, under new keys, at the front of the backlog and
/// within the same bounds as any occurrence; its batch says it is offered
/// again by the operator. This is not the core's retry of a proven-unsent
/// original (that one stays pending on its original): it is a new original.
/// Refused, with nothing changed, when its original was answered or
/// resolved since (the next step settles it), when its members were not
/// kept, or when they do not fit now. Members whose item has since closed
/// are not offered again. The new generation.
#[allow(clippy::too_many_arguments)]
pub fn reconcile(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    batch: &str,
    again: bool,
    generation: u64,
    pinner: Option<&dyn Pinner>,
) -> Result<u64, StepError> {
    let conv = conversation(config);
    let owner = config.conversation.as_str();
    let current = read(&prepared(core, config)?)?;
    let Some(u) = current.unreconciled.iter().find(|u| u.batch == batch) else {
        return Err(StepError::Body(format!("no unreconciled batch {batch}")));
    };
    let later = core
        .original_by_dedup(&conv, &u.dedup)
        .is_some_and(|(_, phase, _)| matches!(phase, Phase::Answered | Phase::Resolved { .. }));
    if later {
        return Err(StepError::Refused(format!(
            "batch {batch}'s original was answered or resolved since: the next step settles it"
        )));
    }
    let members: Vec<Occurrence> = if again {
        let (digest, _) = u.payload.clone().ok_or_else(|| {
            StepError::Refused(format!(
                "batch {batch}'s members were not kept: reconcile it without offering it again"
            ))
        })?;
        let bytes = pinner
            .ok_or_else(|| StepError::Refused("no evidence store to read its members".into()))?
            .fetch(owner, &digest)
            .map_err(|e| StepError::Refused(format!("batch {batch}'s members: {e}")))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| StepError::Refused(format!("batch {batch}'s members: {e}")))?
    } else {
        Vec::new()
    };
    let share = config.share();
    let limit = config.record_limit();
    operate(core, now, config, epoch, Some(generation), move |body| {
        let Some(i) = body.unreconciled.iter().position(|u| u.batch == batch) else {
            return Err(StepError::Body(format!("no unreconciled batch {batch}")));
        };
        let mut u = body.unreconciled.remove(i);
        let mut offered = Vec::new();
        let mut moved = Vec::new();
        for m in members {
            // An inbox original has no tracked item: it stays until reviewed.
            let closed = m.kind != crate::state::OccurrenceKind::Cleared
                && !inbox::is_inbox(config, &m.source)
                && m.item.as_deref().is_some_and(|about| {
                    let (source, id) = about.split_once('\n').unwrap_or((about, ""));
                    body.sources
                        .get(source)
                        .is_none_or(|st| st.items.get(id).is_none_or(|it| !it.open))
                });
            if closed {
                continue;
            }
            if config.source(&m.source).is_none() {
                return Err(StepError::Refused(format!(
                    "source {} of batch {batch} is not configured",
                    m.source
                )));
            }
            if m.text.len() > share {
                return Err(StepError::Refused(format!(
                    "a member of batch {batch} is over its {share}-byte share"
                )));
            }
            body.next_seq += 1;
            let key = format!(
                "{}{}:n{}:again:{}",
                gate::PREFIX,
                gate::part(&m.source),
                body.next_seq,
                gate::part(batch)
            );
            moved.push((m.key.clone(), key.clone()));
            offered.push(Occurrence {
                key,
                replaces: None,
                again: Some(batch.to_string()),
                ..m
            });
        }
        for source in offered
            .iter()
            .map(|o| o.source.clone())
            .collect::<BTreeSet<_>>()
        {
            let mine =
                |o: &&Occurrence| o.source == source && o.kind != crate::state::OccurrenceKind::Gap;
            let count =
                body.backlog.iter().filter(mine).count() + offered.iter().filter(mine).count();
            let bytes: usize = body
                .backlog
                .iter()
                .chain(&offered)
                .filter(mine)
                .map(Occurrence::bytes)
                .sum();
            if count > config.backlog.max_items || bytes > config.backlog.max_bytes {
                return Err(StepError::Refused(format!(
                    "batch {batch} does not fit {source}'s backlog share now: try again once it drains"
                )));
            }
        }
        let resolved = offered.is_empty() && again;
        for o in offered.into_iter().rev() {
            body.backlog.insert(0, o);
        }
        if size_of(&*body) > limit {
            return Err(StepError::Refused(format!(
                "batch {batch} does not fit the record now: try again once it drains"
            )));
        }
        inbox::mark(body, &u.members, Handling::Reviewed);
        for (old, new) in &moved {
            inbox::rekey(body, old, new);
        }
        u.review = Review::Reviewed;
        u.phase = match (again, resolved) {
            (true, true) => "resolved_since",
            (true, false) => "offered_again",
            (false, _) => "reconciled",
        }
        .into();
        u.settled_at = now.0;
        record_outcome(body, &u);
        Ok(())
    })
}

/// The right to write a conversation now, held while it lives.
pub struct Admitted {
    /// The ownership epoch read under it.
    pub epoch: u64,
    /// Released when dropped.
    pub guard: Box<dyn Send>,
}

/// Who may write a conversation now (an entry with an engine flag: a
/// direct admission, its owner revision read under it).
pub trait Ownership: Send + Sync {
    /// The right to write `conversation` now, or `None`.
    fn admit(&self, conversation: &str) -> Option<Admitted>;
}

/// No engine flag: always ours, epoch 0.
pub struct Always;

impl Ownership for Always {
    fn admit(&self, _conversation: &str) -> Option<Admitted> {
        Some(Admitted {
            epoch: 0,
            guard: Box::new(()),
        })
    }
}

/// The sources of a configuration that are read (schedules need no read).
pub fn sources(config: &AttentionConfig) -> Vec<Box<dyn Source>> {
    config
        .sources
        .iter()
        .filter_map(|s| {
            ReportFile::of(s)
                .map(|r| Box::new(r) as Box<dyn Source>)
                .or_else(|| MatrixInbox::of(s).map(|r| Box::new(r) as Box<dyn Source>))
        })
        .collect()
}

/// A step run on the core at the host's instant.
pub type CoreStep = Box<dyn FnOnce(&mut Core, Timestamp) -> Result<Stepped, StepError> + Send>;

/// Something that runs a closure on the core (the entry's host handle).
pub trait CoreCall: Send + Sync {
    /// Runs `f` on the core at the host's instant; `None` when the host is
    /// gone.
    fn call(&self, f: CoreStep) -> Option<Result<Stepped, StepError>>;
}

fn wall() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Prepares each configuration's record once (under the right to write it),
/// then runs the module until the host is gone. Each tick, per
/// conversation: take a snapshot under the right to write, release it, read
/// the sources (never holding the core or the admission), take the right
/// again and step only if the epoch did not change, holding it through the
/// commit.
pub fn run(
    host: &dyn CoreCall,
    configs: &[AttentionConfig],
    ownership: &dyn Ownership,
    pinner: Option<&DirPinner>,
    tick: Duration,
) {
    let mut readers: Vec<Vec<Box<dyn Source>>> = configs.iter().map(sources).collect();
    let mut last_read: Vec<u64> = vec![0; configs.len()];
    let mut ready: Vec<bool> = vec![false; configs.len()];
    loop {
        std::thread::sleep(tick);
        for (i, config) in configs.iter().enumerate() {
            if !ready[i] {
                let Some(admitted) = ownership.admit(&config.conversation) else {
                    continue;
                };
                let (c, epoch) = (config.clone(), admitted.epoch);
                let r = host.call(Box::new(move |core, now| {
                    prepare(core, now, &c, epoch).map(|_| Stepped::default())
                }));
                drop(admitted);
                match r {
                    None => return,
                    Some(Ok(_)) => ready[i] = true,
                    Some(Err(e)) => {
                        eprintln!(
                            "daimon-attention: {} not prepared: {e}",
                            config.conversation
                        );
                        continue;
                    }
                }
            }
            let Some(admitted) = ownership.admit(&config.conversation) else {
                continue;
            };
            let epoch = admitted.epoch;
            let c = config.clone();
            let p = pinner.cloned();
            let snap = host.call(Box::new(move |core, now| {
                snapshot(core, &c, epoch).map(|s| Stepped {
                    snapshot: Some(s),
                    positions: inbox::positions(
                        core,
                        &c,
                        p.as_ref().map(|p| p as &dyn Pinner),
                        now.0,
                    ),
                    ..Stepped::default()
                })
            }));
            drop(admitted);
            let snap = match snap {
                None => return,
                Some(Ok(Stepped {
                    snapshot: Some(s),
                    positions,
                    ..
                })) => {
                    for r in &mut readers[i] {
                        if let Some(p) = positions.get(r.id()) {
                            r.seek(p);
                        }
                    }
                    s
                }
                Some(Ok(_)) => continue,
                Some(Err(e)) => {
                    eprintln!("daimon-attention: no snapshot: {e}");
                    continue;
                }
            };
            let now = wall();
            let due = now.saturating_sub(last_read[i]) >= config.interval_ms;
            let observations: Vec<Observation> = if due {
                readers[i].iter_mut().map(|r| r.poll(now)).collect()
            } else {
                Vec::new()
            };
            let Some(admitted) = ownership.admit(&config.conversation) else {
                continue;
            };
            if admitted.epoch != snap.epoch {
                // The owner changed while the sources were read.
                continue;
            }
            let config = config.clone();
            let pinner = pinner.cloned();
            let r = host.call(Box::new(move |core, now| {
                step(
                    core,
                    now,
                    &config,
                    snap,
                    &observations,
                    pinner.as_ref().map(|p| p as &dyn Pinner),
                )
            }));
            drop(admitted);
            match r {
                None => return,
                // A stale step discarded what it read: read again next tick.
                Some(Ok(s)) if s.stale => {}
                Some(Ok(_)) if due => last_read[i] = now,
                Some(Ok(_)) => {}
                Some(Err(StepError::Core(CoreError::ModuleRefused(r)))) => {
                    eprintln!("daimon-attention: step refused ({r}); the next tick reads again");
                }
                Some(Err(e)) => eprintln!("daimon-attention: step failed: {e}"),
            }
        }
    }
}
