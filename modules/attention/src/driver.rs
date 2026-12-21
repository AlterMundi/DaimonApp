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
//! - **Bounds** (§4): each source's state has its share of the record
//!   ([`AttentionConfig::source_budget`]); one over it is refused and said so
//!   without blocking the others. Evidence that does not fit inline is staged
//!   whole and attached, or the occurrence says it was not kept; the batch's
//!   final text never exceeds `max_inline_bytes`.

use std::collections::BTreeSet;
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
use crate::source::{Observation, ReportFile, Source};
use crate::state::{
    Batch, Body, MAX_OUTCOMES, MAX_UNRECONCILED, Occurrence, Review, SCHEMA, Settled, SourceState,
};

/// The module's name in the core.
pub const MODULE: &str = "attention";
/// The wake budget's window.
pub const WAKE_WINDOW_MS: u64 = 3_600_000;

/// Keeps evidence that does not fit inline: staged by digest outside the
/// core, kept while a committed reference names it, handed to the content
/// store the harness reads when its batch is admitted.
pub trait Pinner {
    /// Stages `body` whole and gives the attachment that names it.
    fn stage(&self, name: &str, body: &[u8]) -> Result<Attachment, String>;
    /// Hands a staged file to the content store (idempotent).
    fn promote(&self, digest: &str) -> Result<(), String>;
    /// Removes every staged file no digest of `keep` names.
    fn reclaim(&self, keep: &BTreeSet<String>);
}

/// A [`Pinner`] staging `<staging>/<hex>` and promoting into `<store>/<hex>`
/// (the entry's attachments, named by SHA-256), for this user only.
#[derive(Debug, Clone)]
pub struct DirPinner {
    /// Where staged evidence waits (the module's own directory).
    pub staging: PathBuf,
    /// The content store the harness reads.
    pub store: PathBuf,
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
    fn stage(&self, name: &str, body: &[u8]) -> Result<Attachment, String> {
        let hex = format!("{:x}", Sha256::digest(body));
        // Reused content is verified, never trusted by its name.
        if !holds(&self.staging.join(&hex), &hex) {
            write_new(&self.staging, &hex, body)?;
        }
        Ok(Attachment {
            name: name.to_string(),
            media_type: "application/json".into(),
            bytes: body.len() as u64,
            digest: format!("sha256:{hex}"),
        })
    }

    fn promote(&self, digest: &str) -> Result<(), String> {
        let hex = hex_of(digest).ok_or("not a sha256 digest")?;
        if holds(&self.store.join(hex), hex) {
            return Ok(());
        }
        let body = std::fs::read(self.staging.join(hex)).map_err(|e| e.to_string())?;
        if format!("{:x}", Sha256::digest(&body)) != hex {
            return Err("the staged evidence changed".into());
        }
        write_new(&self.store, hex, &body)
    }

