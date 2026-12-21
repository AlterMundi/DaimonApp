//! Obligation transfer (#1823 P3, design §9.4): an inventory of what one
//! engine's producer holds for a conversation, imported into the other's
//! module record offline (before it polls), verified, and exported back
//! for a reverse transfer. The inventory is bound to the conversation, the
//! held producer, its hold generation and source binding; the receipt in
//! the record adds the owner revision it was imported under. P6b writes the
//! old engine's side of the same schema.
//!
//! - Imported items carry no revision: the first observation that agrees
//!   with the state the inventory gave adopts it silently, so nothing the
//!   old producer offered is offered again; one that disagrees is a
//!   transition like any other.
//! - Batches whose outcome is not known are carried as unreconciled, never
//!   offered again by inference; offers retained and not yet made are
//!   carried into the backlog.
//! - The record's sequence continues from the inventory's, so no key
//!   repeats across the transfer.

use std::collections::BTreeMap;

use daimon_core::Core;
use daimon_core::engine::ModuleCommit;
use daimon_core::ids::{ConversationId, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::config::{AttentionConfig, Severity};
use crate::driver::{MODULE, StepError, prepare};
use crate::state::{
    Body, ItemState, MAX_TRACKED, MAX_UNRECONCILED, Occurrence, OccurrenceKind, Review, Settled,
    Transfer,
};

/// The inventory's schema.
pub const SCHEMA: &str = "daimon.attention-inventory/v1";

/// One conversation's attention obligations, as one engine hands them over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    /// [`SCHEMA`].
    pub schema: String,
    /// The conversation (`CHAT:THREAD`).
    pub conversation: String,
    /// The engine whose producer is held (`old` or `new`).
    pub producer: String,
    /// Its hold generation.
    pub generation: u64,
    /// The source binding it held.
    pub binding: String,
    /// Per configured source.
    #[serde(default)]
    pub sources: BTreeMap<String, SourceInventory>,
    /// The sequence to continue from.
    #[serde(default)]
    pub next_seq: u64,
    /// Batches whose outcome is not known.
    #[serde(default)]
    pub unreconciled: Vec<UnreconciledInventory>,
    /// Offers retained and not yet made.
    #[serde(default)]
    pub offers: Vec<OfferInventory>,
}

/// One source's baseline.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceInventory {
    /// Its items as last reviewed.
    #[serde(default)]
    pub items: Vec<ItemInventory>,
    /// The last schedule slot offered (milliseconds).
    #[serde(default)]
    pub last_slot: Option<u64>,
}

/// One item's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemInventory {
    /// Its scope (as the module's projection names it).
    pub scope: String,
    /// Its id.
    pub id: String,
    /// Open now.
    pub open: bool,
    /// Its severity.
    #[serde(default)]
    pub severity: Option<Severity>,
    /// Its episode.
    #[serde(default)]
    pub episode: u32,
    /// Its transition within the episode.
    #[serde(default)]
    pub transition: u32,
    /// When its episode opened (milliseconds).
    #[serde(default)]
    pub opened_at: u64,
}

/// A batch whose outcome is not known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnreconciledInventory {
    /// Its id.
    pub batch: String,
    /// Its original's dedup key where it was offered.
    pub dedup: String,
    /// Its member keys.
    pub members: Vec<String>,
    /// What is known of it (a phase name).
    pub phase: String,
}

/// An offer retained and not yet made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferInventory {
    /// Its key.
    pub key: String,
    /// Its source.
    pub source: String,
    /// What the conversation reads.
    pub text: String,
}

/// What an import or verify is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The held producer.
    pub producer: String,
    /// Its hold generation.
    pub generation: u64,
    /// The source binding.
    pub binding: String,
    /// The owner revision the receiving engine holds.
    pub owner_revision: u64,
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn body_of(
    core: &Core,
    config: &AttentionConfig,
) -> Result<(Body, daimon_core::model::ModuleRecord), StepError> {
    let record = core
        .module_record(&ConversationId::new(&config.conversation), MODULE)
        .filter(|r| r.config_digest == config.digest())
        .ok_or(StepError::Unprepared)?;
    let body: Body =
        serde_json::from_value(record.body.clone()).map_err(|e| StepError::Body(e.to_string()))?;
    Ok((body, record))
}

