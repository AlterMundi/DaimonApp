//! The gate of a topic that opens by itself: which capabilities of the catalog
//! it uses, and whether each is shown on the production entry.
//!
//! The catalog this binary was built with is the only list; a report brings
//! what cannot be known here: the use of the conversation, what its entry is
//! configured with and the acceptance run of the commit.
//! `scripts/topic_acceptance.py` writes it; the decision is made here.
//!
//! [`born`] judges the topic itself: a row not shown is open at its birth
//! ([`open_at_birth`]). [`class`] judges, with one report, every topic that uses
//! the same; the class is computed here from the evidence of the report.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const CATALOG: &str = include_str!("../../../docs/ecosystem-capability-catalog.md");
const SCHEMA: &str = "daimon-topic-acceptance/1";
/// How long a report speaks for the conversation: its use and its entry's
/// configuration go on changing.
const VALID_MS: u64 = 24 * 60 * 60 * 1000;

/// The commit this binary was built from, as git gave it to the build
/// (`build.rs`): `-dirty` after one whose tree was changed, `unstamped`
/// without git.
#[must_use]
pub const fn commit() -> &'static str {
    env!("DAIMON_SOURCE_COMMIT")
}

/// One keep/core row of the catalog.
#[derive(Debug, Clone, Serialize)]
struct Row {
    id: String,
    /// Per surface, whether a production scenario shows it.
    surfaces: BTreeMap<String, bool>,
    open: String,
    used: Vec<String>,
    settings: Vec<String>,
}

fn list(cell: &str) -> Vec<String> {
    cell.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "—")
        .map(str::to_string)
        .collect()
}

/// The v1 rows (class keep, gate core) of a catalog. A row that is not whole
/// has no surface, so nothing shows it.
fn rows(catalog: &str) -> Vec<Row> {
    catalog
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("| ")?.strip_suffix(" |")?;
            let c: Vec<&str> = line.split(" | ").map(str::trim).collect();
            if c.get(3) != Some(&"keep") || c.get(5) != Some(&"core") {
                return None;
            }
            let cell = |n: usize| c.get(n).copied().unwrap_or("—");
            let mut surfaces = BTreeMap::new();
            for part in cell(8).split("<br>") {
                if let Some((surface, proof)) = part.split_once(": ") {
                    surfaces.insert(surface.to_string(), proof != "missing");
                }
            }
            Some(Row {
                id: cell(0).to_string(),
                surfaces,
                open: cell(7).trim_matches('—').to_string(),
                used: list(cell(10)),
                settings: list(cell(11)),
            })
        })
        .collect()
}

fn catalogue_sha256(catalog: &str) -> String {
    format!("{:x}", Sha256::digest(catalog.as_bytes()))
}

/// What the binary asks of a report: its commit, its catalog and its rows.
#[must_use]
pub fn wanted() -> Value {
    json!({"schema": SCHEMA, "commit": commit(), "catalogue_sha256": catalogue_sha256(CATALOG), "rows": rows(CATALOG)})
}

#[derive(Debug, Deserialize)]
struct Report {
    schema: String,
    conversation: String,
    commit: String,
    catalogue_sha256: String,
    made_at: u64,
    /// The commit whose complete acceptance run passed.
    accepted_commit: String,
    /// How often each evidence of use was found.
    evidence: BTreeMap<String, u64>,
    /// Which entry settings are on.
    settings: BTreeMap<String, bool>,
}

/// An accepted report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Accepted {
    /// The commit accepted, this binary's.
    pub commit: String,
    /// The report's digest.
    pub report_sha256: String,
    /// Until when the report speaks for it.
    pub until: u64,
    /// The class whose report it was; kept with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Under its class's report, the digest of the topic's own, where its uses
    /// were measured and its class computed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_report_sha256: Option<String>,
}

/// What a topic's report says of its class.
#[derive(Debug, Clone)]
pub struct InClass {
    /// The class: what a topic of it uses, in one spelling.
    pub id: String,
    /// The digest of the report that says so.
    pub report_sha256: String,
    /// The class's acceptance, when no topic of it was judged yet: this
    /// report's own judgement, which asks nothing that is only this topic's.
    pub judged: Result<Accepted, String>,
}

/// Whether a use was found. `a+b` is both; a use the report did not measure
/// is an error, never "unused".
fn count(evidence: &BTreeMap<String, u64>, used: &str) -> Result<u64, String> {
    let mut least = u64::MAX;
    for part in used.split('+') {
        let n = match part {
            "always" => 1,
            "none" => 0,
            _ => *evidence
                .get(part)
                .ok_or_else(|| format!("the report does not say how much {part} is used"))?,
        };
        least = least.min(n);
    }
    Ok(least)
}

