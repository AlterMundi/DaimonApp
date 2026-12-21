//! Obligation transfer (#1823 P3, design §9.4): an inventory of what one
//! engine's producer holds for a conversation, imported into the other's
//! module record offline (before it polls), verified, and exported back for
//! a reverse transfer. The inventory is bound to the conversation, the held
//! producer, its hold generation and source binding; the receipt in the
//! record adds the owner revision it was imported under and the configured
//! sources it was imported for. P6b writes the old engine's side of the
//! same schema.
//!
//! Review #1857 shaped this version (`v2`):
//!
//! - **A refused import changes nothing.** The whole inventory is checked
//!   before anything is written (every configured source named, explicit
//!   empty baselines, no repeated identity, every bound of the
//!   configuration, every attachment present and verified), and the import
//!   is one conditional commit that also adopts the configuration and binds
//!   the receipt to its sources' digest. `verify` compares the record with
//!   the normalized inventory field by field.
//! - **The first read loses nothing.** Each item carries the significant
//!   revision the other engine last offered (`ObservedItem::revision`), its
//!   episode, transition, opening instant and reminders: an unchanged
//!   baseline stays silent, a change between the export and the first read
//!   is a transition, and no reminder is offered early.
//! - **Obligations travel whole.** Offers keep every field of an
//!   occurrence, unreconciled batches every field of their record (pins and
//!   the kept payload included), sources their unsignalled gap and
//!   collection fields, and the record its pause, control generation and
//!   the wake charges of the current window; every file the work names is
//!   carried in a manifest of digests with its bytes beside the inventory.
//! - **The way back.** `give_back` retires the receipt (it never authorizes
//!   again) and keeps the work; `export` then writes it as a reverse
//!   inventory and records its digest. Only a forward import that names
//!   that digest as the one it `retires` (the other engine imported and
//!   verified it, then handed the work forward again) replaces the work
//!   held; nothing else does.

use std::collections::{BTreeMap, BTreeSet};

use daimon_core::Core;
use daimon_core::engine::ModuleCommit;
use daimon_core::ids::{ConversationId, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::config::{AttentionConfig, Severity};
use crate::driver::{
    MODULE, Pinner, StepError, WAKE_WINDOW_MS, expect, operate, prepared, read, references, set,
    size_of,
};
use crate::gate::{self, identity};
use crate::state::{
    Body, Gap, GivenBack, ItemState, MAX_TRACKED, MAX_UNRECONCILED, Occurrence, OccurrenceKind,
    Settled, SourceState, Transfer,
};

/// The inventory's schema.
pub const SCHEMA: &str = "daimon.attention-inventory/v2";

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
    /// The digest of the reverse inventory this forward one retires: the
    /// other engine imported and verified it and hands its work forward
    /// again here. Required when the receiving record holds work it gave
    /// back.
    #[serde(default)]
    pub retires: Option<String>,
    /// Every configured source, by id (an empty baseline is explicit).
    pub sources: BTreeMap<String, SourceInventory>,
    /// The sequence to continue from.
    pub next_seq: u64,
    /// Paused by the operator.
    #[serde(default)]
    pub paused: bool,
    /// The operator controls' generation.
    #[serde(default)]
    pub control_generation: u64,
    /// Wake charges of the current window (milliseconds).
    #[serde(default)]
    pub charges: Vec<u64>,
    /// Batches whose outcome is not known, whole.
    #[serde(default)]
    pub unreconciled: Vec<Settled>,
    /// Offers retained and not yet made, whole, in order.
    #[serde(default)]
    pub offers: Vec<Occurrence>,
    /// Every file the work names, by digest; the bytes travel beside the
    /// inventory.
    #[serde(default)]
    pub attachments: Vec<AttachmentInventory>,
}

