//! The shared driver (design §5.2, §9.2): one step reads the module record,
//! settles the pending batch from its original's phase, gates the
//! observations into the backlog and, when nothing is pending and the wake
//! budget allows, admits the next batch, all in one conditional
//! `Core::commit_module`. Both entries run the same [`run`] loop, so the
//! wiring cannot fork.
//!
//! Outcomes carry #1797's review semantics: an answered batch is reviewed;
//! one a Stop or a hold interrupted is dropped and its members are offered
//! again (under the next admission number); one that may have had effects
//! without a review (uncertain, reconciliation, unanswered) frees the slot,
//! is kept as unreconciled and raised in health, and is never offered again
//! nor dismissed by age.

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

use crate::config::AttentionConfig;
use crate::gate;
use crate::source::{Observation, ReportFile, Source};
use crate::state::{
    Batch, Body, MAX_OUTCOMES, MAX_UNRECONCILED, Occurrence, Review, SCHEMA, Settled,
};

/// The module's name in the core.
pub const MODULE: &str = "attention";
/// The wake budget's window.
pub const WAKE_WINDOW_MS: u64 = 3_600_000;

/// Keeps evidence that does not fit inline in the core's content store.
pub trait Pinner {
    /// Keeps `body` and gives the attachment that names it by digest.
    fn pin(&self, name: &str, body: &[u8]) -> Result<Attachment, String>;
}

/// A [`Pinner`] writing `<dir>/<hex digest>`, as an entry keeps a received
/// file (for this user only).
#[derive(Debug, Clone)]
pub struct DirPinner(pub PathBuf);

impl Pinner for DirPinner {
    fn pin(&self, name: &str, body: &[u8]) -> Result<Attachment, String> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let hex = format!("{:x}", Sha256::digest(body));
        std::fs::create_dir_all(&self.0).map_err(|e| e.to_string())?;
        let path = self.0.join(&hex);
        if !path.exists() {
            let tmp = self.0.join(format!(".{hex}.tmp"));
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)
                .map_err(|e| e.to_string())?;
            f.write_all(body).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
            std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        }
        Ok(Attachment {
            name: name.to_string(),
            media_type: "application/json".into(),
            bytes: body.len() as u64,
            digest: format!("sha256:{hex}"),
        })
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

/// Creates the record (a state-only commit) or adopts a changed
/// configuration: the state of sources no longer configured is forgotten.
/// The record afterwards.
///
/// # Panics
///
/// Never: the record exists once the commit returned.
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
    let mut body = match &record {
        Some(r) => read(r)?,
        None => Body::new(),
    };
    body.sources
        .retain(|id, _| config.sources.iter().any(|s| &s.id == id));
    body.backlog
        .retain(|o| config.sources.iter().any(|s| s.id == o.source));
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
    Ok(core
        .module_record(&conv, MODULE)
        .expect("committed just now"))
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

/// Settles the pending batch from its original's phase.
fn settle(core: &Core, conv: &ConversationId, body: &mut Body, now: u64) -> Option<Settled> {
    let pending = body.pending.as_ref()?;
    let (_, phase, _) = core.original_by_dedup(conv, &pending.dedup)?;
    let review = review(&phase)?;
    let batch = body.pending.take().expect("pending");
    let settled = Settled {
        batch: batch.id.clone(),
        dedup: batch.dedup.clone(),
        members: batch.members.iter().map(|m| m.key.clone()).collect(),
        review,
        phase: phase.name().to_string(),
        admitted_at: batch.admitted_at,
        settled_at: now,
    };
    match review {
        Review::Dropped => {
            // Offered again, first, under the next admission number.
            let mut members = batch.members;
            members.append(&mut body.backlog);
            body.backlog = members;
            body.redrive = Some((batch.id, batch.admission + 1));
        }
        Review::Unreviewed => {
            body.unreconciled.push(settled.clone());
            if body.unreconciled.len() > MAX_UNRECONCILED {
                body.unreconciled.remove(0);
                body.unreconciled_dropped += 1;
            }
        }
        Review::Reviewed | Review::Resolved => {}
    }
    body.outcomes.push(settled.clone());
    if body.outcomes.len() > MAX_OUTCOMES {
        body.outcomes.remove(0);
    }
    Some(settled)
}

