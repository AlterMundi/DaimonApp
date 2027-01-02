//! The `<daimon-result>` contract (review r9; cross-check item 8): the one
//! reader of a worker's declaration and the one disposition rule.
//!
//! This file is compiled into `daimon-core` (`declaration`) and, by path,
//! into `daimon-engine-flag` (its obligation ledger, which the Gateway and the entry
//! use), so the core, the ledger and the Gateway read a declaration the
//! same way while neither crate depends on the other (§7.1). It needs
//! nothing but `serde` and `serde_json`.
//!
//! Reading an answer gives two outputs, kept apart:
//!
//! - **the text a person may see**: the answer without a terminal
//!   `<daimon-result>…</daimon-result>` block, on its own line or glued to the
//!   text, valid or not: protocol metadata is never shown (M5 finding 2);
//!   the raw answer stays the caller's for diagnosis;
//! - **the declaration that credits work**: present only when the block is
//!   valid. An invalid block credits nothing: it never closes an obligation
//!   or settles an instruction.
//!
//! The contract (docs/interaction.md, "Worker coverage"): the block is the
//! answer's last line, `<daimon-result>{json}</daimon-result>` after a line
//! break that follows the answer's text. It is valid when the JSON is an
//! object with `requests` and `covered` (`completed` and `deferred`
//! optional) and no other field, the answer's text is not empty, it names at
//! least one request, every completed request is one of its requests, every
//! id is non-empty and at most 128 bytes, and the lists are bounded (64
//! requests, 128 covered, 64 completed, 128 deferred).

use serde::{Deserialize, Serialize};

/// A worker's declaration: what its answer covered, completed and deferred.
/// The worker's word, never native proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    /// The requests it answers.
    pub requests: Vec<String>,
    /// The instructions it covered.
    pub covered: Vec<String>,
    /// Requests completed (addressing one is not completing it).
    #[serde(default)]
    pub completed: Vec<String>,
    /// Instructions left open on purpose.
    #[serde(default)]
    pub deferred: Vec<String>,
}

/// What a result is for the instruction it answers, as its worker declared
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    /// Progress: the dependency stays open.
    Progress,
    /// A final answer without a declaration of completion: delivered as
    /// evidence; the dependency stays open.
    FinalUnconfirmed,
    /// A declared completion: the dependency is done.
    Completed,
}

impl Disposition {
    /// Its stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        ["progress", "final_unconfirmed", "completed"][self as usize]
    }
}

pub(super) const OPEN: &str = "<daimon-result>";
pub(super) const CLOSE: &str = "</daimon-result>";
const BOUNDS: [usize; 4] = [64, 128, 64, 128];

fn valid(body: &str, d: &Declaration) -> bool {
    let sizes = [
        d.requests.len(),
        d.covered.len(),
        d.completed.len(),
        d.deferred.len(),
    ];
    let mut ids = d
        .requests
        .iter()
        .chain(&d.covered)
        .chain(&d.completed)
        .chain(&d.deferred);
    !body.trim().is_empty()
        && sizes[0] > 0
        && sizes.iter().zip(BOUNDS).all(|(n, max)| *n <= max)
        && d.completed.iter().all(|id| d.requests.contains(id))
        && ids.all(|id| !id.is_empty() && id.len() <= 128)
}

/// The text a person may see, and the declaration when it is valid. Text
/// that does not end with a block is returned whole.
#[must_use]
pub fn split(text: &str) -> (&str, Option<Declaration>) {
    let trimmed = text.trim_end();
    let Some((body, raw)) = trimmed.strip_suffix(CLOSE).and_then(|rest| {
        rest.rfind(OPEN)
            .map(|at| (&rest[..at], &rest[at + OPEN.len()..]))
    }) else {
        return (text, None);
    };
    // Only a block on its own line credits work.
    let declaration = body
        .strip_suffix('\n')
        .and_then(|body| Some((body, serde_json::from_str::<Declaration>(raw).ok()?)))
        .filter(|(body, d)| valid(body, d))
        .map(|(_, d)| d);
    (body.trim_end(), declaration)
}

/// The one disposition rule (the native rule, the Gateway's
/// `result_status_on`), from `[declared, covered, completed, deferred]`: a
/// declaration that does not cover the instruction returns nothing; a
/// completed request is `Completed`; a deferred instruction is
/// `Progress`; anything else is `FinalUnconfirmed`, evidence that leaves
/// the dependency open. The Gateway computes the four from its own
/// records; [`disposition`] computes them from a declaration.
#[must_use]
pub fn rule(result: [bool; 4]) -> Option<Disposition> {
    match result {
        [true, false, ..] => None,
        [_, _, true, _] => Some(Disposition::Completed),
        [true, _, _, true] => Some(Disposition::Progress),
        _ => Some(Disposition::FinalUnconfirmed),
    }
}

/// The disposition of a result for one instruction, from its valid
/// declaration, by [`rule`]. `names` name the instruction (its ids on
/// the Gateway or an entry), `requests` the requests it executes; a declaration covers
/// or defers the instruction by any of them, and completes it by one of the
/// requests. No valid declaration is `FinalUnconfirmed`.
#[must_use]
pub fn disposition(
    declaration: Option<&Declaration>,
    names: &[&str],
    requests: &[&str],
) -> Option<Disposition> {
    let mentions = |ids: &[String]| {
        ids.iter()
            .any(|id| names.contains(&id.as_str()) || requests.contains(&id.as_str()))
    };
    rule([
        declaration.is_some(),
        declaration.is_some_and(|d| mentions(&d.covered)),
        declaration.is_some_and(|d| d.completed.iter().any(|id| requests.contains(&id.as_str()))),
        declaration.is_some_and(|d| mentions(&d.deferred)),
    ])
}