/// One source's baseline.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceInventory {
    /// Its items as last offered.
    #[serde(default)]
    pub items: Vec<ItemInventory>,
    /// The last schedule slot offered (milliseconds).
    #[serde(default)]
    pub last_slot: Option<u64>,
    /// Occurrences lost to a full share, not yet signalled.
    #[serde(default)]
    pub gap: Option<Gap>,
    /// The fields seen holding a collection.
    #[serde(default)]
    pub collections: BTreeSet<String>,
    /// A Matrix inbox's cursor and per-message obligations (#1823 P4):
    /// required for an inbox source, refused on any other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<crate::inbox::InboxInventory>,
}

/// One item's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemInventory {
    /// Its scope (as the module's projection names it).
    pub scope: String,
    /// Its id.
    pub id: String,
    /// The significant revision last offered (`ObservedItem::revision`).
    pub revision: String,
    /// Open now.
    pub open: bool,
    /// Its severity.
    #[serde(default)]
    pub severity: Option<Severity>,
    /// Its episode.
    pub episode: u32,
    /// Its transition within the episode.
    pub transition: u32,
    /// When its episode opened (milliseconds).
    pub opened_at: u64,
    /// Reminders offered in this episode.
    #[serde(default)]
    pub reminders: u64,
}

/// A file the work names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentInventory {
    /// `sha256:<hex>`.
    pub digest: String,
    /// Its size.
    pub bytes: u64,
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

/// The `sha256:` digest of an inventory document.
pub fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn refuse(why: impl Into<String>) -> StepError {
    StepError::Refused(why.into())
}

fn conversation(config: &AttentionConfig) -> ConversationId {
    ConversationId::new(&config.conversation)
}

/// Parses an inventory and checks its binding.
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
    Ok(inv)
}

/// The sequence numbers the module's keys carry (`…:n<seq>:…`).
fn seq_of(key: &str) -> Option<u64> {
    key.strip_prefix(gate::PREFIX)?
        .split(':')
        .find_map(|p| p.strip_prefix('n').and_then(|n| n.parse().ok()))
}

/// The digests the work of an inventory names.
fn named(inv: &Inventory) -> BTreeSet<String> {
    inv.offers
        .iter()
        .filter_map(|o| o.pinned.as_ref().map(|(d, _)| d.clone()))
        .chain(inv.unreconciled.iter().flat_map(|u| {
            u.pins
                .iter()
                .cloned()
                .chain(u.payload.iter().map(|(d, _)| d.clone()))
        }))
        .collect()
}

