//! Obligation transfer of the old engine's heartbeat (#1823 P6b, design
//! §9.4 and §10.3): what this producer holds for its entry, exported as the
//! new core's `daimon.attention-inventory/v2` (the schema of
//! `modules/attention/src/transfer.rs` and, for the inbox member,
//! `modules/attention/src/inbox.rs`, mirrored here because the old engine
//! may depend only on the engine flag), and the new core's inventory
//! imported back for a reverse transfer.
//!
//! - The export is bound to the producer hold the old engine published in
//!   the engine flag store (its generation and source binding) and, in the
//!   record kept here, to the ownership epoch it ran under. The app layer
//!   runs it only while the migration hold is set and nothing of this
//!   engine is in flight on the entry (held *and drained*).
//! - Every source the producer reads is named, with an explicit empty
//!   baseline when none can be proved. Each item carries the module's own
//!   significant revision of the state this producer offered (mirrored
//!   from `ObservedItem::revision`): the first read there offers nothing
//!   again, and an item whose state was not offered is left to that read
//!   (at most a repeat, never a loss).
//! - Batches (retained heartbeat returns) whose outcome is not known are
//!   carried whole as unreconciled under their return ids; reviewed ones
//!   are done; ones that never ran release their sources and originals.
//! - The inbox obligations travel in the inbox source's `inbox` member:
//!   the cursor, the passed self-authored and excluded originals, and each
//!   open original with its page item, handling, mailbox-job phase and
//!   reply (a reply started and not proved is `uncertain`: never resent).
//! - A reverse import refuses what this engine cannot keep (pinned
//!   evidence), advances only what it can prove (schedule slots the new
//!   core offered), raises every batch the new core could not reconcile,
//!   matched first to this engine's own returns by their ids, and never
//!   answers again an original the new core replied to (or may have).

use super::*;
use crate::store::workflows::WorkflowReturn;
use chrono::DateTime;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// The new core's inventory schema.
pub(crate) const INVENTORY_SCHEMA: &str = "daimon.attention-inventory/v2";
/// The module's bounds (`modules/attention/src/state.rs`, `inbox.rs`).
const MAX_UNRECONCILED: usize = 16;
const MAX_TRACKED: usize = 256;
const MAX_MESSAGES: usize = 64;
/// An inventory file read back is at most this large.
pub(crate) const MAX_INVENTORY_BYTES: usize = 1024 * 1024;
/// Inbox rows read at most (the old inbox keeps fewer than 256).
const MAX_INBOX_ROWS: usize = 1024;
/// Originals kept as replied by the new core (never answered here again).
const MAX_REPLIED: usize = 4096;

/// One conversation's attention obligations (v2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Inventory {
    pub schema: String,
    pub conversation: String,
    pub producer: String,
    pub generation: u64,
    pub binding: String,
    /// The reverse inventory this one retires (its digest).
    #[serde(default)]
    pub retires: Option<String>,
    #[serde(default)]
    pub sources: BTreeMap<String, SourceInventory>,
    #[serde(default)]
    pub next_seq: u64,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub control_generation: u64,
    #[serde(default)]
    pub charges: Vec<u64>,
    #[serde(default)]
    pub unreconciled: Vec<SettledInventory>,
    #[serde(default)]
    pub offers: Vec<OccurrenceInventory>,
    #[serde(default)]
    pub attachments: Vec<AttachmentInventory>,
}

/// One source's baseline (v2).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceInventory {
    #[serde(default)]
    pub items: Vec<ItemInventory>,
    #[serde(default)]
    pub last_slot: Option<u64>,
    #[serde(default)]
    pub gap: Option<GapInventory>,
    #[serde(default)]
    pub collections: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<InboxInventory>,
}

/// One item's state (v2). `severity` is `info|notice|warning|critical`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ItemInventory {
    pub scope: String,
    pub id: String,
    pub revision: String,
    pub open: bool,
    #[serde(default)]
    pub severity: Option<String>,
    pub episode: u32,
    pub transition: u32,
    pub opened_at: u64,
    #[serde(default)]
    pub reminders: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GapInventory {
    pub count: u64,
    pub from: u64,
    pub to: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AttachmentInventory {
    pub digest: String,
    pub bytes: u64,
}

/// A batch whose outcome is not known, whole (the module's `Settled`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SettledInventory {
    pub batch: String,
    pub dedup: String,
    pub members: Vec<String>,
    #[serde(default)]
    pub size: usize,
    #[serde(default)]
    pub pins: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<(String, u64)>,
    pub review: String,
    pub phase: String,
    pub admitted_at: u64,
    pub settled_at: u64,
}

/// An offer retained and not yet made, whole (the module's `Occurrence`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OccurrenceInventory {
    pub key: String,
    pub source: String,
    pub kind: String,
    #[serde(default)]
    pub replaces: Option<String>,
    #[serde(default)]
    pub item: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    pub text: String,
    pub observed_at: u64,
    #[serde(default)]
    pub pinned: Option<(String, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<String>,
}

/// The answering owner of an inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InboxOwner {
    pub being_ref: String,
    pub embodiment_id: String,
}

/// An inbox source's obligations: the member `inbox` of its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InboxInventory {
    pub owner: InboxOwner,
    pub channel_id: String,
    pub cursor: u64,
    #[serde(default)]
    pub own: u64,
    #[serde(default)]
    pub excluded: u64,
    #[serde(default)]
    pub messages: Vec<MessageInventory>,
}

/// One retained original and its obligations. `handling` is `unhandled`,
/// `retained` (its offer `key` travels in `offers`), `unreconciled`
/// (offered in `batch` as `key`, no known review) or `reviewed`; `job`
/// (mail only) follows it: `pending`, `taken`, `retired`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageInventory {
    pub message_id: String,
    pub inbox_sequence: u64,
    pub message_hash: String,
    pub author: InboxOwner,
    pub thread_id: String,
    #[serde(default)]
    pub mailbox: bool,
    pub handling: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<Value>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyInventory>,
}

/// A reply: `reserved`, `uncertain` (never sent again), `sent` (with its
/// receipt), `confirmed` or `abandoned`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReplyInventory {
    pub send_id: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub effect_not_after_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_hash: Option<String>,
}

