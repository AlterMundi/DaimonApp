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
/// The largest projection of one item kept as its evidence.
pub const MAX_EVIDENCE_BYTES: usize = 64 * 1024;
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
    /// A short plain text for the conversation (at most 512 bytes).
    pub summary: String,
    /// The projected evidence the conversation may read (bounded).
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
        /// False for a truncated or partial read: absence proves nothing.
        complete: bool,
    },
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
            SourceKind::Schedule { .. } => None,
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
    let truncated = doc.get("truncated").and_then(Value::as_bool) == Some(true);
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
    let mut items = Vec::new();
    match projection {
        Projection::Whole => items.push(whole("document", &Value::Object(fields))),
        Projection::IncidentSet => {
            for (pointer, field) in &fields {
                // An empty list or map is an empty incident set.
                let empty = match field {
                    Value::Array(a) => a.is_empty(),
                    Value::Object(m) => m.is_empty(),
                    _ => false,
                };
                if empty {
                    continue;
                }
                match incidents(field) {
                    Some(list) => {
                        for entry in list {
                            items.push(incident(pointer, entry));
                        }
                    }
                    None => items.push(whole(pointer, field)),
                }
            }
        }
        Projection::AttentionReport => {
            let Some(list) = doc.get("items").and_then(Value::as_array) else {
                return Read::Failed {
                    reason: "the report has no items list".into(),
                };
            };
            for entry in list {
                if let Some(item) = report_item(doc, entry) {
                    items.push(item);
                }
            }
        }
    }
    let complete = !truncated && items.len() <= MAX_ITEMS;
    items.truncate(MAX_ITEMS);
    Read::Items { items, complete }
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
        evidence: bounded(&evidence, MAX_EVIDENCE_BYTES),
    }
}

/// The incidents a field holds: a non-empty list (or map) whose every entry
/// is an object with a string `incident_id`.
fn incidents(value: &Value) -> Option<Vec<&Value>> {
    let entries: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => return None,
    };
    (!entries.is_empty() && entries.iter().all(|e| e["incident_id"].is_string())).then_some(entries)
}

/// The states of an incident that close it.
const CLOSED: [&str; 4] = ["resolved", "closed", "cleared", "recovered"];

/// One incident by its actionable identity (producer, incident, processing
/// state, severity): free text, clocks and counters are left out.
fn incident(pointer: &str, entry: &Value) -> ObservedItem {
    let producer = entry["producer_id"].as_str().unwrap_or("-");
    let id = entry["incident_id"].as_str().unwrap_or_default();
    let state = entry["processing_state"].as_str().unwrap_or("open");
    let severity = entry["severity"].as_str().and_then(Severity::parse);
    let significant = json!({
        "producer_id": entry.get("producer_id"),
        "incident_id": id,
        "processing_state": state,
        "severity": entry.get("severity"),
    });
    let summary = entry["summary"]
        .as_str()
        .or_else(|| entry["problem"].as_str())
        .unwrap_or(id);
    ObservedItem {
        scope: format!("{pointer}#{producer}"),
        id: id.to_string(),
        open: !CLOSED.contains(&state),
        severity,
        significant,
        summary: bounded(summary, 512),
        evidence: bounded(&entry.to_string(), MAX_EVIDENCE_BYTES),
    }
}

/// One item of a `daimon.attention-report/v1` document.
fn report_item(doc: &Value, entry: &Value) -> Option<ObservedItem> {
    let id = entry["id"].as_str().filter(|s| !s.is_empty())?;
    let state = entry["state"].as_str().unwrap_or("open");
    Some(ObservedItem {
        scope: doc["producer"].as_str().unwrap_or("report").to_string(),
        id: id.to_string(),
        open: !CLOSED.contains(&state),
        severity: entry["severity"].as_str().and_then(Severity::parse),
        significant: json!({"state": state, "significant": entry.get("significant")}),
        summary: bounded(entry["summary"].as_str().unwrap_or(id), 512),
        evidence: bounded(&entry.to_string(), MAX_EVIDENCE_BYTES),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(read: &Read) -> (&[ObservedItem], bool) {
        match read {
            Read::Items { items, complete } => (items, *complete),
            Read::Failed { reason } => panic!("{reason}"),
        }
    }

    #[test]
    fn rewording_an_open_incident_keeps_its_revision() {
        let doc = |summary: &str, sev: &str| {
            json!({"incidents": [{"producer_id": "p", "incident_id": "i1",
                "processing_state": "open", "severity": sev, "summary": summary,
                "updated_at": summary.len()}]})
        };
        let ptr = vec!["/incidents".to_string()];
        let a = project(&doc("disk 86%", "warning"), &ptr, Projection::IncidentSet);
        let b = project(
            &doc("disk at 87%", "warning"),
            &ptr,
            Projection::IncidentSet,
        );
        let c = project(
            &doc("disk at 99%", "critical"),
            &ptr,
            Projection::IncidentSet,
        );
        let rev = |r: &Read| items(r).0[0].revision();
        assert_eq!(rev(&a), rev(&b));
        assert_ne!(rev(&a), rev(&c));
        assert_eq!(items(&c).0[0].severity, Some(Severity::Critical));
    }

    #[test]
    fn a_truncated_report_is_an_incomplete_read() {
        let doc = json!({"truncated": true, "incidents": [{"incident_id": "i1"}]});
        let r = project(&doc, &["/incidents".into()], Projection::IncidentSet);
        assert!(!items(&r).1);
        let missing = project(&json!({}), &["/x".into()], Projection::Whole);
        assert!(matches!(missing, Read::Failed { .. }));
    }

    #[test]
    fn a_resolved_incident_is_closed_and_other_fields_are_whole() {
        let doc = json!({"incidents": [{"incident_id": "i1", "processing_state": "resolved"}],
                         "level": 3});
        let r = project(
            &doc,
            &["/incidents".into(), "/level".into()],
            Projection::IncidentSet,
        );
        let (list, complete) = items(&r);
        assert!(complete);
        assert!(!list[0].open);
        assert_eq!(list[1].scope, "/level");
        assert!(list[1].open);
    }

    #[test]
    fn a_report_file_is_read_as_a_regular_bounded_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.json");
        std::fs::write(&path, br#"{"assessment": {"level": "ok"}}"#).unwrap();
        let mut source = ReportFile {
            id: "sysops".into(),
            path: path.clone(),
            pointers: vec!["/assessment".into()],
            projection: Projection::Whole,
        };
        let o = source.poll(1);
        assert_eq!(items(&o.read).0.len(), 1);
        std::fs::write(
            &path,
            vec![b' '; usize::try_from(MAX_REPORT_BYTES).unwrap() + 1],
        )
        .unwrap();
        assert!(matches!(source.poll(2).read, Read::Failed { .. }));
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        source.path = link;
        assert!(matches!(source.poll(3).read, Read::Failed { .. }));
    }
}