/// Folds an occurrence's evidence into its text within `share` bytes; what
/// does not fit is pinned by digest (or cut, with no pinner).
fn fold(occ: &mut Occurrence, share: usize, pinner: Option<&dyn Pinner>) {
    let Some(evidence) = occ.evidence.take() else {
        return;
    };
    let room = share.saturating_sub(occ.text.len() + 16);
    if evidence.len() <= room {
        occ.text = format!("{}\n    {evidence}", occ.text);
        return;
    }
    let mut end = room.min(evidence.len());
    while !evidence.is_char_boundary(end) {
        end -= 1;
    }
    let head = &evidence[..end];
    match pinner.map(|p| {
        p.pin(
            &format!("{}-evidence.json", occ.source),
            evidence.as_bytes(),
        )
    }) {
        Some(Ok(a)) => {
            occ.text = format!(
                "{}\n    {head}… (whole evidence attached: {})",
                occ.text, a.digest
            );
            occ.pinned = Some((a.digest, a.bytes));
        }
        _ => occ.text = format!("{}\n    {head}… (cut)", occ.text),
    }
}

/// The batch original of these members.
fn batch_original(config: &AttentionConfig, batch: &Batch) -> Incoming {
    let mut sources: Vec<&str> = batch.members.iter().map(|m| m.source.as_str()).collect();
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

fn batch_of(body: &mut Body, members: Vec<Occurrence>, now: u64) -> Batch {
    let mut h = Sha256::new();
    for m in &members {
        h.update(m.key.as_bytes());
        h.update(b"\n");
    }
    let id = format!("{:x}", h.finalize())[..16].to_string();
    let admission = match body.redrive.take() {
        Some((redrive, n)) if redrive == id => n,
        _ => 1,
    };
    Batch {
        dedup: format!("{}batch:{id}:a{admission}", gate::PREFIX),
        id,
        members,
        admitted_at: now,
        admission,
    }
}

/// One step of the module for one conversation, under ownership `epoch`
/// (read by the caller under the admission it holds through this call).
pub fn step(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    observations: &[Observation],
    pinner: Option<&dyn Pinner>,
) -> Result<Stepped, StepError> {
    let conv = conversation(config);
    let record = prepare(core, now, config, epoch)?;
    let before = read(&record)?;
    let mut body = before.clone();
    let mut out = Stepped {
        settled: settle(core, &conv, &mut body, now.0),
        ..Stepped::default()
    };
    let share = config.batch.max_inline_bytes / config.batch.max_items.max(1);
    let mut occurrences = Vec::new();
    for o in observations {
        let Some(sc) = config.source(&o.source) else {
            continue;
        };
        let state = body.sources.entry(sc.id.clone()).or_default();
        occurrences.extend(gate::observe(state, sc, o).occurrences);
    }
    for sc in &config.sources {
        let state = body.sources.entry(sc.id.clone()).or_default();
        occurrences.extend(gate::reminders(state, sc, now.0));
        occurrences.extend(gate::slot(state, sc, now.0));
    }
    gate::signal_gaps(&mut body, config.backlog);
    for mut occ in occurrences {
        fold(&mut occ, share, pinner);
        gate::retain(&mut body, config.backlog, occ);
    }
    let budget_free = body
        .throttled_since
        .is_none_or(|_| charges_in_window(&record, now.0) < config.max_wakes_per_hour as usize);
    if budget_free {
        body.throttled_since = None;
    }
    let tick_due = now.0.saturating_sub(body.last_tick_at) >= config.interval_ms;
    if !body.paused && body.pending.is_none() && !body.backlog.is_empty() && budget_free {
        let mut offered = body.clone();
        let members = gate::drain(&mut offered, config);
        let batch = batch_of(&mut offered, members, now.0);
        let original = batch_original(config, &batch);
        offered.pending = Some(batch.clone());
        offered.last_offer_at = Some(now.0);
        offered.last_tick_at = now.0;
        match core.commit_module(
            now,
            ModuleCommit {
                conversation: conv.clone(),
                module: MODULE.into(),
                expect: expect(Some(&record), epoch),
                ownership_epoch: epoch,
                set: set(record.control_generation, &record.config_digest, &offered)?,
                original: Some(original),
                charge: Some(BudgetCharge {
                    limit: config.max_wakes_per_hour,
                    window_ms: WAKE_WINDOW_MS,
                }),
            },
        ) {
            Ok(done) => {
                out.committed = true;
                if let Some((id, _)) = done.original {
                    out.admitted = Some((batch.id, id));
                }
                return Ok(out);
            }
            Err(e) if matches!(refused(&e), Some(ModuleRefusal::Throttled { .. })) => {
                out.throttled = true;
                body.throttled_since.get_or_insert(now.0);
            }
            Err(e) => return Err(e.into()),
        }
    }
    let mut unchanged = body.clone();
    unchanged.last_tick_at = before.last_tick_at;
    if unchanged == before && !tick_due {
        return Ok(out);
    }
    body.last_tick_at = now.0;
    core.commit_module(
        now,
        ModuleCommit {
            conversation: conv,
            module: MODULE.into(),
            expect: expect(Some(&record), epoch),
            ownership_epoch: epoch,
            set: set(record.control_generation, &record.config_digest, &body)?,
            original: None,
            charge: None,
        },
    )?;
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
    let conv = conversation(config);
    let record = prepare(core, now, config, epoch)?;
    if !pause && generation != Some(record.control_generation) {
        return Err(StepError::Core(CoreError::ModuleRefused(
            ModuleRefusal::StaleControls {
                expected: generation.unwrap_or(0),
                found: record.control_generation,
            },
        )));
    }
    let mut body = read(&record)?;
    body.paused = pause;
    let next = record.control_generation + 1;
    core.commit_module(
        now,
        ModuleCommit {
            conversation: conv,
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

/// Runs the module for these conversations until the host is gone: each
/// tick reads every source (never holding the core), then steps each
/// conversation under the right to write it.
pub fn run(
    host: &dyn CoreCall,
    configs: &[AttentionConfig],
    ownership: &dyn Ownership,
    pinner: Option<&DirPinner>,
    tick: Duration,
) {
    let mut readers: Vec<Vec<Box<dyn Source>>> = configs.iter().map(sources).collect();
    let mut last_read: Vec<u64> = vec![0; configs.len()];
    loop {
        std::thread::sleep(tick);
        for (i, config) in configs.iter().enumerate() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            let observations: Vec<Observation> =
                if now.saturating_sub(last_read[i]) >= config.interval_ms {
                    last_read[i] = now;
                    readers[i].iter_mut().map(|r| r.poll(now)).collect()
                } else {
                    Vec::new()
                };
            let Some(admitted) = ownership.admit(&config.conversation) else {
                continue;
            };
            let config = config.clone();
            let pinner = pinner.cloned();
            let epoch = admitted.epoch;
            let r = host.call(Box::new(move |core, now| {
                step(
                    core,
                    now,
                    &config,
                    epoch,
                    &observations,
                    pinner.as_ref().map(|p| p as &dyn Pinner),
                )
            }));
            drop(admitted);
            match r {
                None => return,
                Some(Err(StepError::Core(CoreError::ModuleRefused(r)))) => {
                    eprintln!("daimon-attention: step refused ({r}); the next tick reads again");
                }
                Some(Err(e)) => eprintln!("daimon-attention: step failed: {e}"),
                Some(Ok(_)) => {}
            }
        }
    }
}