/// What an export produces.
pub(crate) struct HeartbeatExport {
    pub inventory: Inventory,
    /// What the export could not carry exactly, named.
    pub notes: Vec<String>,
    /// Every retained return's phase at the export (late receipts are
    /// found against these).
    pub returns: BTreeMap<String, String>,
}

/// A transfer refused, with the condition that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferRefusal(pub String);

impl std::fmt::Display for TransferRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Heartbeat transfer refused: {}", self.0)
    }
}

impl std::error::Error for TransferRefusal {}

fn refuse(why: impl Into<String>) -> anyhow::Error {
    TransferRefusal(why.into()).into()
}

/// The digest of an inventory file, as the new core records it.
pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

/// The transfer record of the entry, kept apart from the producer.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Record {
    generation: u64,
    binding: String,
    #[serde(default)]
    published_at: Option<i64>,
    #[serde(default)]
    export: Option<ExportReceipt>,
    #[serde(default)]
    reverse: Option<ReverseReceipt>,
    /// Old returns and carried batches the owner settled explicitly.
    #[serde(default)]
    settled: Vec<String>,
    /// The last verified reverse inventory: the next forward export
    /// retires it (kept across generations).
    #[serde(default)]
    retires: Option<String>,
    /// Originals the new core replied to, or may have: never answered here
    /// again (kept across generations).
    #[serde(default)]
    replied: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExportReceipt {
    digest: String,
    owner_revision: Option<u64>,
    exported_at: i64,
    returns: BTreeMap<String, String>,
    unreconciled: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReverseReceipt {
    digest: String,
    owner_revision: Option<u64>,
    imported_at: i64,
    #[serde(default)]
    verified_at: Option<i64>,
    carried: Vec<Carried>,
    schedules: Vec<String>,
    /// What the document obliges this engine to, as imported: `verify`
    /// recomputes it from the bytes and compares.
    #[serde(default)]
    obligations: Obligations,
}

/// A batch or offer the new core handed back that this engine cannot
/// replay: raised until reconciled under its id or settled by the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Carried {
    batch: String,
    dedup: String,
    members: Vec<String>,
    phase: String,
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

/// A reverse inventory's obligations, from its bytes alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Obligations {
    /// Unreconciled batches: (batch, dedup, members, phase).
    batches: Vec<(String, String, Vec<String>, String)>,
    /// Offers not made: (key, source).
    offers: Vec<(String, String)>,
    /// Originals whose reply was reserved, is uncertain, sent or confirmed:
    /// (message id, send id, state).
    replies: Vec<(String, String, String)>,
    /// Originals the new core holds open (not reviewed).
    open: Vec<String>,
    /// Schedule slots the new core reached: (source, last slot).
    slots: Vec<(String, u64)>,
}

fn record_key(human: i64, entry: SessionKey) -> String {
    format!(
        "heartbeat_transfer:{human}:{}:{}",
        entry.chat_id, entry.thread_id
    )
}

fn load_record(conn: &Connection, human: i64, entry: SessionKey) -> Result<Option<Record>> {
    conn.query_row(
        "SELECT value FROM bot_state WHERE key=?1",
        [record_key(human, entry)],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
    .transpose()
}

fn save_record(conn: &Connection, human: i64, entry: SessionKey, r: &Record) -> Result<()> {
    conn.execute(
        "INSERT INTO bot_state(key,value) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![record_key(human, entry), serde_json::to_string(r)?],
    )?;
    Ok(())
}

/// Whether the new core replied to (or may have replied to) the original
/// `message_id` of the entry's inbox: then this engine never answers it.
pub(in crate::store) fn reply_blocked_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    message_id: &str,
) -> Result<bool> {
    Ok(load_record(conn, human, entry)?.is_some_and(|r| r.replied.iter().any(|m| m == message_id)))
}

/// The conversation's name in the flag store and the inventory.
fn conversation(entry: SessionKey) -> String {
    crate::engine_flag::key(entry).as_str().to_owned()
}

fn parent_on(conn: &Connection, human: i64, entry: SessionKey) -> Result<(i64, producer::Parent)> {
    let (session, _) = super::super::presentation::entry_on(conn, human, entry)?;
    let p = producer::load(conn, human, session)?
        .ok_or_else(|| refuse("no heartbeat producer is configured for this entry"))?;
    Ok((session, p))
}

/// Every selected report of the producer and its finite review, by id.
fn report_sources(p: &producer::Parent) -> Result<Vec<&HeartbeatReportSource>> {
    let mut by_id: BTreeMap<&str, &HeartbeatReportSource> = BTreeMap::new();
    let review = p.review.iter().flat_map(|r| r.contract.reports.iter());
    for source in p.contract.reports.iter().chain(review) {
        match by_id.get(source.id.as_str()) {
            Some(known) if known.path != source.path || known.pointers != source.pointers => {
                return Err(refuse(format!(
                    "two selected reports are both named {}",
                    source.id
                )));
            }
            Some(_) => {}
            None => {
                by_id.insert(&source.id, source);
            }
        }
    }
    Ok(by_id.into_values().collect())
}

/// The source binding this producer holds: what it reads and answers (the
/// inbox owner and channel, the selected reports, the periodic tasks). The
/// new core's `attention.transfer.binding` names the same value.
fn binding_of(p: &producer::Parent) -> Result<String> {
    let reports: Vec<_> = report_sources(p)?
        .into_iter()
        .map(|s| json!([s.id, s.path, s.pointers]))
        .collect();
    let tasks: Vec<_> = p
        .review
        .iter()
        .flat_map(|r| r.tasks.iter())
        .map(|t| json!([t.id, t.cadence, t.change_source.as_ref().map(|s| &s.id)]))
        .collect();
    let canonical = json!({
        "inbox": p.contract.matrix_inbox,
        "reports": reports,
        "tasks": tasks,
    });
    let hex = format!("{:x}", Sha256::digest(serde_json::to_vec(&canonical)?));
    Ok(format!("old-heartbeat:{}", &hex[..24]))
}

/// What became of a retained return, as the transfer counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// Reviewed: its members are done.
    Reviewed,
    /// It never ran (kept unsent, retired unsent, rejected before work):
    /// its sources and originals are free again.
    NotRun,
    /// It may have had effects without a review, or its outcome is not
    /// known yet: unreconciled, never offered again.
    Unknown,
    /// The owner settled it explicitly.
    Settled,
}