/// Why a row is not shown on the surfaces that `there` says are used; empty
/// when it is.
fn unshown(row: &Row, there: impl Fn(&str) -> Result<bool, String>) -> Result<Vec<String>, String> {
    let mut why = Vec::new();
    for (surface, shown) in &row.surfaces {
        if there(surface)? && !shown {
            why.push(format!("no production scenario on {surface}"));
        }
    }
    if row.surfaces.is_empty() {
        why.push("its catalog row names no surface".into());
    }
    if !row.open.is_empty() {
        why.push(format!("open: {}", row.open));
    }
    Ok(why)
}

/// The settings a row needs that the entry's configuration does not have.
fn unset(row: &Row, report: &Report) -> Result<Vec<String>, String> {
    let mut why = Vec::new();
    for s in &row.settings {
        match report.settings.get(s) {
            Some(true) => {}
            Some(false) => why.push(format!("the entry's configuration has no {s}")),
            None => return Err(format!("the report does not say whether {s} is set")),
        }
    }
    Ok(why)
}

/// A used row that this conversation would not have whole: how it is used, and
/// why it is not shown and which settings it lacks.
struct Lack {
    id: String,
    uses: Vec<String>,
    unshown: Vec<String>,
    unset: Vec<String>,
}

fn lacks(rows: &[Row], report: &Report) -> Result<Vec<Lack>, String> {
    let mut out = Vec::new();
    for row in rows {
        let mut uses = Vec::new();
        for u in &row.used {
            let n = count(&report.evidence, u)?;
            if n > 0 {
                uses.push(if u == "always" {
                    u.clone()
                } else {
                    format!("{u} {n}")
                });
            }
        }
        // A row that does not say when it is used is used.
        if uses.is_empty() && !row.used.is_empty() {
            continue;
        }
        // Telegram, the daimon and its owner are always there; the other
        // surfaces count when the conversation is used from them.
        let unshown = unshown(row, |surface| {
            Ok(matches!(surface, "telegram" | "daimon" | "owner")
                || count(&report.evidence, &format!("surface:{surface}"))? > 0)
        })?;
        let unset = unset(row, report)?;
        if !(unshown.is_empty() && unset.is_empty()) {
            out.push(Lack {
                id: row.id.clone(),
                uses,
                unshown,
                unset,
            });
        }
    }
    Ok(out)
}

/// The report, when it is of `key`, of this release and of the last day.
fn read(catalog: &str, built: &str, key: &str, text: &str, now: u64) -> Result<Report, String> {
    let again = "make it again with scripts/topic_acceptance.py";
    let report: Report = serde_json::from_str(text)
        .map_err(|e| format!("not an acceptance report ({e}); {again}"))?;
    if report.schema != SCHEMA {
        return Err(format!(
            "not an acceptance report ({}); {again}",
            report.schema
        ));
    }
    if report.conversation != key {
        return Err(format!(
            "the report is of {}, not {key}; {again}",
            report.conversation
        ));
    }
    if report.commit != built || report.accepted_commit != built {
        return Err(format!(
            "the report is of commit {} accepted at {}, and this release is {built}; {again}, with this release",
            report.commit, report.accepted_commit
        ));
    }
    if report.catalogue_sha256 != catalogue_sha256(catalog) {
        return Err(format!(
            "the report read another catalog than this release's; {again}"
        ));
    }
    if report.made_at > now.saturating_add(60_000) || now > report.made_at.saturating_add(VALID_MS)
    {
        return Err(format!("the report is not of the last 24 hours; {again}"));
    }
    Ok(report)
}

fn judged(catalog: &str, built: &str, key: &str, text: &str, now: u64) -> Result<Accepted, String> {
    let report = read(catalog, built, key, text, now)?;
    let mut missing = Vec::new();
    for lack in lacks(&rows(catalog), &report)? {
        missing.push(format!(
            "- {} (used: {}): {}",
            lack.id,
            lack.uses.join(", "),
            [lack.unshown, lack.unset].concat().join("; ")
        ));
    }
    if missing.is_empty() {
        return Ok(Accepted {
            commit: built.to_string(),
            report_sha256: catalogue_sha256(text),
            until: report.made_at.saturating_add(VALID_MS),
            class: None,
            topic_report_sha256: None,
        });
    }
    Err(format!(
        "{key} would not have {} of the capabilities it uses:\n{}\nA production scenario that shows the row clears it (its catalog row, then a new release), or the setting that it names",
        missing.len(),
        missing.join("\n")
    ))
}