    fn reclaim(&self, keep: &BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(&self.staging) else {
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

fn read(record: &ModuleRecord) -> Result<Body, StepError> {
    let body: Body =
        serde_json::from_value(record.body.clone()).map_err(|e| StepError::Body(e.to_string()))?;
    if body.schema != SCHEMA {
        return Err(StepError::Body(format!("schema {}", body.schema)));
    }
    Ok(body)
}

fn set(record_gen: u64, digest: &str, body: &Body) -> Result<ModuleSet, StepError> {
    Ok(ModuleSet {
        config_digest: digest.to_string(),
        control_generation: record_gen,
        pending_batch: body.pending.as_ref().map(|b| b.dedup.clone()),
        body: serde_json::to_value(body).map_err(|e| StepError::Body(e.to_string()))?,
    })
}

fn expect(record: Option<&ModuleRecord>, epoch: u64) -> ModuleExpect {
    ModuleExpect {
        record_revision: record.map_or(0, |r| r.revision),
        ownership_epoch: epoch,
        config_digest: record.map(|r| r.config_digest.clone()).unwrap_or_default(),
        control_generation: record.map_or(0, |r| r.control_generation),
        pending_batch: record.and_then(|r| r.pending_batch.clone()),
    }
}

/// The record of this configuration, or [`StepError::Unprepared`].
fn prepared(core: &Core, config: &AttentionConfig) -> Result<ModuleRecord, StepError> {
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
    body.outcomes.push(kept);
    let excess = body.outcomes.len().saturating_sub(MAX_OUTCOMES);
    body.outcomes.drain(..excess);
}

/// Settles the pending batch from its original's phase.
fn settle(core: &Core, conv: &ConversationId, body: &mut Body, now: u64) -> Option<Settled> {
    let pending = body.pending.as_ref()?;
    let (_, phase, _) = core.original_by_dedup(conv, &pending.dedup)?;
    let review = review(&phase)?;
    let batch = body.pending.take()?;
    let settled = Settled {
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
    if matches!(review, Review::Dropped | Review::Unreviewed) {
        body.unreconciled.push(settled.clone());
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
fn fold(occ: &mut Occurrence, share: usize, pinner: Option<&dyn Pinner>) -> Result<(), String> {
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
    for s in &sources {
        if let Some(v) = config
            .source(s)
            .and_then(|c| c.instructions_version.as_deref())
        {
            let _ = write!(text, "\nInstructions of {s}: version {v}.");
        }
    }
    for (i, m) in batch.members.iter().enumerate() {
        let _ = write!(text, "\n{}. {}", i + 1, m.text);
    }
    let attachments = batch
        .members
        .iter()
        .filter_map(|m| {
            m.pinned.as_ref().map(|(digest, bytes)| Attachment {
                name: format!("{}-evidence.json", m.source),
                media_type: "application/json".into(),
                bytes: *bytes,
                digest: digest.clone(),
            })
        })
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
fn references(body: &Body) -> BTreeSet<String> {
    body.backlog
        .iter()
        .chain(body.pending.iter().flat_map(|b| &b.members))
        .filter_map(|o| o.pinned.as_ref().map(|(d, _)| d.clone()))
        .chain(
            body.unreconciled
                .iter()
                .flat_map(|u| u.pins.iter().cloned()),
        )
        .collect()
}

/// Hands the pending batch's evidence to the content store.
fn promote(body: &Body, pinner: Option<&dyn Pinner>) {
    let Some(p) = pinner else { return };
    for m in body.pending.iter().flat_map(|b| &b.members) {
        if let Some((digest, _)) = &m.pinned
            && let Err(e) = p.promote(digest)
        {
            eprintln!("daimon-attention: evidence {digest} not handed over: {e}");
        }
    }
}

/// Bytes of a value as the record stores it.
fn size_of<T: serde::Serialize>(v: &T) -> usize {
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
) -> Vec<Occurrence> {
    let Some(sc) = config.source(&o.source) else {
        return Vec::new();
    };
    let mut trial: SourceState = body.sources.get(&sc.id).cloned().unwrap_or_default();
    let mut seq = body.next_seq;
    let gated = gate::observe(&mut trial, sc, o, &mut seq);
    let bytes = size_of(&trial);
    let state = body.sources.entry(sc.id.clone()).or_default();
    if bytes > budget {
        let h = &mut state.health;
        h.last_check_at = Some(o.at);
        h.failures = h.failures.saturating_add(1);
        h.reason = Some(format!(
            "over capacity: its state would take {bytes} bytes of its {budget}-byte share"
        ));
        h.failing_since.get_or_insert(o.at);
        return Vec::new();
    }
    *state = trial;
    body.next_seq = seq;
    gated.occurrences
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
    // A batch admitted by a step that ended before handing its evidence
    // over (a crash after the commit).
    promote(&before, pinner);
    let mut body = before.clone();
    let mut out = Stepped {
        settled: settle(core, &conv, &mut body, now.0),
        ..Stepped::default()
    };
    recheck(core, &conv, &mut body, now.0);
    let budget = config.source_budget();
    let mut occurrences = Vec::new();
    for o in observations {
        occurrences.extend(gate_one(&mut body, config, o, budget));
    }
    {
        let Body {
            sources, next_seq, ..
        } = &mut body;
        for sc in &config.sources {
            let state = sources.entry(sc.id.clone()).or_default();
            occurrences.extend(gate::reminders(state, sc, now.0, next_seq));
            occurrences.extend(gate::slot(state, sc, now.0, next_seq));
        }
    }
    gate::signal_gaps(&mut body, config.backlog);
    let share = config.share();
    for mut occ in occurrences {
        if let Err(reason) = fold(&mut occ, share, pinner)
            && let Some(state) = body.sources.get_mut(&occ.source)
        {
            state.health.partial = Some(reason);
        }
        gate::retain(&mut body, config.backlog, occ);
    }
    if size_of(&body) > RECORD_BUDGET {
        if let Some(p) = pinner {
            p.reclaim(&references(&before));
        }
        return Err(StepError::Body(format!(
            "the record would exceed its {RECORD_BUDGET}-byte budget"
        )));
    }
    let budget_free = body
        .throttled_since
        .is_none_or(|_| charges_in_window(&record, now.0) < config.max_wakes_per_hour as usize);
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
                // A duplicate is the original the core already holds under
                // this dedup (no second charge): the batch is pending on it
                // and settles from its phase.
                if let Some((id, _duplicate)) = done.original {
                    out.admitted = Some((batch.id, id));
                }
                promote(&offered, pinner);
                if let Some(p) = pinner {
                    p.reclaim(&references(&offered));
                }
                return Ok(out);
            }
            Err(e) if matches!(refused(&e), Some(ModuleRefusal::Throttled { .. })) => {
                out.throttled = true;
                body.throttled_since.get_or_insert(now.0);
            }
            Err(e) => {
                if let Some(p) = pinner {
                    p.reclaim(&references(&before));
                }
                return Err(e.into());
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
        p.reclaim(&references(if committed.is_ok() { &body } else { &before }));
    }
    committed?;
    out.committed = true;
    Ok(out)
}

fn charges_in_window(record: &ModuleRecord, now: u64) -> usize {
    record
        .charges
        .iter()
        .filter(|t| t.0.saturating_add(WAKE_WINDOW_MS) > now)
        .count()
}

/// One operator commit on the prepared record (a new control generation).
fn operate(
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
/// generation, once its possible effects were checked: `again` offers it
/// once more as one new occurrence naming its members (front of the
/// backlog, a new key); otherwise it is recorded as reviewed. The new
/// generation.
pub fn reconcile(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    batch: &str,
    again: bool,
    generation: u64,
) -> Result<u64, StepError> {
    operate(core, now, config, epoch, Some(generation), |body| {
        let Some(i) = body.unreconciled.iter().position(|u| u.batch == batch) else {
            return Err(StepError::Body(format!("no unreconciled batch {batch}")));
        };
        let mut u = body.unreconciled.remove(i);
        if again {
            let source = config
                .sources
                .iter()
                .find(|s| {
                    u.members
                        .iter()
                        .any(|k| k.starts_with(&format!("{}{}:", gate::PREFIX, gate::part(&s.id))))
                })
                .map(|s| s.id.clone())
                .ok_or_else(|| StepError::Body("none of its sources is configured".into()))?;
            body.next_seq += 1;
            let mut text = format!(
                "{source} · batch {batch} offered again by the operator after reconciliation; its members were:"
            );
            for k in &u.members {
                let _ = write!(text, "\n    {k}");
            }
            body.backlog.insert(
                0,
                Occurrence {
                    key: format!(
                        "{}{}:n{}:again:{batch}",
                        gate::PREFIX,
                        gate::part(&source),
                        body.next_seq
                    ),
                    source,
                    kind: crate::state::OccurrenceKind::Changed,
                    replaces: None,
                    item: None,
                    severity: None,
                    text,
                    observed_at: now.0,
                    pinned: None,
                    evidence: None,
                },
            );
        }
        u.review = Review::Reviewed;
        u.phase = if again { "offered_again" } else { "reconciled" }.into();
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
        .filter_map(ReportFile::of)
        .map(|r| Box::new(r) as Box<dyn Source>)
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
            let snap = host.call(Box::new(move |core, _| {
                snapshot(core, &c, epoch).map(|s| Stepped {
                    snapshot: Some(s),
                    ..Stepped::default()
                })
            }));
            drop(admitted);
            let snap = match snap {
                None => return,
                Some(Ok(Stepped {
                    snapshot: Some(s), ..
                })) => s,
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
