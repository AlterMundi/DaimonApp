//! Sources (design §5.2): deterministic, model-free readers with bounded
//! time and bytes. A read is an [`Observation`]: the items it saw and
//! whether it saw all of them. A failed or truncated read never clears an
//! item (design §9.1): only a complete read is evidence of absence.
//!
//! `report_file` is the port of the old engine's
//! `src/store/heartbeat/reports.rs`: a regular file, opened without
//! following a link, at most 256 KiB, projected to selected JSON pointers;
//! a field holding incidents contributes its incident set (producer,
//! incident, processing state, severity), so rewording an open incident
//! offers nothing new.

use std::io::Read as _;
use std::path::Path;

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use crate::config::{Projection, Severity, SourceConfig, SourceKind};

/// The largest report document read.
pub const MAX_REPORT_BYTES: u64 = 256 * 1024;
/// The most items one read yields (more: the read is incomplete).
pub const MAX_ITEMS: usize = 256;

/// One item as a source saw it.
#[derive(Debug, Clone, PartialEq)]
pub struct ObservedItem {
    /// Where in the source (a pointer, a producer): part of its identity.
    pub scope: String,
    /// Its id within the scope.
    pub id: String,
    /// Whether it is open (an incident not resolved, a level present).
    pub open: bool,
    /// Its severity, when it has one.
    pub severity: Option<Severity>,
    /// Its significant projection: its revision is computed over this and
    /// its state and severity, never over free text.
    pub significant: Value,
    /// A short plain text for the conversation (at most 512 bytes): a
    /// preview, never the evidence.
    pub summary: String,
    /// The whole projected evidence (valid JSON, never cut: the report is
    /// bounded): inline when it fits, otherwise pinned whole.
    pub evidence: String,
}

impl ObservedItem {
    /// The revision: a digest of identity, state, severity and the
    /// significant projection (design §5.3).
    pub fn revision(&self) -> String {
        let canonical = json!([self.id, self.open, self.severity, self.significant]);
        format!("{:x}", Sha256::digest(canonical.to_string()))[..16].to_string()
    }
}

/// What one read of a source saw.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    /// Items, and whether this was all of them.
    Items {
        /// What it saw.
        items: Vec<ObservedItem>,
        /// Why the read was partial (truncated, invalid entries, over the
        /// bound): absence and resolutions then prove nothing. None: whole.
        partial: Option<String>,
    },
    /// Pages of a Matrix inbox and reply receipts (#1823 P4): validated
    /// and applied by the step against the committed cursor
    /// ([`crate::inbox`]).
    Inbox(crate::inbox::InboxRead),
    /// The read failed (never an empty successful read).
    Failed {
        /// Why, for the operator (no private path or I/O detail).
        reason: String,
    },
}

/// One read of one source.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    /// The source.
    pub source: String,
    /// When it was read.
    pub at: u64,
    /// What it saw.
    pub read: Read,
}

/// A source the driver reads between commits (never holding the core).
pub trait Source: Send {
    /// Its id.
    fn id(&self) -> &str;
    /// Reads it now.
    fn poll(&mut self, now: u64) -> Observation;
    /// Where the committed record says the next read begins (a cursored
    /// source: its cursor, whether to hold, what to inspect); taken with
    /// the snapshot the read is committed against.
    fn seek(&mut self, _position: &crate::inbox::Position) {}
}

/// The reader of a configured report file.
#[derive(Debug, Clone)]
pub struct ReportFile {
    id: String,
    path: std::path::PathBuf,
    pointers: Vec<String>,
    projection: Projection,
}

impl ReportFile {
    /// The reader of `config`, when it is a report file.
    pub fn of(config: &SourceConfig) -> Option<Self> {
        match &config.kind {
            SourceKind::ReportFile {
                path,
                pointers,
                projection,
            } => Some(Self {
                id: config.id.clone(),
                path: path.clone(),
                pointers: pointers.clone(),
                projection: *projection,
            }),
            SourceKind::Schedule { .. } | SourceKind::MatrixInbox { .. } => None,
        }
    }
}

impl Source for ReportFile {
    fn id(&self) -> &str {
        &self.id
    }

    fn poll(&mut self, now: u64) -> Observation {
        let read = match document(&self.path) {
            Ok(doc) => project(&doc, &self.pointers, self.projection),
            Err(reason) => Read::Failed { reason },
        };
        Observation {
            source: self.id.clone(),
            at: now,
            read,
        }
    }
}