fn refuse(why: impl Into<String>) -> StepError {
    StepError::Body(why.into())
}

/// Parses an inventory and checks it against the configuration and the
/// binding.
fn parse(bytes: &[u8], config: &AttentionConfig, b: &Binding) -> Result<Inventory, StepError> {
    let inv: Inventory = serde_json::from_slice(bytes)
        .map_err(|e| refuse(format!("the inventory is not one this version reads: {e}")))?;
    if inv.schema != SCHEMA {
        return Err(refuse(format!("schema {:?}, not {SCHEMA}", inv.schema)));
    }
    if inv.conversation != config.conversation {
        return Err(refuse(format!(
            "the inventory is of {}, not {}",
            inv.conversation, config.conversation
        )));
    }
    if (inv.producer.as_str(), inv.generation, inv.binding.as_str())
        != (b.producer.as_str(), b.generation, b.binding.as_str())
    {
        return Err(refuse(format!(
            "the inventory is bound to {} generation {} binding {}, not {} generation {} binding {}",
            inv.producer, inv.generation, inv.binding, b.producer, b.generation, b.binding
        )));
    }
    for (id, s) in &inv.sources {
        if config.source(id).is_none() {
            return Err(refuse(format!(
                "the inventory names source {id}, not configured"
            )));
        }
        if s.items.len() > MAX_TRACKED {
            return Err(refuse(format!("source {id}: over {MAX_TRACKED} items")));
        }
    }
    if inv.unreconciled.len() > MAX_UNRECONCILED {
        return Err(refuse(format!(
            "over {MAX_UNRECONCILED} unreconciled batches"
        )));
    }
    if let Some(o) = inv
        .offers
        .iter()
        .find(|o| config.source(&o.source).is_none())
    {
        return Err(refuse(format!(
            "an offer of source {}, not configured",
            o.source
        )));
    }
    Ok(inv)
}

/// Imports an inventory into the conversation's record (prepared first),
/// under the owner revision `b.owner_revision` as the ownership epoch: the
/// receipt, unverified. Refused when the record already holds work of its
/// own (pending, backlog, unreconciled) or a verified receipt.
pub fn import(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    bytes: &[u8],
    b: &Binding,
) -> Result<Transfer, StepError> {
    let inv = parse(bytes, config, b)?;
    prepare(core, now, config, b.owner_revision)?;
    let (mut body, record) = body_of(core, config)?;
    if body
        .transfer
        .as_ref()
        .is_some_and(|t| t.verified_at.is_some())
    {
        return Err(refuse("the record already holds a verified transfer"));
    }
    if body.pending.is_some() || !body.backlog.is_empty() || !body.unreconciled.is_empty() {
        return Err(refuse("the record already holds attention work of its own"));
    }
    for (id, s) in &inv.sources {
        let state = body.sources.entry(id.clone()).or_default();
        state.items = s
            .items
            .iter()
            .map(|i| {
                (
                    format!("{}\n{}", i.scope, i.id),
                    ItemState {
                        scope: i.scope.clone(),
                        id: i.id.clone(),
                        revision: String::new(),
                        open: i.open,
                        episode: i.episode.max(u32::from(i.open)),
                        transition: i.transition.max(u32::from(i.open)),
                        severity: i.severity,
                        opened_at: i.opened_at,
                        seen_at: now.0,
                        reminders: 0,
                    },
                )
            })
            .collect();
        state.last_slot = s.last_slot;
        if serde_json::to_vec(state).map_or(usize::MAX, |v| v.len()) > config.source_budget() {
            return Err(refuse(format!("source {id}: over its share of the record")));
        }
    }
    body.next_seq = body.next_seq.max(inv.next_seq);
    body.unreconciled = inv
        .unreconciled
        .iter()
        .map(|u| Settled {
            batch: u.batch.clone(),
            dedup: u.dedup.clone(),
            members: u.members.clone(),
            size: u.members.len(),
            pins: Vec::new(),
            review: Review::Unreviewed,
            phase: u.phase.clone(),
            admitted_at: 0,
            settled_at: now.0,
        })
        .collect();
    body.backlog = inv
        .offers
        .iter()
        .map(|o| Occurrence {
            key: o.key.clone(),
            source: o.source.clone(),
            kind: OccurrenceKind::Changed,
            replaces: None,
            item: None,
            severity: None,
            text: o.text.clone(),
            observed_at: now.0,
            pinned: None,
            evidence: None,
        })
        .collect();
    let receipt = Transfer {
        producer: b.producer.clone(),
        generation: b.generation,
        binding: b.binding.clone(),
        owner_revision: b.owner_revision,
        digest: digest(bytes),
        imported_at: now.0,
        verified_at: None,
    };
    body.transfer = Some(receipt.clone());
    commit(core, now, config, &record, b.owner_revision, &body)?;
    Ok(receipt)
}