fn is_digest(d: &str) -> bool {
    d.strip_prefix("sha256:")
        .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Checks the whole inventory against the configuration before anything is
/// written (review #1857 §1).
#[allow(clippy::too_many_lines)]
fn check(inv: &Inventory, config: &AttentionConfig, now: u64) -> Result<(), StepError> {
    let configured: BTreeSet<&str> = config.sources.iter().map(|s| s.id.as_str()).collect();
    let named_sources: BTreeSet<&str> = inv.sources.keys().map(String::as_str).collect();
    if let Some(id) = named_sources.difference(&configured).next() {
        return Err(refuse(format!(
            "the inventory names source {id}, not configured"
        )));
    }
    if let Some(id) = configured.difference(&named_sources).next() {
        return Err(refuse(format!(
            "the inventory has no baseline for source {id} (an empty one is explicit)"
        )));
    }
    for (id, s) in &inv.sources {
        let is_inbox = crate::inbox::is_inbox(config, id);
        match (&s.inbox, config.source(id)) {
            (Some(i), Some(sc)) if is_inbox => {
                crate::inbox::check(sc, i, &inv.offers, &inv.unreconciled).map_err(refuse)?;
            }
            (None, _) if is_inbox => {
                return Err(refuse(format!(
                    "source {id} is a Matrix inbox: its inbox baseline is explicit (its cursor, even with no messages)"
                )));
            }
            (Some(_), _) => {
                return Err(refuse(format!(
                    "source {id} is not a Matrix inbox but the inventory gives it one"
                )));
            }
            (None, _) => {}
        }
        if s.items.len() > MAX_TRACKED {
            return Err(refuse(format!("source {id}: over {MAX_TRACKED} items")));
        }
        let mut seen = BTreeSet::new();
        for i in &s.items {
            if !seen.insert(identity(&i.scope, &i.id)) {
                return Err(refuse(format!(
                    "source {id}: item {} {} is named twice",
                    i.scope, i.id
                )));
            }
            if i.revision.is_empty() || i.revision.len() > 64 {
                return Err(refuse(format!(
                    "source {id}: item {} {} needs its significant revision",
                    i.scope, i.id
                )));
            }
            if i.open && (i.episode == 0 || i.transition == 0 || i.opened_at == 0) {
                return Err(refuse(format!(
                    "source {id}: open item {} {} needs its episode, transition and opening instant",
                    i.scope, i.id
                )));
            }
            if i.opened_at > now {
                return Err(refuse(format!(
                    "source {id}: item {} {} opened in the future",
                    i.scope, i.id
                )));
            }
        }
        if let Some(g) = &s.gap
            && (g.count == 0 || g.from > g.to)
        {
            return Err(refuse(format!("source {id}: an empty or inverted gap")));
        }
    }
    if inv.unreconciled.len() > MAX_UNRECONCILED {
        return Err(refuse(format!(
            "over {MAX_UNRECONCILED} unreconciled batches"
        )));
    }
    let mut keys = BTreeSet::new();
    let mut batches = BTreeSet::new();
    let mut max_seq = 0;
    for u in &inv.unreconciled {
        if !batches.insert(u.batch.as_str()) {
            return Err(refuse(format!(
                "unreconciled batch {} is named twice",
                u.batch
            )));
        }
        if u.members.is_empty() || u.members.len() > 64 {
            return Err(refuse(format!(
                "unreconciled batch {} has no members or too many",
                u.batch
            )));
        }
        for m in &u.members {
            if !keys.insert(m.clone()) {
                return Err(refuse(format!("key {m} is named twice")));
            }
            max_seq = max_seq.max(seq_of(m).unwrap_or(0));
        }
    }
    let share = config.share();
    let mut per_source: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for o in &inv.offers {
        if config.source(&o.source).is_none() {
            return Err(refuse(format!(
                "an offer of source {}, not configured",
                o.source
            )));
        }
        if !keys.insert(o.key.clone()) {
            return Err(refuse(format!("key {} is named twice", o.key)));
        }
        max_seq = max_seq.max(seq_of(&o.key).unwrap_or(0));
        // Every member fits its share, so the assembled prompt never
        // exceeds the batch's limit (the driver measures it again).
        if o.text.len() > share {
            return Err(refuse(format!(
                "offer {} is {} bytes, over its {share}-byte share of a batch",
                o.key,
                o.text.len()
            )));
        }
        if o.kind != OccurrenceKind::Gap {
            let e = per_source.entry(o.source.as_str()).or_default();
            e.0 += 1;
            e.1 += o.bytes();
        }
    }
    for (source, (count, bytes)) in per_source {
        if count > config.backlog.max_items || bytes > config.backlog.max_bytes {
            return Err(refuse(format!(
                "source {source}: {count} offers of {bytes} bytes exceed its backlog share"
            )));
        }
    }
    if inv.next_seq < max_seq {
        return Err(refuse(format!(
            "the sequence {} is behind key number {max_seq}",
            inv.next_seq
        )));
    }
    let manifest: BTreeSet<&str> = inv.attachments.iter().map(|a| a.digest.as_str()).collect();
    if manifest.len() != inv.attachments.len() {
        return Err(refuse("an attachment is listed twice"));
    }
    if let Some(a) = inv.attachments.iter().find(|a| !is_digest(&a.digest)) {
        return Err(refuse(format!(
            "attachment {} is not a sha256 digest",
            a.digest
        )));
    }
    let names = named(inv);
    if let Some(d) = names.iter().find(|d| !manifest.contains(d.as_str())) {
        return Err(refuse(format!(
            "the work names {d}, absent from the attachment manifest"
        )));
    }
    if let Some(d) = manifest.iter().find(|d| !names.contains(**d)) {
        return Err(refuse(format!("attachment {d} is named by no work")));
    }
    Ok(())
}

fn item_state(i: &ItemInventory, now: u64) -> ItemState {
    ItemState {
        scope: i.scope.clone(),
        id: i.id.clone(),
        revision: i.revision.clone(),
        open: i.open,
        episode: i.episode,
        transition: i.transition,
        severity: i.severity,
        opened_at: i.opened_at,
        seen_at: now,
        reminders: i.reminders,
    }
}

fn item_inventory(i: &ItemState) -> ItemInventory {
    ItemInventory {
        scope: i.scope.clone(),
        id: i.id.clone(),
        revision: i.revision.clone(),
        open: i.open,
        severity: i.severity,
        episode: i.episode,
        transition: i.transition,
        opened_at: i.opened_at,
        reminders: i.reminders,
    }
}

fn source_inventory(s: &SourceState) -> SourceInventory {
    SourceInventory {
        items: s.items.values().map(item_inventory).collect(),
        last_slot: s.last_slot,
        gap: s.gap.clone(),
        collections: s.collections.clone(),
        inbox: None,
    }
}

/// The inventory's items in the record's order (by tracked identity).
fn normalized(s: &SourceInventory) -> SourceInventory {
    let mut items = s.items.clone();
    items.sort_by_key(|i| identity(&i.scope, &i.id));
    SourceInventory {
        items,
        inbox: None,
        ..s.clone()
    }
}

/// Whether the record may take this inventory, and why not.
fn may_replace(body: &Body, inv: &Inventory) -> Result<(), StepError> {
    if body.pending.is_some() {
        return Err(refuse("a batch is pending in the record: settle it first"));
    }
    let work =
        !body.backlog.is_empty() || !body.unreconciled.is_empty() || crate::inbox::open_work(body);
    match &body.transfer {
        Some(t) if t.given_back.is_some() => {
            let exported = t.given_back.as_ref().and_then(|g| g.exported.as_deref());
            match (exported, inv.retires.as_deref()) {
                (Some(d), Some(r)) if d == r => Ok(()),
                (None, _) if work => Err(refuse(
                    "the work given back is held here: export it first, then import the inventory that retires it",
                )),
                (None, _) => Ok(()),
                (Some(d), _) => Err(refuse(format!(
                    "the work given back is held here until a forward inventory retires its export {d}"
                ))),
            }
        }
        Some(t) if t.verified_at.is_some() => {
            Err(refuse("the record already holds a verified transfer"))
        }
        None if work => Err(refuse("the record already holds attention work of its own")),
        // A never-verified import (never active) may be replaced.
        Some(_) | None => Ok(()),
    }
}

/// Imports an inventory into the conversation's record under the owner
/// revision `b.owner_revision` as the ownership epoch, in one conditional
/// commit that also adopts the configuration: the receipt, unverified. The
/// whole inventory is checked first; a refusal writes nothing. `files`
/// gives the bytes of each attachment by digest (staged for the
/// conversation, verified, before the commit).
pub fn import(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    bytes: &[u8],
    b: &Binding,
    files: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    pinner: &dyn Pinner,
) -> Result<Transfer, StepError> {
    let inv = parse(bytes, config, b)?;
    check(&inv, config, now.0)?;
    let conv = conversation(config);
    let record = core.module_record(&conv, MODULE);
    let base = match &record {
        Some(r) => read(r)?,
        None => Body::new(),
    };
    may_replace(&base, &inv)?;
    if let Some(r) = &inv.retires
        && base
            .transfer
            .as_ref()
            .and_then(|t| t.given_back.as_ref())
            .and_then(|g| g.exported.as_ref())
            != Some(r)
    {
        return Err(refuse(format!(
            "the inventory retires {r}, which this record did not export"
        )));
    }
    let owner = config.conversation.as_str();
    for a in &inv.attachments {
        let body = files(&a.digest).map_err(|e| refuse(format!("attachment {}: {e}", a.digest)))?;
        if digest(&body) != a.digest || body.len() as u64 != a.bytes {
            return Err(refuse(format!(
                "attachment {} does not hold what the manifest says",
                a.digest
            )));
        }
        let staged = pinner
            .stage(owner, "transferred", &body)
            .map_err(|e| refuse(format!("attachment {}: {e}", a.digest)))?;
        if staged.digest != a.digest {
            return Err(refuse(format!(
                "attachment {} staged differently",
                a.digest
            )));
        }
    }
    let mut inboxes = BTreeMap::new();
    for (id, s) in &inv.sources {
        if let (Some(i), Some(sc)) = (&s.inbox, config.source(id)) {
            inboxes.insert(
                id.clone(),
                crate::inbox::import(sc, i, now.0, owner, pinner).map_err(refuse)?,
            );
        }
    }
    let mut body = base;
    for (id, s) in &inv.sources {
        body.sources.insert(
            id.clone(),
            SourceState {
                items: s
                    .items
                    .iter()
                    .map(|i| (identity(&i.scope, &i.id), item_state(i, now.0)))
                    .collect(),
                health: crate::state::SourceHealth::default(),
                last_slot: s.last_slot,
                gap: s.gap.clone(),
                backlog_full: s.gap.is_some(),
                collections: s.collections.clone(),
                inbox: inboxes.remove(id),
            },
        );
    }
    body.next_seq = body.next_seq.max(inv.next_seq);
    body.unreconciled.clone_from(&inv.unreconciled);
    body.backlog.clone_from(&inv.offers);
    body.pending = None;
    body.paused = inv.paused;
    body.throttled_since = None;
    body.drained_after = None;
    body.imported_charges = inv
        .charges
        .iter()
        .copied()
        .filter(|t| t.saturating_add(WAKE_WINDOW_MS) > now.0)
        .collect();
    let receipt = Transfer {
        producer: b.producer.clone(),
        generation: b.generation,
        binding: b.binding.clone(),
        owner_revision: b.owner_revision,
        digest: digest(bytes),
        imported_at: now.0,
        verified_at: None,
        sources_digest: config.sources_digest(),
        given_back: None,
    };
    body.transfer = Some(receipt.clone());
    if size_of(&body) > config.record_limit() {
        return Err(refuse("the inventory does not fit the module record"));
    }
    let generation = record
        .as_ref()
        .map_or(0, |r| r.control_generation)
        .max(inv.control_generation);
    core.commit_module(
        now,
        ModuleCommit {
            conversation: conv,
            module: MODULE.into(),
            expect: expect(record.as_ref(), b.owner_revision),
            ownership_epoch: b.owner_revision,
            set: set(generation, &config.digest(), &body)?,
            original: None,
            charge: None,
        },
    )?;
    pinner.reclaim(owner, &references(&body));
    Ok(receipt)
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

fn differs<T: PartialEq + std::fmt::Debug>(d: &mut Vec<String>, what: &str, have: &T, want: &T) {
    if have != want {
        d.push(format!(
            "{what}: the record holds {have:?}, the inventory {want:?}"
        ));
    }
}

/// Verifies that the record holds exactly the inventory `bytes`, bound to
/// `b` and to the configured sources: the digest, the binding, owner
/// revision and sources, then every source's items (every field), slot, gap
/// and collection fields, every unreconciled batch and offer (every field),
/// the pause, and every attachment readable and verified. When clean, the
/// receipt is marked verified (a commit); otherwise nothing is written. A
/// receipt given back never verifies again.
pub fn verify(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    bytes: &[u8],
    b: &Binding,
    pinner: &dyn Pinner,
) -> Result<Verified, StepError> {
    let inv = parse(bytes, config, b)?;
    check(&inv, config, now.0)?;
    let record = prepared(core, config)?;
    let mut body = read(&record)?;
    let mut d = Vec::new();
    match &body.transfer {
        None => d.push("no inventory was imported".to_string()),
        Some(t) => {
            if t.given_back.is_some() {
                d.push("the transfer was given back: a fresh transfer is required".into());
            }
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
            if t.sources_digest != config.sources_digest() {
                d.push("imported for other sources than the configured ones".into());
            }
        }
    }
    for (id, s) in &inv.sources {
        let have = body
            .sources
            .get(id)
            .map(source_inventory)
            .unwrap_or_default();
        differs(&mut d, &format!("source {id}"), &have, &normalized(s));
        if let Some(want) = &s.inbox {
            let have = match body.sources.get(id).and_then(|s| s.inbox.as_ref()) {
                None => Err("its inbox is missing".to_string()),
                Some(i) => {
                    crate::inbox::export(i, &body.unreconciled, &config.conversation, pinner)
                }
            };
            match have {
                Ok(have) => differs(
                    &mut d,
                    &format!("source {id}'s inbox"),
                    &have,
                    &crate::inbox::normalized(want),
                ),
                Err(e) => d.push(format!("source {id}'s inbox: {e}")),
            }
        }
    }
    differs(
        &mut d,
        "unreconciled",
        &body.unreconciled,
        &inv.unreconciled,
    );
    differs(&mut d, "offers", &body.backlog, &inv.offers);
    differs(&mut d, "pause", &body.paused, &inv.paused);
    if body.pending.is_some() {
        d.push("a batch is pending".into());
    }
    if record.control_generation < inv.control_generation {
        d.push("the control generation is behind the inventory's".into());
    }
    if body.next_seq < inv.next_seq {
        d.push("the sequence is behind the inventory's".into());
    }
    if body
        .imported_charges
        .iter()
        .any(|t| !inv.charges.contains(t))
    {
        d.push("a wake charge the inventory does not hold".into());
    }
    for a in &inv.attachments {
        if let Err(e) = pinner.content(&config.conversation, &a.digest) {
            d.push(format!("attachment {} is not kept: {e}", a.digest));
        }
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
    core.commit_module(
        now,
        ModuleCommit {
            conversation: conversation(config),
            module: MODULE.into(),
            expect: expect(Some(&record), b.owner_revision),
            ownership_epoch: b.owner_revision,
            set: set(record.control_generation, &record.config_digest, &body)?,
            original: None,
            charge: None,
        },
    )?;
    Ok(Verified {
        clean: true,
        discrepancies: Vec::new(),
        transfer: body.transfer,
    })
}

/// A reverse inventory and the files it names.
#[derive(Debug, Clone)]
pub struct Exported {
    /// The document, as written.
    pub bytes: Vec<u8>,
    /// Its digest (recorded in the record: the one a forward import must
    /// retire).
    pub digest: String,
    /// Each attachment's bytes by digest.
    pub files: BTreeMap<String, Vec<u8>>,
}

/// The record's work as an inventory for a reverse transfer, bound to the
/// hold the exporting engine publishes: only once the transfer was given
/// back (paused, settled), with every file it names read back verified.
/// Refused by name when something cannot be represented (work of a source
/// no longer configured, a file no longer kept). Its digest is recorded,
/// under `epoch`, as the export a forward import must retire. Exporting
/// again gives the same document.
#[allow(clippy::too_many_arguments)]
pub fn export(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    producer: &str,
    generation: u64,
    binding: &str,
    pinner: &dyn Pinner,
) -> Result<Exported, StepError> {
    let record = prepared(core, config)?;
    let mut body = read(&record)?;
    let given = body
        .transfer
        .as_ref()
        .and_then(|t| t.given_back.clone())
        .ok_or_else(|| refuse("give the transfer back first (paused, settled)"))?;
    if body.pending.is_some() {
        return Err(refuse("a batch is pending: settle it first"));
    }
    for (id, s) in &body.sources {
        let work = s.items.values().any(|i| i.open)
            || s.gap.is_some()
            || s.inbox.is_some()
            || body.backlog.iter().any(|o| &o.source == id);
        if config.source(id).is_none() && work {
            return Err(refuse(format!(
                "source {id} is no longer configured but holds work: it cannot be represented"
            )));
        }
    }
    let mut files = BTreeMap::new();
    let owner = config.conversation.as_str();
    let mut work_digests: BTreeSet<String> = BTreeSet::new();
    for o in &body.backlog {
        if let Some((d, _)) = &o.pinned {
            work_digests.insert(d.clone());
        }
    }
    for u in &body.unreconciled {
        work_digests.extend(u.pins.iter().cloned());
        work_digests.extend(u.payload.iter().map(|(d, _)| d.clone()));
    }
    for d in &work_digests {
        let bytes = pinner
            .content(owner, d)
            .map_err(|e| refuse(format!("evidence {d} cannot be carried: {e}")))?;
        files.insert(d.clone(), bytes);
    }
    let mut inboxes = BTreeMap::new();
    for c in &config.sources {
        if let Some(i) = body.sources.get(&c.id).and_then(|s| s.inbox.as_ref()) {
            let carried = crate::inbox::export(i, &body.unreconciled, owner, pinner)
                .map_err(|e| refuse(format!("source {}'s inbox cannot be carried: {e}", c.id)))?;
            inboxes.insert(c.id.clone(), carried);
        } else if crate::inbox::is_inbox(config, &c.id) {
            return Err(refuse(format!(
                "source {} is a Matrix inbox with no cursor in the record: nothing to carry it from",
                c.id
            )));
        }
    }
    // The charges of the window at the give-back: the document does not
    // change with the hour it is exported in.
    let mut charges: Vec<u64> = record
        .charges
        .iter()
        .map(|t| t.0)
        .chain(body.imported_charges.iter().copied())
        .filter(|t| t.saturating_add(WAKE_WINDOW_MS) > given.at)
        .collect();
    charges.sort_unstable();
    let inv = Inventory {
        schema: SCHEMA.into(),
        conversation: config.conversation.clone(),
        producer: producer.into(),
        generation,
        binding: binding.into(),
        retires: None,
        sources: config
            .sources
            .iter()
            .map(|c| {
                let mut s = body
                    .sources
                    .get(&c.id)
                    .map(source_inventory)
                    .unwrap_or_default();
                s.inbox = inboxes.remove(&c.id);
                (c.id.clone(), s)
            })
            .collect(),
        next_seq: body.next_seq,
        paused: body.paused,
        control_generation: record.control_generation,
        charges,
        unreconciled: body.unreconciled.clone(),
        offers: body.backlog.clone(),
        attachments: files
            .iter()
            .map(|(d, b)| AttachmentInventory {
                digest: d.clone(),
                bytes: b.len() as u64,
            })
            .collect(),
    };
    let bytes = serde_json::to_vec_pretty(&inv).map_err(|e| StepError::Body(e.to_string()))?;
    let d = digest(&bytes);
    if given.exported.as_deref() != Some(d.as_str()) {
        if let Some(GivenBack { exported, .. }) =
            body.transfer.as_mut().and_then(|t| t.given_back.as_mut())
        {
            *exported = Some(d.clone());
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
    }
    Ok(Exported {
        bytes,
        digest: d,
        files,
    })
}

/// Gives the transfer back (a reverse move begins): only while active,
/// paused, with nothing pending, at the current control generation. The
/// receipt is retired in the same commit (it never authorizes again, and a
/// step or control under it is refused from then on); the work stays until
/// a forward import retires its export. The new generation.
pub fn give_back(
    core: &mut Core,
    now: Timestamp,
    config: &AttentionConfig,
    epoch: u64,
    generation: u64,
) -> Result<u64, StepError> {
    operate(core, now, config, epoch, Some(generation), |body| {
        if !body.paused || body.pending.is_some() {
            return Err(refuse("pause attention and let its batch settle first"));
        }
        match body.transfer.as_mut() {
            Some(t) if t.given_back.is_none() => {
                t.given_back = Some(GivenBack {
                    at: now.0,
                    exported: None,
                });
            }
            Some(_) => return Err(refuse("the transfer was already given back")),
            None => return Err(refuse("no transfer to give back")),
        }
        Ok(())
    })
}

/// The receipt of the conversation's record, if any (whatever
/// configuration it was prepared for).
pub fn receipt(core: &Core, config: &AttentionConfig) -> Option<Transfer> {
    core.module_record(&conversation(config), MODULE)
        .and_then(|r| read(&r).ok())
        .and_then(|b| b.transfer)
}