fn outcome(r: &WorkflowReturn, settled: &[String]) -> Outcome {
    if settled.contains(&r.id) {
        return Outcome::Settled;
    }
    let reviewed = r.reported_revision.is_some()
        && r.reported_revision.as_deref() == r.envelope["revision"].as_str();
    if reviewed || r.phase == "accepted_terminal_reviewed" {
        return Outcome::Reviewed;
    }
    match r.phase.as_str() {
        "retained_unsent" | "retired_unsent" | "rejected" | "reserved" => Outcome::NotRun,
        _ => Outcome::Unknown,
    }
}

fn offers_of(r: &WorkflowReturn) -> Vec<producer::Offer> {
    serde_json::from_value(r.envelope["offers"].clone()).unwrap_or_default()
}

/// The offered state of each `(key, revision)` over the retained returns.
struct Offered {
    reviewed: BTreeSet<(String, String)>,
    unknown: BTreeMap<(String, String), String>,
    not_run: BTreeSet<(String, String)>,
}

impl Offered {
    fn of(p: &producer::Parent, settled: &[String]) -> Self {
        let mut o = Self {
            reviewed: BTreeSet::new(),
            unknown: BTreeMap::new(),
            not_run: BTreeSet::new(),
        };
        for r in &p.native_returns {
            let outcome = outcome(r, settled);
            for offer in offers_of(r) {
                let k = (offer.key, offer.revision);
                match outcome {
                    Outcome::Reviewed | Outcome::Settled => {
                        o.reviewed.insert(k);
                    }
                    Outcome::Unknown => {
                        o.unknown.insert(k, r.id.clone());
                    }
                    Outcome::NotRun => {
                        o.not_run.insert(k);
                    }
                }
            }
        }
        o
    }

    /// Whether the producer offered this state: a batch that ran carried
    /// it, or the cursor holds it and no retained batch says it never ran
    /// (its batch was compacted after it ran).
    fn offered(&self, p: &producer::Parent, key: &str, revision: &str) -> bool {
        if p.seen.get(key).map(String::as_str) != Some(revision) {
            return false;
        }
        let k = (key.to_owned(), revision.to_owned());
        self.reviewed.contains(&k) || self.unknown.contains_key(&k) || !self.not_run.contains(&k)
    }
}

/// A producer's severity word, as the module reads it (`Severity::parse`).
fn severity(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "info" | "information" | "low" | "ok" => Some("info"),
        "notice" | "medium" => Some("notice"),
        "warning" | "warn" => Some("warning"),
        "critical" | "error" | "high" | "fatal" => Some("critical"),
        _ => None,
    }
}

const CLOSED: [&str; 4] = ["resolved", "closed", "cleared", "recovered"];

/// A scope component as the module encodes it (`source::component`).
fn component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            c => out.push(c),
        }
    }
    out
}

/// The module's significant revision of an item (`ObservedItem::revision`).
fn revision(id: &str, open: bool, severity: Option<&str>, significant: &Value) -> String {
    let canonical = json!([id, open, severity, significant]);
    format!("{:x}", Sha256::digest(canonical.to_string()))[..16].to_string()
}

fn item(
    scope: String,
    id: &str,
    open: bool,
    severity: Option<&str>,
    significant: &Value,
    now_ms: u64,
) -> ItemInventory {
    ItemInventory {
        revision: revision(id, open, severity, significant),
        scope,
        id: id.to_owned(),
        open,
        severity: severity.map(str::to_owned),
        episode: u32::from(open),
        transition: u32::from(open),
        opened_at: if open { now_ms } else { 0 },
        reminders: 0,
    }
}

/// A field as one whole item (the module's `whole`).
fn whole(scope: String, value: &Value, now_ms: u64) -> ItemInventory {
    item(scope, "value", true, None, value, now_ms)
}

/// The items of a report as the module's `incident_set` projection names
/// them (`modules/attention/src/source.rs`): one per incident, scoped
/// `{pointer}#{receiving_scope}#{producer}` (each component encoded), and
/// one whole item per other field; with the fields seen holding a
/// collection. None when the read would be partial there (a truncated
/// document, an entry that is not an incident, a missing field): then no
/// baseline.
fn items_of(
    doc: &Value,
    pointers: &[String],
    now_ms: u64,
) -> Option<(Vec<ItemInventory>, BTreeSet<String>)> {
    if doc.get("truncated").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let receiving = doc["receiving_scope"].as_str().unwrap_or("-");
    let mut items = Vec::new();
    let mut collections = BTreeSet::new();
    for pointer in pointers {
        let field = doc.pointer(pointer)?;
        let entries: Option<Vec<&Value>> = match field {
            Value::Array(list) => Some(list.iter().collect::<Vec<_>>()),
            Value::Object(map) => Some(map.values().collect::<Vec<_>>()),
            _ => None,
        }
        .filter(|entries| entries.is_empty() || entries.iter().any(|e| e.is_object()));
        let Some(entries) = entries else {
            items.push(whole(component(pointer), field, now_ms));
            continue;
        };
        for entry in entries {
            let id = entry["incident_id"].as_str().filter(|s| !s.is_empty())?;
            let producer = entry["producer_id"].as_str().unwrap_or("-");
            let receiving = entry["receiving_scope"].as_str().unwrap_or(receiving);
            let state = entry["processing_state"].as_str().unwrap_or("open");
            let significant = json!({
                "producer_id": entry.get("producer_id"),
                "incident_id": id,
                "receiving_scope": receiving,
                "processing_state": state,
                "severity": entry.get("severity"),
            });
            collections.insert(component(pointer));
            items.push(item(
                format!(
                    "{}#{}#{}",
                    component(pointer),
                    component(receiving),
                    component(producer)
                ),
                id,
                !CLOSED.contains(&state),
                entry["severity"].as_str().and_then(severity),
                &significant,
                now_ms,
            ));
        }
    }
    Some((items, collections))
}

/// A change source's document as the module's `whole` projection names it:
/// one item over its selected fields. None when a field is missing or the
/// document says it is truncated.
fn document_of(doc: &Value, pointers: &[String], now_ms: u64) -> Option<ItemInventory> {
    if doc.get("truncated").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let mut fields = serde_json::Map::new();
    for p in pointers {
        fields.insert(p.clone(), doc.pointer(p)?.clone());
    }
    Some(whole("document".into(), &Value::Object(fields), now_ms))
}