fn commit(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    record: &daimon_core::model::ModuleRecord,
    epoch: u64,
    body: &Body,
) -> Result<(), StepError> {
    core.commit_module(
        now,
        ModuleCommit {
            conversation: ConversationId::new(&config.conversation),
            module: MODULE.into(),
            expect: daimon_core::engine::ModuleExpect {
                record_revision: record.revision,
                ownership_epoch: epoch,
                config_digest: record.config_digest.clone(),
                control_generation: record.control_generation,
                pending_batch: record.pending_batch.clone(),
            },
            ownership_epoch: epoch,
            set: daimon_core::engine::ModuleSet {
                config_digest: record.config_digest.clone(),
                control_generation: record.control_generation,
                pending_batch: body.pending.as_ref().map(|p| p.dedup.clone()),
                body: serde_json::to_value(body).map_err(|e| StepError::Body(e.to_string()))?,
            },
            original: None,
            charge: None,
        },
    )?;
    Ok(())
}

/// What `verify` found: clean, or each discrepancy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verified {
    /// Whether the record holds exactly the inventory, bound as expected.
    pub clean: bool,
    /// What differs.
    pub discrepancies: Vec<String>,
    /// The receipt (verified when clean).
    pub transfer: Option<Transfer>,
}

/// Verifies that the record holds exactly the inventory `bytes`, bound to
/// `b`: the digest, the binding and owner revision, every item's state and
/// every slot, unreconciled batch and offer. When clean, the receipt is
/// marked verified (a commit); otherwise nothing is written.
pub fn verify(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    bytes: &[u8],
    b: &Binding,
) -> Result<Verified, StepError> {
    let inv = parse(bytes, config, b)?;
    let (mut body, record) = body_of(core, config)?;
    let mut d = Vec::new();
    match &body.transfer {
        None => d.push("no inventory was imported".to_string()),
        Some(t) => {
            if t.digest != digest(bytes) {
                d.push("the inventory differs from the one imported".into());
            }
            if (
                t.producer.as_str(),
                t.generation,
                t.binding.as_str(),
                t.owner_revision,
            ) != (
                b.producer.as_str(),
                b.generation,
                b.binding.as_str(),
                b.owner_revision,
            ) {
                d.push(format!(
                    "imported for {} generation {} binding {} at owner revision {}",
                    t.producer, t.generation, t.binding, t.owner_revision
                ));
            }
        }
    }
    for (id, s) in &inv.sources {
        let state = body.sources.get(id).cloned().unwrap_or_default();
        if state.last_slot != s.last_slot {
            d.push(format!(
                "source {id}: last slot {:?}, not {:?}",
                state.last_slot, s.last_slot
            ));
        }
        for i in &s.items {
            match state.items.get(&format!("{}\n{}", i.scope, i.id)) {
                Some(have) if have.open == i.open => {}
                Some(_) => d.push(format!(
                    "source {id}: item {} {} in another state",
                    i.scope, i.id
                )),
                None => d.push(format!("source {id}: item {} {} missing", i.scope, i.id)),
            }
        }
    }
    for u in &inv.unreconciled {
        if !body
            .unreconciled
            .iter()
            .any(|h| h.batch == u.batch && h.members == u.members)
        {
            d.push(format!("unreconciled batch {} missing", u.batch));
        }
    }
    for o in &inv.offers {
        if !body.backlog.iter().any(|h| h.key == o.key) {
            d.push(format!("offer {} missing", o.key));
        }
    }
    if body.next_seq < inv.next_seq {
        d.push("the sequence is behind the inventory's".into());
    }
    if !d.is_empty() {
        return Ok(Verified {
            clean: false,
            discrepancies: d,
            transfer: body.transfer,
        });
    }
    if let Some(t) = body.transfer.as_mut() {
        t.verified_at.get_or_insert(now.0);
    }
    commit(core, now, config, &record, b.owner_revision, &body)?;
    Ok(Verified {
        clean: true,
        discrepancies: Vec::new(),
        transfer: body.transfer,
    })
}