/// The acceptance of a topic at its birth on the new core.
#[derive(Debug, Clone, Serialize)]
pub struct Born {
    /// The commit accepted, this binary's.
    pub commit: String,
    /// The report's digest.
    pub report_sha256: String,
    /// The rows it uses that are not shown, and why.
    pub open_at_birth: BTreeMap<String, String>,
}

fn birth(catalog: &str, built: &str, key: &str, text: &str, now: u64) -> Result<Born, String> {
    let report = read(catalog, built, key, text, now)?;
    let (mut unset, mut open_at_birth) = (Vec::new(), BTreeMap::new());
    for lack in lacks(&rows(catalog), &report)? {
        if !lack.unset.is_empty() {
            unset.push(format!("- {}: {}", lack.id, lack.unset.join("; ")));
        }
        if !lack.unshown.is_empty() {
            open_at_birth.insert(lack.id, lack.unshown.join("; "));
        }
    }
    if !unset.is_empty() {
        return Err(format!(
            "{key} would be born without what this release has:\n{}",
            unset.join("\n")
        ));
    }
    Ok(Born {
        commit: built.to_string(),
        report_sha256: catalogue_sha256(text),
        open_at_birth,
    })
}

/// Judges a report for a topic born on the new core. That it was is not the
/// report's to say: [`crate::FlagStore::born`] and
/// [`crate::FlagStore::old_history`] tell.
///
/// # Errors
///
/// Why it does not open: the settings it lacks, or what is wrong with the
/// report.
pub fn born(key: &str, report: &str, now: u64) -> Result<Born, String> {
    birth(CATALOG, commit(), key, report, now)
}

/// The rows of this release's catalog that are not shown yet and that a topic
/// served by `harness` may come to use, with why. Always read from the catalog
/// of the binary that serves, never kept: a row leaves when a release shows it.
#[must_use]
pub fn open_at_birth(harness: &str) -> BTreeMap<String, String> {
    open_rows(CATALOG, harness)
}

fn open_rows(catalog: &str, harness: &str) -> BTreeMap<String, String> {
    let rows = rows(catalog);
    let of = |part: &str| part.strip_prefix("harness:").map(|h| harness.contains(h));
    // One of no family that the catalog names may be any, as in the report.
    let known = rows
        .iter()
        .flat_map(|r| &r.used)
        .flat_map(|used| used.split('+'))
        .any(|part| of(part) == Some(true));
    // Not of the general's, nor of another harness, nor of the host alone.
    let its = |used: &String| {
        used.split('+').all(|part| match part {
            "none" | "general" => false,
            _ => !known || of(part) != Some(false),
        })
    };
    rows.iter()
        .filter(|r| r.used.is_empty() || r.used.iter().any(its))
        .filter_map(|r| {
            let why = unshown(r, |_| Ok(true)).unwrap_or_default();
            (!why.is_empty()).then(|| (r.id.clone(), why.join("; ")))
        })
        .collect()
}

/// The class of a report: every use found, the harness's too. Two topics that
/// use the same are of one class, however much each uses it.
fn class_id(report: &Report) -> String {
    let uses: Vec<&str> = report
        .evidence
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(used, _)| used.as_str())
        .collect();
    format!("class:{}", uses.join(","))
}

fn classed(catalog: &str, built: &str, key: &str, text: &str, now: u64) -> Result<InClass, String> {
    let report = read(catalog, built, key, text, now)?;
    // What its entry lacks is this topic's: a server that its session used,
    // say. No report of a class can speak for that.
    let unset: Vec<String> = lacks(&rows(catalog), &report)?
        .into_iter()
        .filter(|lack| !lack.unset.is_empty())
        .map(|lack| format!("- {}: {}", lack.id, lack.unset.join("; ")))
        .collect();
    if !unset.is_empty() {
        return Err(format!("{key} is outside its class:\n{}", unset.join("\n")));
    }
    let id = class_id(&report);
    let judged = judged(catalog, built, key, text, now).map(|accepted| Accepted {
        class: Some(id.clone()),
        ..accepted
    });
    Ok(InClass {
        id,
        report_sha256: catalogue_sha256(text),
        judged,
    })
}

/// The class of the topic a report is of, and what its judgement says for
/// all of that class.
///
/// # Errors
///
/// What is wrong with the report, or what puts the topic outside any class.
pub fn class(key: &str, report: &str, now: u64) -> Result<InClass, String> {
    classed(CATALOG, commit(), key, report, now)
}

#[cfg(test)]
#[path = "../tests/unit/acceptance.rs"]
mod tests;