fn now_ms(now: DateTime<Utc>) -> u64 {
    u64::try_from(now.timestamp_millis()).unwrap_or(0)
}

/// Builds the export of the entry's producer under `generation` and
/// `binding` (the published hold). Reads only; the app records it.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn export_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    generation: u64,
    binding: &str,
    settled: &[String],
    retires: Option<String>,
    now: DateTime<Utc>,
) -> Result<HeartbeatExport> {
    let (session, p) = parent_on(conn, human, entry)?;
    let current = binding_of(&p)?;
    if current != binding {
        return Err(refuse(format!(
            "the producer's sources changed since the hold was published ({binding}, now {current}): publish the hold again"
        )));
    }
    let at = now_ms(now);
    let offered = Offered::of(&p, settled);
    let mut notes = Vec::new();
    let mut returns = BTreeMap::new();
    let mut unreconciled = Vec::new();
    let mut named = BTreeSet::new();
    for r in &p.native_returns {
        returns.insert(r.id.clone(), r.phase.clone());
        if outcome(r, settled) == Outcome::Unknown {
            let mut members: Vec<String> = offers_of(r)
                .into_iter()
                .map(|o| format!("{}@{}", o.key, o.revision))
                .filter(|m| named.insert(m.clone()))
                .collect();
            if members.is_empty() {
                // A return that carried no offer is still an outcome not
                // known: it travels under its own id.
                members.push(r.id.clone());
            }
            unreconciled.push(SettledInventory {
                batch: r.id.clone(),
                dedup: r.id.clone(),
                size: members.len(),
                members,
                pins: Vec::new(),
                payload: None,
                review: "unreviewed".into(),
                phase: r.phase.clone(),
                // Not kept by this engine.
                admitted_at: 0,
                settled_at: at,
            });
        }
    }
    if unreconciled.len() > MAX_UNRECONCILED {
        let ids: Vec<_> = unreconciled.iter().map(|u| u.batch.as_str()).collect();
        return Err(refuse(format!(
            "{} batches have no known outcome, over the {MAX_UNRECONCILED} the new core carries; reconcile or settle some first (heartbeat transfer settle ID): {}",
            unreconciled.len(),
            ids.join(", ")
        )));
    }
    let mut sources = BTreeMap::new();
    for source in report_sources(&p)? {
        let key = format!("report:{}", source.id);
        let mut inv = SourceInventory::default();
        match reports::read(source) {
            Err(_) => notes.push(format!(
                "report {}: unreadable now; an empty baseline (the new core offers its first read)",
                source.id
            )),
            Ok((doc, revision)) if offered.offered(&p, &key, &revision) => {
                match items_of(&doc, &source.pointers, at) {
                    Some((items, _)) if items.len() > MAX_TRACKED => {
                        return Err(refuse(format!(
                            "report {}: {} items, over the {MAX_TRACKED} the new core tracks",
                            source.id,
                            items.len()
                        )));
                    }
                    Some((items, collections)) => {
                        inv.items = items;
                        inv.collections = collections;
                    }
                    None => notes.push(format!(
                        "report {}: not every entry is an incident; an empty baseline (the new core offers its first read)",
                        source.id
                    )),
                }
            }
            Ok(_) => notes.push(format!(
                "report {}: its current state was not offered yet; an empty baseline (the new core offers it)",
                source.id
            )),
        }
        sources.insert(source.id.clone(), inv);
    }
    if let Some(review) = &p.review {
        for task in &review.tasks {
            if sources.contains_key(&task.id) {
                return Err(refuse(format!(
                    "periodic task {} has the id of a selected report",
                    task.id
                )));
            }
            let key = format!("review-task:{}", task.id);
            let revision = review::offer_revision(task, review.checks, now)?;
            let was = offered.offered(&p, &key, &revision);
            let mut inv = SourceInventory::default();
            if let Some(cadence) = task.cadence {
                let (current, previous) = cadence.slot_starts_ms(now);
                // The slot this producer offered, or the one before it so
                // the new core offers the current one (a first daily slot
                // is seeded there, never offered).
                inv.last_slot = Some(if was { current } else { previous });
            } else if let Some(change) = &task.change_source {
                let document = if was {
                    reports::read(change)
                        .ok()
                        .and_then(|(doc, _)| document_of(&doc, &change.pointers, at))
                } else {
                    None
                };
                match document {
                    Some(item) => inv.items.push(item),
                    None => notes.push(format!(
                        "periodic task {}: its current value was not offered yet (or is unreadable); an empty baseline",
                        task.id
                    )),
                }
            } else {
                notes.push(format!(
                    "periodic task {}: counted by checks, not by a schedule; not transferable (select a cadence first)",
                    task.id
                ));
                continue;
            }
            sources.insert(task.id.clone(), inv);
        }
    }
    if let Some(src) = &p.contract.matrix_inbox {
        // The inbox source is named by its channel in the new core's
        // configuration.
        if sources.contains_key(&src.channel_id) {
            return Err(refuse(format!(
                "the inbox channel {} has the id of another source",
                src.channel_id
            )));
        }
        let inbox = inbox_on(conn, human, entry, session, &p, src, &offered, &mut notes)?;
        let keys: BTreeSet<&str> = inbox
            .messages
            .iter()
            .filter_map(|m| m.key.as_deref())
            .collect();
        if let Some(missing) = unreconciled
            .iter()
            .flat_map(|u| u.members.iter())
            .filter(|m| m.starts_with("matrix-inbox:"))
            .find(|m| !keys.contains(m.as_str()))
        {
            notes.push(format!(
                "unreconciled member {missing}: its original is no longer retained under the entry's binding; the batch still carries it"
            ));
        }
        sources.insert(
            src.channel_id.clone(),
            SourceInventory {
                inbox: Some(inbox),
                ..SourceInventory::default()
            },
        );
    }
    Ok(HeartbeatExport {
        inventory: Inventory {
            schema: INVENTORY_SCHEMA.into(),
            conversation: conversation(entry),
            producer: "old".into(),
            generation,
            binding: binding.into(),
            retires,
            sources,
            next_seq: 0,
            paused: false,
            control_generation: 0,
            charges: Vec::new(),
            unreconciled,
            offers: Vec::new(),
            attachments: Vec::new(),
        },
        notes,
        returns,
    })
}