/// Reads a regular report file, following no link, within the bound.
fn document(path: &Path) -> Result<Value, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc_flags());
    }
    let file = options
        .open(path)
        .map_err(|e| format!("the report cannot be opened ({:?})", e.kind()))?;
    let meta = file
        .metadata()
        .map_err(|_| "the report cannot be read".to_string())?;
    if !meta.is_file() {
        return Err("the report is not a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_REPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "the report cannot be read".to_string())?;
    if bytes.len() as u64 > MAX_REPORT_BYTES {
        return Err("the report is over 256 KiB".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "the report is not JSON".into())
}

#[cfg(unix)]
fn libc_flags() -> i32 {
    // O_NOFOLLOW | O_NONBLOCK on Linux.
    0o400_000 | 0o4000
}

/// Projects a document to items (pure; the tests drive it directly).
pub fn project(doc: &Value, pointers: &[String], projection: Projection) -> Read {
    let mut partial: Vec<String> = Vec::new();
    if doc.get("truncated").and_then(Value::as_bool) == Some(true) {
        partial.push("the report says it is truncated".into());
    }
    let mut fields = Map::new();
    for p in pointers {
        match doc.pointer(p) {
            Some(v) => {
                fields.insert(p.clone(), v.clone());
            }
            None => {
                return Read::Failed {
                    reason: format!("the report has no field {p}"),
                };
            }
        }
    }
    let receiving = doc["receiving_scope"].as_str().unwrap_or("-");
    let mut items = Vec::new();
    match projection {
        Projection::Whole => items.push(whole("document", &Value::Object(fields))),
        Projection::IncidentSet => {
            for (pointer, field) in &fields {
                match collection(field) {
                    // A collection of entries: each a valid incident, or the
                    // read is partial (an entry without an id never becomes
                    // a whole-field item, and clears nothing).
                    Some(list) => {
                        let mut invalid = 0usize;
                        for entry in list {
                            match incident(pointer, receiving, entry) {
                                Some(item) => items.push(item),
                                None => invalid += 1,
                            }
                        }
                        if invalid > 0 {
                            partial.push(format!(
                                "{invalid} entr(ies) of {pointer} are not incidents"
                            ));
                        }
                    }
                    // A separate value (a level, a state): one whole item.
                    None => items.push(whole(&component(pointer), field)),
                }
            }
        }
        Projection::AttentionReport => {
            let scope = doc["producer"].as_str().unwrap_or("report");
            for (pointer, field) in &fields {
                let Some(list) = field.as_array() else {
                    return Read::Failed {
                        reason: format!("{pointer} is not a list of report items"),
                    };
                };
                let mut invalid = 0usize;
                for entry in list {
                    match report_item(scope, pointer, entry) {
                        Some(item) => items.push(item),
                        None => invalid += 1,
                    }
                }
                if invalid > 0 {
                    partial.push(format!("{invalid} item(s) of {pointer} are invalid"));
                }
            }
        }
    }
    if items.len() > MAX_ITEMS {
        partial.push(format!("over {MAX_ITEMS} items"));
        items.truncate(MAX_ITEMS);
    }
    Read::Items {
        items,
        partial: (!partial.is_empty()).then(|| partial.join("; ")),
    }
}

fn bounded(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_string();
    }
    let mut end = most;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// A field as one item: open while present, its exact value significant.
fn whole(scope: &str, value: &Value) -> ObservedItem {
    let evidence = value.to_string();
    ObservedItem {
        scope: scope.to_string(),
        id: "value".into(),
        open: true,
        severity: None,
        significant: value.clone(),
        summary: bounded(&evidence, 512),
        evidence,
    }
}

/// The entries of an incident collection: a list or a map that is empty
/// or holds at least one object. Every entry is a member: one that is not
/// a valid incident (a null, a scalar, an object without an id) makes the
/// read partial, never turns the field into a separate value (review #1855
/// r2 §2). A non-empty list or map without any object is a separate value;
/// the gate refuses it as partial where the field held a collection before.
fn collection(value: &Value) -> Option<Vec<&Value>> {
    let entries: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => return None,
    };
    (entries.is_empty() || entries.iter().any(|e| e.is_object())).then_some(entries)
}

/// A component of a scope, encoded so that joined components never
/// collide (`%`, `#` and line breaks are escaped): `q` with producer `a#b`
/// and `q#a` with producer `b` stay two scopes (review #1855 r2 §2).
pub fn component(s: &str) -> String {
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

/// The states of an incident that close it.
const CLOSED: [&str; 4] = ["resolved", "closed", "cleared", "recovered"];

/// One incident by its actionable identity (receiving scope, producer,
/// incident; processing state and severity are its revision): free text,
/// clocks and counters are left out. None: not an incident (no id).
fn incident(pointer: &str, receiving: &str, entry: &Value) -> Option<ObservedItem> {
    let id = entry["incident_id"].as_str().filter(|s| !s.is_empty())?;
    let producer = entry["producer_id"].as_str().unwrap_or("-");
    let receiving = entry["receiving_scope"].as_str().unwrap_or(receiving);
    let state = entry["processing_state"].as_str().unwrap_or("open");
    let severity = entry["severity"].as_str().and_then(Severity::parse);
    let significant = json!({
        "producer_id": entry.get("producer_id"),
        "incident_id": id,
        "receiving_scope": receiving,
        "processing_state": state,
        "severity": entry.get("severity"),
    });
    let summary = entry["summary"]
        .as_str()
        .or_else(|| entry["problem"].as_str())
        .unwrap_or(id);
    Some(ObservedItem {
        scope: format!(
            "{}#{}#{}",
            component(pointer),
            component(receiving),
            component(producer)
        ),
        id: id.to_string(),
        open: !CLOSED.contains(&state),
        severity,
        significant,
        summary: bounded(summary, 512),
        evidence: entry.to_string(),
    })
}

/// One item of a `daimon.attention-report/v1` list. None: invalid.
fn report_item(scope: &str, pointer: &str, entry: &Value) -> Option<ObservedItem> {
    let id = entry["id"].as_str().filter(|s| !s.is_empty())?;
    let state = match entry.get("state") {
        None => "open",
        Some(v) => v.as_str()?,
    };
    let severity = match entry.get("severity") {
        None => None,
        Some(v) => Some(Severity::parse(v.as_str()?)?),
    };
    Some(ObservedItem {
        scope: format!("{}#{}", component(pointer), component(scope)),
        id: id.to_string(),
        open: !CLOSED.contains(&state),
        severity,
        significant: json!({"state": state, "significant": entry.get("significant")}),
        summary: bounded(entry["summary"].as_str().unwrap_or(id), 512),
        evidence: entry.to_string(),
    })
}

#[cfg(test)]
#[path = "../tests/unit/source.rs"]
mod tests;