/// The record as an inventory for a reverse transfer, bound to the hold the
/// exporting engine publishes. Refused while a batch is pending (its
/// outcome comes first).
pub fn export(
    core: &Core,
    config: &AttentionConfig,
    producer: &str,
    generation: u64,
    binding: &str,
) -> Result<Inventory, StepError> {
    let (body, _) = body_of(core, config)?;
    if body.pending.is_some() {
        return Err(refuse("a batch is pending: settle it first"));
    }
    Ok(Inventory {
        schema: SCHEMA.into(),
        conversation: config.conversation.clone(),
        producer: producer.into(),
        generation,
        binding: binding.into(),
        sources: body
            .sources
            .iter()
            .map(|(id, s)| {
                (
                    id.clone(),
                    SourceInventory {
                        items: s
                            .items
                            .values()
                            .map(|i| ItemInventory {
                                scope: i.scope.clone(),
                                id: i.id.clone(),
                                open: i.open,
                                severity: i.severity,
                                episode: i.episode,
                                transition: i.transition,
                                opened_at: i.opened_at,
                            })
                            .collect(),
                        last_slot: s.last_slot,
                    },
                )
            })
            .collect(),
        next_seq: body.next_seq,
        unreconciled: body
            .unreconciled
            .iter()
            .map(|u| UnreconciledInventory {
                batch: u.batch.clone(),
                dedup: u.dedup.clone(),
                members: u.members.clone(),
                phase: u.phase.clone(),
            })
            .collect(),
        offers: body
            .backlog
            .iter()
            .map(|o| OfferInventory {
                key: o.key.clone(),
                source: o.source.clone(),
                text: o.text.clone(),
            })
            .collect(),
    })
}

/// Gives the transfer back (a reverse move begins): only while paused with
/// nothing pending, at the current control generation. The receipt's
/// verification is cleared, so attention cannot start again on it without a
/// new import and verify. The new generation.
pub fn give_back(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    generation: u64,
) -> Result<u64, StepError> {
    crate::driver::operate(core, now, config, epoch, Some(generation), |body| {
        if !body.paused || body.pending.is_some() {
            return Err(refuse("pause attention and let its batch settle first"));
        }
        match body.transfer.as_mut() {
            Some(t) => t.verified_at = None,
            None => return Err(refuse("no transfer to give back")),
        }
        Ok(())
    })
}

/// The receipt of the conversation's record, if any.
pub fn receipt(core: &Core, config: &AttentionConfig) -> Option<Transfer> {
    body_of(core, config).ok().and_then(|(b, _)| b.transfer)
}