fn canonical_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

fn hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The reply an original's handling records: started and not proved is
/// `uncertain` (never sent again), proved by its delivery receipt `sent`.
fn reply_of(message_id: &str, handling: &Value) -> Result<Option<ReplyInventory>> {
    let phase = handling["phase"].as_str();
    if !matches!(
        phase,
        Some("submitting" | "submitted" | "uncertain" | "recipient_copy_proved")
    ) {
        return Ok(None);
    }
    let intent = &handling["intent"];
    let send_id = intent["send_id"].as_str().unwrap_or_default();
    let deadline = intent["effect_not_after_ms"].as_u64();
    let (true, Some(deadline)) = (canonical_uuid(send_id), deadline) else {
        return Err(refuse(format!(
            "original {message_id}: its reply has no send identity or deadline the new core reads"
        )));
    };
    let delivery = &handling["outcome"]["delivery"];
    let receipt = (
        delivery["message_id"]
            .as_str()
            .filter(|s| canonical_uuid(s)),
        delivery["message_hash"].as_str().filter(|s| hex64(s)),
    );
    let reply = match (phase, receipt) {
        (Some("submitted" | "recipient_copy_proved"), (Some(id), Some(hash))) => ReplyInventory {
            send_id: send_id.into(),
            state: "sent".into(),
            text: None,
            effect_not_after_ms: deadline,
            message_id: Some(id.into()),
            message_hash: Some(hash.into()),
        },
        _ => ReplyInventory {
            send_id: send_id.into(),
            state: "uncertain".into(),
            text: Some(
                intent["text"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| {
                        refuse(format!(
                            "original {message_id}: its uncertain reply has no text to inspect"
                        ))
                    })?
                    .into(),
            ),
            effect_not_after_ms: deadline,
            message_id: None,
            message_hash: None,
        },
    };
    Ok(Some(reply))
}

/// The inbox member of the configured Matrix inbox: every original of the
/// owner and channel retained under the entry's current binding, up to its
/// cursor. Self-authored and excluded originals are counted; settled ones
/// (reviewed with no open reply) are done and not carried.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn inbox_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    session: i64,
    p: &producer::Parent,
    src: &HeartbeatInboxSource,
    offered: &Offered,
    notes: &mut Vec<String>,
) -> Result<InboxInventory> {
    let presentation_binding =
        super::super::presentation::entry_binding(conn, human, entry, session)?;
    let epoch = super::super::stopping::admission_epoch_on(conn, entry)?;
    let (_, native) = super::super::presentation::entry_on(conn, human, entry)?;
    let owner = serde_json::to_string(&src.source)?;
    let mut q = conn.prepare(
        "SELECT m.message_id, m.binding=?5 AND m.epoch=?6 AND m.native=?7, m.doc, m.handling,
                EXISTS(SELECT 1 FROM interaction_matrix_results r
                       WHERE r.message_id=m.message_id AND r.human_id=m.human_id)
         FROM interaction_matrix_inbox m
         WHERE m.entry_session=?1 AND m.human_id=?2 AND m.owner=?3 AND m.channel=?4
         ORDER BY m.rowid LIMIT ?8",
    )?;
    type Row = (String, bool, String, Option<String>, bool);
    let rows: Vec<Row> = q
        .query_map(
            params![
                session,
                human,
                owner,
                src.channel_id,
                presentation_binding,
                epoch,
                native,
                i64::try_from(MAX_INBOX_ROWS + 1).unwrap_or(i64::MAX)
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    if rows.len() > MAX_INBOX_ROWS {
        return Err(refuse(format!(
            "over {MAX_INBOX_ROWS} retained inbox originals"
        )));
    }
    let cursor = super::super::matrix::inbox::transfer_cursor_on(
        conn,
        human,
        entry,
        &src.source,
        &src.channel_id,
    )?;
    let (mut own, mut excluded, mut earlier) = (0, 0, 0);
    let mut messages = Vec::new();
    for (message_id, current, doc, handling, replied) in rows {
        if !current {
            earlier += 1;
            continue;
        }
        let doc: Value = serde_json::from_str(&doc)?;
        let author = InboxOwner {
            being_ref: doc["author"]["being_ref"]
                .as_str()
                .unwrap_or_default()
                .into(),
            embodiment_id: doc["author"]["embodiment_id"]
                .as_str()
                .unwrap_or_default()
                .into(),
        };
        if author.being_ref == src.source.being_ref
            && author.embodiment_id == src.source.embodiment_id
        {
            own += 1;
            continue;
        }
        if p.inbox_excluded.contains(&message_id) {
            excluded += 1;
            continue;
        }
        let handling: Value = handling
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or(Value::Null);
        let reply = reply_of(&message_id, &handling)?;
        let answered = replied
            || reply.is_some()
            || matches!(
                handling["phase"].as_str(),
                Some("no_reply" | "recipient_copy_proved")
            );
        let key = format!("matrix-inbox:{message_id}");
        let (mut state, mut occurrence, mut batch) = ("unhandled", None, None);
        if let Some(rev) = p.seen.get(&key) {
            let k = (key.clone(), rev.clone());
            if offered.reviewed.contains(&k) {
                state = "reviewed";
            } else if let Some(b) = offered.unknown.get(&k) {
                state = "unreconciled";
                occurrence = Some(format!("{key}@{rev}"));
                batch = Some(b.clone());
            } else if !offered.not_run.contains(&k) {
                // Its batch was compacted after it ran.
                state = "reviewed";
            }
        }
        if state == "unhandled" && answered {
            // Answered (or being answered) without a batch: never offered
            // again.
            state = "reviewed";
        }
        let open_reply = reply.as_ref().is_some_and(|r| r.state == "uncertain");
        if state == "reviewed" && !open_reply {
            continue;
        }
        let sequence = doc["inbox_sequence"].as_u64().unwrap_or(0);
        let message_hash = doc["message_hash"].as_str().unwrap_or_default().to_owned();
        let thread_id = doc["thread_id"].as_str().unwrap_or_default().to_owned();
        if !(canonical_uuid(&message_id) && canonical_uuid(&thread_id) && hex64(&message_hash)) {
            return Err(refuse(format!(
                "original {message_id}: its identity is not one the new core reads"
            )));
        }
        if sequence == 0 || sequence > cursor {
            return Err(refuse(format!(
                "original {message_id}: its sequence {sequence} is past the inbox cursor {cursor}"
            )));
        }
        let mailbox = doc["mailbox"].as_bool().unwrap_or(false);
        messages.push(MessageInventory {
            message_id,
            inbox_sequence: sequence,
            message_hash,
            author,
            thread_id,
            mailbox,
            handling: state.into(),
            key: occurrence,
            batch,
            job: mailbox.then(|| {
                match state {
                    "unreconciled" => "taken",
                    "reviewed" => "retired",
                    _ => "pending",
                }
                .to_owned()
            }),
            item: Some(doc),
            attempts: u32::from(reply.is_some()),
            reply,
        });
    }
    if messages.len() > MAX_MESSAGES {
        let ids: Vec<_> = messages.iter().map(|m| m.message_id.as_str()).collect();
        return Err(refuse(format!(
            "{} open inbox originals, over the {MAX_MESSAGES} the new core retains; answer or exclude some first: {}",
            messages.len(),
            ids.join(", ")
        )));
    }
    if earlier > 0 {
        notes.push(format!(
            "{earlier} inbox original(s) retained under an earlier binding of the entry are not carried (this engine no longer offers them either)"
        ));
    }
    messages.sort_by_key(|m| m.inbox_sequence);
    Ok(InboxInventory {
        owner: InboxOwner {
            being_ref: src.source.being_ref.clone(),
            embodiment_id: src.source.embodiment_id.clone(),
        },
        channel_id: src.channel_id.clone(),
        cursor,
        own,
        excluded,
        messages,
    })
}

/// What a reverse inventory obliges this engine to, from its bytes alone
/// (and the producer's inbox, which it must name exactly).
fn obligations(inv: &Inventory, p: &producer::Parent) -> Result<Obligations> {
    if !inv.attachments.is_empty()
        || inv.offers.iter().any(|o| o.pinned.is_some())
        || inv
            .unreconciled
            .iter()
            .any(|u| !u.pins.is_empty() || u.payload.is_some())
    {
        return Err(refuse(
            "the inventory carries pinned evidence, which this engine cannot keep: keep both producers held and recover forward",
        ));
    }
    if let Some(bad) = inv
        .sources
        .values()
        .flat_map(|s| s.items.iter())
        .filter_map(|i| i.severity.as_deref())
        .find(|s| !matches!(*s, "info" | "notice" | "warning" | "critical"))
    {
        return Err(refuse(format!("severity {bad:?} is not one of v2's")));
    }
    if inv.unreconciled.len() > MAX_UNRECONCILED || inv.offers.len() > 1024 {
        return Err(refuse("over the bounds of a reverse inventory"));
    }
    let mut o = Obligations {
        batches: inv
            .unreconciled
            .iter()
            .map(|u| {
                (
                    u.batch.clone(),
                    u.dedup.clone(),
                    u.members.clone(),
                    u.phase.clone(),
                )
            })
            .collect(),
        offers: inv
            .offers
            .iter()
            .map(|o| (o.key.clone(), o.source.clone()))
            .collect(),
        ..Obligations::default()
    };
    for (id, s) in &inv.sources {
        if let Some(slot) = s.last_slot {
            o.slots.push((id.clone(), slot));
        }
        let Some(inbox) = &s.inbox else { continue };
        let ours = p.contract.matrix_inbox.as_ref().is_some_and(|src| {
            src.channel_id == *id
                && src.channel_id == inbox.channel_id
                && src.source.being_ref == inbox.owner.being_ref
                && src.source.embodiment_id == inbox.owner.embodiment_id
        });
        if !ours {
            return Err(refuse(format!(
                "source {id} carries an inbox that is not this producer's"
            )));
        }
        if inbox.messages.len() > MAX_MESSAGES {
            return Err(refuse("over the inbox bounds of a reverse inventory"));
        }
        for m in &inbox.messages {
            if m.handling != "reviewed" {
                o.open.push(m.message_id.clone());
            }
            if let Some(r) = &m.reply
                && matches!(
                    r.state.as_str(),
                    "reserved" | "uncertain" | "sent" | "confirmed"
                )
            {
                o.replies
                    .push((m.message_id.clone(), r.send_id.clone(), r.state.clone()));
            }
        }
    }
    Ok(o)
}

/// Whether the return reports its own review.
fn reviewed(r: &WorkflowReturn) -> bool {
    outcome(r, &[]) == Outcome::Reviewed
}

/// A reverse inventory: v2, of this conversation, bound to the recorded
/// hold as the new core's.
fn parse(bytes: &[u8], entry: SessionKey, record: &Record) -> Result<Inventory> {
    let inv: Inventory = serde_json::from_slice(bytes)
        .map_err(|e| refuse(format!("the inventory is not one this version reads: {e}")))?;
    if inv.schema != INVENTORY_SCHEMA {
        return Err(refuse(format!(
            "schema {:?}, not {INVENTORY_SCHEMA}",
            inv.schema
        )));
    }
    if inv.conversation != conversation(entry) {
        return Err(refuse(format!(
            "the inventory is of {}, not {}",
            inv.conversation,
            conversation(entry)
        )));
    }
    if (inv.producer.as_str(), inv.generation, inv.binding.as_str())
        != ("new", record.generation, record.binding.as_str())
    {
        return Err(refuse(format!(
            "the inventory is bound to {} generation {} binding {}, not new generation {} binding {}",
            inv.producer, inv.generation, inv.binding, record.generation, record.binding
        )));
    }
    Ok(inv)
}

/// The new core's inventory imported back (reverse transfer).
fn import_on(
    conn: &Connection,
    human: i64,
    entry: SessionKey,
    bytes: &[u8],
    owner_revision: Option<u64>,
    now: DateTime<Utc>,
) -> Result<Value> {
    let mut record = load_record(conn, human, entry)?
        .ok_or_else(|| refuse("no producer hold was published for this entry"))?;
    if record.export.is_none() {
        return Err(refuse(
            "nothing was transferred out under this hold: there is nothing to import back",
        ));
    }
    let digest = digest(bytes);
    if let Some(reverse) = &record.reverse {
        if reverse.digest == digest && reverse.owner_revision == owner_revision {
            return Ok(json!({"imported": reverse.digest, "again": true}));
        }
        if reverse.verified_at.is_some() {
            return Err(refuse(
                "a reverse inventory was already imported and verified",
            ));
        }
    }
    let inv = parse(bytes, entry, &record)?;
    let (_, mut p) = parent_on(conn, human, entry)?;
    let obligations = obligations(&inv, &p)?;
    let mut carried = Vec::new();
    let mut notes = Vec::new();
    for u in &inv.unreconciled {
        let own = p
            .native_returns
            .iter()
            .find(|r| r.id == u.batch || r.id == u.dedup);
        let state = match own {
            Some(r) if reviewed(r) => "reconciled:reviewed".to_owned(),
            Some(r) => format!("raised:old_phase:{}", r.phase),
            None => "raised".to_owned(),
        };
        carried.push(Carried {
            batch: u.batch.clone(),
            dedup: u.dedup.clone(),
            members: u.members.clone(),
            phase: u.phase.clone(),
            state,
            text: None,
        });
    }
    let reports: BTreeSet<String> = report_sources(&p)?.iter().map(|s| s.id.clone()).collect();
    let pending: BTreeSet<&str> = inv.offers.iter().map(|o| o.source.as_str()).collect();
    for o in &inv.offers {
        if reports.contains(&o.source) {
            notes.push(format!(
                "offer {} of report {}: this engine reads the report again",
                o.key, o.source
            ));
            continue;
        }
        let text: String = o.text.chars().take(512).collect();
        carried.push(Carried {
            batch: o.key.clone(),
            dedup: o.key.clone(),
            members: Vec::new(),
            phase: "offer_not_made".into(),
            state: "raised".into(),
            text: Some(text),
        });
    }
    // A schedule slot the new core offered is not offered again here; any
    // other source keeps this engine's own cursor (it reads again, at most
    // repeating what the new core reviewed, never losing a change).
    let mut schedules = Vec::new();
    if let Some(review) = p.review.clone() {
        for task in &review.tasks {
            let (Some(cadence), Some(s)) = (task.cadence, inv.sources.get(&task.id)) else {
                continue;
            };
            let (current, _) = cadence.slot_starts_ms(now);
            if s.last_slot.is_some_and(|last| last >= current)
                && !pending.contains(task.id.as_str())
            {
                p.seen.insert(
                    format!("review-task:{}", task.id),
                    review::offer_revision(task, review.checks, now)?,
                );
                schedules.push(task.id.clone());
            }
        }
    }
    producer::save(conn, &p)?;
    // An original the new core replied to, or may have, is never answered
    // here again (kept across generations, bounded).
    for (message, _, _) in &obligations.replies {
        if !record.replied.contains(message) {
            record.replied.push(message.clone());
        }
    }
    let excess = record.replied.len().saturating_sub(MAX_REPLIED);
    record.replied.drain(..excess);
    if !obligations.open.is_empty() {
        notes.push(format!(
            "{} inbox original(s) were open in the new core: this engine reads its inbox again from its own cursor (at most a repeat)",
            obligations.open.len()
        ));
    }
    let replies = obligations.replies.clone();
    record.reverse = Some(ReverseReceipt {
        digest: digest.clone(),
        owner_revision,
        imported_at: now.timestamp_millis(),
        verified_at: None,
        carried: carried.clone(),
        schedules: schedules.clone(),
        obligations,
    });
    save_record(conn, human, entry, &record)?;
    Ok(json!({
        "imported": digest,
        "owner_revision": owner_revision,
        "carried": carried,
        "schedules_advanced": schedules,
        "replies_never_resent": replies,
        "notes": notes,
    }))
}

impl Store {
    /// The source binding the entry's producer holds now.
    pub(crate) fn heartbeat_transfer_binding(
        &self,
        human: i64,
        entry: SessionKey,
    ) -> Result<String> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        binding_of(&parent_on(&conn, human, entry)?.1)
    }

    /// Records the producer hold published in the flag store. A new
    /// generation starts a new transfer record; the same one is kept.
    pub(crate) fn heartbeat_transfer_published(
        &self,
        human: i64,
        entry: SessionKey,
        generation: u64,
        binding: &str,
        now_ms: i64,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let prior = load_record(&conn, human, entry)?;
        if prior
            .as_ref()
            .is_some_and(|r| r.generation == generation && r.binding == binding)
        {
            return Ok(());
        }
        if let Some(r) = &prior
            && r.generation >= generation
        {
            return Err(refuse(format!(
                "generation {generation} is not after the recorded {}",
                r.generation
            )));
        }
        save_record(
            &conn,
            human,
            entry,
            &Record {
                generation,
                binding: binding.into(),
                published_at: Some(now_ms),
                retires: prior.as_ref().and_then(|r| r.retires.clone()),
                replied: prior.map(|r| r.replied).unwrap_or_default(),
                ..Record::default()
            },
        )
    }

    /// The export of the entry's producer under the recorded hold (reads
    /// only). Refused unless the record names `generation`.
    pub(crate) fn heartbeat_transfer_export(
        &self,
        human: i64,
        entry: SessionKey,
        generation: u64,
        now: DateTime<Utc>,
    ) -> Result<HeartbeatExport> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let record = load_record(&conn, human, entry)?
            .filter(|r| r.generation == generation)
            .ok_or_else(|| {
                refuse(format!(
                    "no producer hold is recorded at generation {generation}"
                ))
            })?;
        export_on(
            &conn,
            human,
            entry,
            generation,
            &record.binding,
            &record.settled,
            record.retires.clone(),
            now,
        )
    }

    /// Records a written export: its digest and the ownership epoch it was
    /// written under.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn heartbeat_transfer_exported(
        &self,
        human: i64,
        entry: SessionKey,
        generation: u64,
        digest: &str,
        owner_revision: Option<u64>,
        export: &HeartbeatExport,
        now_ms: i64,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut record = load_record(&conn, human, entry)?
            .filter(|r| r.generation == generation)
            .ok_or_else(|| {
                refuse(format!(
                    "no producer hold is recorded at generation {generation}"
                ))
            })?;
        record.export = Some(ExportReceipt {
            digest: digest.into(),
            owner_revision,
            exported_at: now_ms,
            returns: export.returns.clone(),
            unreconciled: export
                .inventory
                .unreconciled
                .iter()
                .map(|u| u.batch.clone())
                .collect(),
        });
        record.reverse = None;
        save_record(&conn, human, entry, &record)
    }

    /// Imports the new core's inventory back, under the owner revision this
    /// engine holds (the app checks it under a direct admission).
    pub(crate) fn heartbeat_transfer_import(
        &self,
        human: i64,
        entry: SessionKey,
        bytes: &[u8],
        owner_revision: Option<u64>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;
        let out = import_on(&tx, human, entry, bytes, owner_revision, now)?;
        tx.commit()?;
        Ok(out)
    }

    /// Verifies the imported reverse inventory: the same document (digest)
    /// under the same binding, whose obligations recomputed from its bytes
    /// are the ones imported. Clean marks the receipt verified, and the
    /// next forward export retires it.
    pub(crate) fn heartbeat_transfer_verify(
        &self,
        human: i64,
        entry: SessionKey,
        bytes: &[u8],
        now_ms: i64,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut record = load_record(&conn, human, entry)?
            .ok_or_else(|| refuse("no producer hold was published for this entry"))?;
        let digest = digest(bytes);
        let inv = parse(bytes, entry, &record)?;
        let (_, p) = parent_on(&conn, human, entry)?;
        let recomputed = obligations(&inv, &p)?;
        let Some(reverse) = record.reverse.as_mut() else {
            return Err(refuse("no reverse inventory was imported"));
        };
        if reverse.digest != digest {
            return Err(refuse(format!(
                "the file is {digest}, the import was {}",
                reverse.digest
            )));
        }
        if reverse.obligations != recomputed {
            return Err(refuse(
                "the document's obligations are not the ones imported",
            ));
        }
        reverse.verified_at.get_or_insert(now_ms);
        let out = json!({"verified": digest, "verified_at": reverse.verified_at});
        record.retires = Some(digest.clone());
        save_record(&conn, human, entry, &record)?;
        Ok(out)
    }

    /// The owner settles an old return with no known outcome, or a batch the
    /// new core handed back, after looking at it: it is no longer carried
    /// or raised. Nothing is replayed or reviewed by this.
    pub(crate) fn heartbeat_transfer_settle(
        &self,
        human: i64,
        entry: SessionKey,
        id: &str,
    ) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut record = load_record(&conn, human, entry)?
            .ok_or_else(|| refuse("no producer hold was published for this entry"))?;
        let (_, p) = parent_on(&conn, human, entry)?;
        let own = p
            .native_returns
            .iter()
            .find(|r| r.id == id)
            .is_some_and(|r| outcome(r, &[]) == Outcome::Unknown);
        let mut carried = false;
        if let Some(reverse) = record.reverse.as_mut() {
            for c in reverse.carried.iter_mut().filter(|c| c.batch == id) {
                c.state = "settled".into();
                carried = true;
            }
        }
        if !own && !carried {
            return Err(refuse(format!(
                "{id} is neither a retained return with no known outcome nor a carried batch"
            )));
        }
        if own && !record.settled.iter().any(|s| s == id) {
            record.settled.push(id.to_owned());
        }
        save_record(&conn, human, entry, &record)?;
        Ok(json!({"settled": id}))
    }

    /// The transfer as status shows it, with late receipts: returns whose
    /// phase moved after the export (reconcile those batches in the new
    /// core under the same ids).
    pub(crate) fn heartbeat_transfer_status(&self, human: i64, entry: SessionKey) -> Result<Value> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(record) = load_record(&conn, human, entry)? else {
            return Ok(Value::Null);
        };
        let phases: BTreeMap<String, (String, bool)> = parent_on(&conn, human, entry)
            .map(|(_, p)| {
                p.native_returns
                    .iter()
                    .map(|r| (r.id.clone(), (r.phase.clone(), reviewed(r))))
                    .collect()
            })
            .unwrap_or_default();
        let late: Vec<Value> = record
            .export
            .iter()
            .flat_map(|e| e.returns.iter())
            .filter_map(|(id, then)| {
                let (now, reviewed) = phases.get(id)?;
                (now != then || *reviewed && record.export.as_ref().is_some_and(|e| e.unreconciled.contains(id)))
                    .then(|| json!({"batch": id, "exported_phase": then, "phase": now, "reviewed": reviewed}))
            })
            .collect();
        let raised = record
            .reverse
            .iter()
            .flat_map(|r| r.carried.iter())
            .filter(|c| c.state.starts_with("raised"))
            .count();
        Ok(json!({
            "generation": record.generation,
            "binding": record.binding,
            "published_at": record.published_at,
            "export": record.export.as_ref().map(|e| json!({
                "digest": e.digest,
                "owner_revision": e.owner_revision, "exported_at": e.exported_at,
                "unreconciled": e.unreconciled,
            })),
            "late_receipts": late,
            "reverse": record.reverse,
            "raised": raised,
            "settled": record.settled,
            "retires": record.retires,
            "replies_never_resent": record.replied.len(),
        }))
    }

    /// Whether this engine's producer may resume (`Err` names why not):
    /// nothing was exported under the recorded hold, or the ownership never
    /// moved since the export, or a reverse inventory was verified.
    /// Otherwise both producers stay held (design §9.4 step 6).
    pub(crate) fn heartbeat_transfer_may_release(
        &self,
        human: i64,
        entry: SessionKey,
        owner_revision_now: Option<u64>,
    ) -> Result<std::result::Result<Option<u64>, String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let Some(record) = load_record(&conn, human, entry)? else {
            return Ok(Ok(None));
        };
        let Some(export) = &record.export else {
            return Ok(Ok(Some(record.generation)));
        };
        if export.owner_revision == owner_revision_now
            || record
                .reverse
                .as_ref()
                .is_some_and(|r| r.verified_at.is_some())
        {
            return Ok(Ok(Some(record.generation)));
        }
        Ok(Err(format!(
            "the conversation moved after the export (owner revision {:?}, now {owner_revision_now:?}) and no reverse inventory was verified: both producers stay held",
            export.owner_revision
        )))
    }
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
