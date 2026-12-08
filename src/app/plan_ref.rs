//! The plan reference gate for fresh work dispatches. When a work record is
//! configured, the first gated dispatch under a human original cites an open
//! item of the record (`plan_ref`) or records the agreement as a new item
//! (`agreement`) in the same call; every later dispatch under that original,
//! and every attributed handoff, result or quota continuation it leads to,
//! inherits the recorded reference with no argument. Reads, replies, exact
//! original dispatch, cancels, arbiter consultations and internal recovery are
//! never gated. Without a configured record the gate is off.
use super::*;
use crate::store::{PLAN_REF_REQUIRED, PlanGate, PlanRefRefused};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

/// Operations whose fresh admission is gated (documented in capabilities).
pub(super) const GATED: [&str; 8] = [
    "session_request",
    "goal",
    "session_goal",
    "create",
    "goal_prepare",
    "matrix_request",
    "publish_tasks",
    "workflow_declare",
];
const MAX_AGREEMENT_CHARS: usize = 200;

/// The plan arguments a caller supplied; removed before an operation parses
/// its own strict arguments, so any operation tolerates them.
#[derive(Debug, Default, Clone)]
pub(super) struct PlanArg {
    pub plan_ref: Option<String>,
    pub agreement: Option<String>,
}

fn text(value: Value) -> String {
    match value {
        Value::String(text) => text,
        other => other.to_string(),
    }
}

pub(super) fn take(args: &mut Value) -> PlanArg {
    let Some(object) = args.as_object_mut() else {
        return PlanArg::default();
    };
    PlanArg {
        plan_ref: object.remove("plan_ref").map(text),
        agreement: object.remove("agreement").map(text),
    }
}

impl PlanArg {
    pub(super) fn or(self, other: PlanArg) -> PlanArg {
        PlanArg {
            plan_ref: self.plan_ref.or(other.plan_ref),
            agreement: self.agreement.or(other.agreement),
        }
    }
}

fn refused(line: impl Into<String>) -> anyhow::Error {
    PlanRefRefused(line.into()).into()
}

static UNCONFIGURED_LOGGED: AtomicBool = AtomicBool::new(false);

fn configured(shared: &AppShared) -> Option<&crate::interaction::WorkRecordConfig> {
    let record = shared
        .config
        .interaction
        .as_ref()
        .and_then(|cfg| cfg.work_record.as_ref());
    if record.is_none() && !UNCONFIGURED_LOGGED.swap(true, Ordering::Relaxed) {
        tracing::info!("No work record configured: the plan reference gate is off");
    }
    record
}

/// Item aliases (`cg-1a2b3c4d`), longer hex prefixes and full UUIDs.
pub(super) fn well_formed(reference: &str) -> bool {
    let reference = reference.trim();
    if uuid::Uuid::parse_str(reference).is_ok() {
        return true;
    }
    let Some((prefix, hex)) = reference.split_once('-') else {
        return false;
    };
    let mut chars = prefix.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && prefix.len() <= 12
        && chars.all(|c| c.is_ascii_alphanumeric())
        && (4..=32).contains(&hex.len())
        && hex.chars().all(|c| c.is_ascii_hexdigit())
}

struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

async fn run(record: &crate::interaction::WorkRecordConfig, args: &[&str]) -> Result<Outcome> {
    let (program, leading) = record
        .command
        .split_first()
        .context("work_record.command is empty")?;
    let mut command = tokio::process::Command::new(program);
    command
        .args(leading)
        .arg("--root")
        .arg(&record.root)
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let wait = Duration::from_secs(record.timeout_seconds.unwrap_or(10).clamp(1, 60));
    let output = tokio::time::timeout(wait, command.output())
        .await
        .context("work record call timed out")??;
    Ok(Outcome {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    })
}

fn unavailable(detail: &str) -> String {
    let line = detail.lines().next().unwrap_or("no detail").trim();
    tracing::warn!(
        detail = line,
        "Work record unavailable; dispatch not blocked"
    );
    line.to_owned()
}

/// Check one cited reference locally: an open item admits; a closed,
/// conflicting or unknown one is refused with its fix. An unreadable record
/// never blocks work: the well-formed reference is accepted and logged.
async fn validate(
    record: &crate::interaction::WorkRecordConfig,
    reference: &str,
) -> Result<String> {
    let reference = reference.trim();
    if !well_formed(reference) {
        return Err(refused(format!(
            "Plan reference {reference:?} is not an item alias: pass plan_ref (e.g. cg-1a2b3c4d) or agreement:\"<what we agreed>\" to record it now."
        )));
    }
    let outcome = match run(record, &["ref", reference]).await {
        Ok(outcome) => outcome,
        Err(error) => {
            unavailable(&error.to_string());
            return Ok(reference.to_owned());
        }
    };
    match outcome.code {
        Some(0) => Ok(serde_json::from_str::<Value>(&outcome.stdout)
            .ok()
            .and_then(|view| view["alias"].as_str().map(str::to_owned))
            .unwrap_or_else(|| reference.to_owned())),
        Some(3) => Err(refused(format!(
            "Plan reference {reference} is closed: pass an open plan_ref or agreement:\"<what we agreed>\" to record the new work."
        ))),
        Some(4) => Err(refused(format!(
            "Plan reference {reference} is in conflict: settle its state in the work record or pass another open plan_ref."
        ))),
        Some(2) => Err(refused(format!(
            "Plan reference {reference} is unknown in this work record: pass an existing plan_ref or agreement:\"<what we agreed>\" to record it now."
        ))),
        _ => {
            unavailable(&outcome.stderr);
            Ok(reference.to_owned())
        }
    }
}

/// Record the agreement as an open item and cite it. The item's id derives
/// from the original and the agreement text, so a retry after a refused
/// admission cites the same item instead of creating another. None when the
/// record cannot be written: the dispatch then goes ungated, logged.
async fn agree(
    shared: &AppShared,
    record: &crate::interaction::WorkRecordConfig,
    agreement: &str,
    original: &str,
) -> Result<Option<String>> {
    let agreement = agreement.trim();
    if agreement.is_empty()
        || agreement.chars().count() > MAX_AGREEMENT_CHARS
        || agreement.chars().any(char::is_control)
    {
        return Err(refused(format!(
            "agreement must be one line of 1-{MAX_AGREEMENT_CHARS} characters naming what we agreed, or pass plan_ref (e.g. cg-1a2b3c4d)."
        )));
    }
    let item = uuid::Uuid::new_v5(
        &uuid::Uuid::NAMESPACE_URL,
        format!("work-record-agreement:{original}:{agreement}").as_bytes(),
    )
    .to_string();
    let existing = match run(record, &["ref", &item]).await {
        Ok(outcome) => outcome,
        Err(error) => {
            unavailable(&error.to_string());
            return Ok(None);
        }
    };
    if matches!(existing.code, Some(0 | 3 | 4)) {
        return Ok(serde_json::from_str::<Value>(&existing.stdout)
            .ok()
            .and_then(|view| view["alias"].as_str().map(str::to_owned))
            .or(Some(item)));
    }
    let actor = super::session_goal::daimon_name(shared);
    let args = [
        "new",
        "--actor",
        actor.as_str(),
        "--item-id",
        item.as_str(),
        "--origin",
        original,
        "--",
        agreement,
    ];
    match run(record, &args).await {
        Ok(outcome) => match (outcome.code, outcome.stdout.split_whitespace().next()) {
            (Some(0), Some(alias)) if well_formed(alias) => Ok(Some(alias.to_owned())),
            _ => {
                unavailable(&outcome.stderr);
                Ok(None)
            }
        },
        Err(error) => {
            unavailable(&error.to_string());
            Ok(None)
        }
    }
}

/// The gate for one fresh admission, or None when no record is configured.
/// The work record is consulted only when the original has no recorded
/// reference yet; an inherited reference needs no argument and no call.
pub(super) async fn gate(
    shared: &AppShared,
    human: i64,
    original: Option<&str>,
    arg: &PlanArg,
    operation: &'static str,
) -> Result<Option<PlanGate>> {
    let Some(record) = configured(shared) else {
        return Ok(None);
    };
    // A turn that answers no single human original (an internal Gateway
    // turn) is not gated: the gate is about agreements with a human.
    let Some(original) = original else {
        return Ok(None);
    };
    if shared.store.plan_ref_recorded(human, original)?.is_some() {
        return Ok(Some(PlanGate {
            operation,
            supplied: None,
        }));
    }
    let supplied = if let Some(reference) = arg.plan_ref.as_deref() {
        Some(validate(record, reference).await?)
    } else if let Some(agreement) = arg.agreement.as_deref() {
        match agree(shared, record, agreement, original).await? {
            Some(alias) => Some(alias),
            // The record cannot take the agreement now: do not block work.
            None => return Ok(None),
        }
    } else {
        None
    };
    Ok(Some(PlanGate {
        operation,
        supplied,
    }))
}

/// Gate one fresh dispatch whose admission has no store transaction of its
/// own here: inherit, record the supplied reference, or refuse.
pub(super) async fn require(
    shared: &AppShared,
    human: i64,
    original: Option<&str>,
    arg: &PlanArg,
    operation: &'static str,
    request_id: Option<&str>,
) -> Result<()> {
    let Some(gate) = gate(shared, human, original, arg, operation).await? else {
        return Ok(());
    };
    if let Some(original) = original {
        shared
            .store
            .plan_ref_require(human, original, &gate, request_id)?;
    }
    Ok(())
}

/// The human original an instruction answers; a lookup failure is logged and
/// leaves the dispatch ungated rather than refusing work on a store hiccup.
pub(super) fn original_of(shared: &AppShared, human: i64, instruction: &str) -> Option<String> {
    match shared.store.plan_ref_original(human, instruction) {
        Ok(original) => original,
        Err(error) => {
            tracing::warn!(%error, "Plan reference original unavailable; dispatch not gated");
            None
        }
    }
}

/// Log a goal line set under an original with no recorded reference.
pub(super) fn note_unreferenced(shared: &AppShared, human: i64, instruction: &str) {
    if configured(shared).is_some()
        && let Some(original) = original_of(shared, human, instruction)
        && shared
            .store
            .plan_ref_recorded(human, &original)
            .ok()
            .flatten()
            .is_none()
    {
        tracing::info!(original, "Goal line set without a plan reference");
    }
}

/// The human original named by an `input_ref` argument.
pub(super) fn input_original(args: &Value) -> Option<String> {
    let reference = args.get("input_ref").or_else(|| args.get("input_update"))?;
    let reference: crate::interaction::InputReference =
        serde_json::from_value(reference.clone()).ok()?;
    reference.validate().ok()?;
    Some(crate::store::plan_original_key(&reference))
}

/// The human original behind the calling execution's current turn, when it
/// is known without guessing.
pub(super) fn turn_original(
    shared: &AppShared,
    key: SessionKey,
    human: i64,
    request: &crate::execution::ToolInvocation,
) -> Option<String> {
    let store = &shared.store;
    if store
        .interaction_instruction(&request.native_turn, human)
        .ok()
        .flatten()
        .is_some()
    {
        return original_of(shared, human, &request.native_turn);
    }
    if let Some(input) = store
        .interaction_dependency_inputs(request.local_turn, human)
        .ok()
        .and_then(|inputs| inputs.into_iter().find(|i| i.target == key))
    {
        return original_of(shared, human, &input.id);
    }
    if request.harness.is_portable() {
        return store
            .interaction_portable_entry_source(key, human, request.local_turn)
            .ok()
            .map(|source| crate::store::plan_source_key(&source));
    }
    None
}

/// Starting or reshaping a goal is work; pausing, clearing and reading are not.
pub(super) fn goal_activates(action: Option<&str>) -> bool {
    matches!(
        action.map(str::to_ascii_lowercase).as_deref(),
        Some("set" | "start" | "resume" | "replace" | "edit")
    )
}

/// Name plan_ref and agreement on the gated operations a catalog lists.
pub(super) fn document(shared: &AppShared, capabilities: &mut Value) {
    if shared
        .config
        .interaction
        .as_ref()
        .is_none_or(|cfg| cfg.work_record.is_none())
    {
        return;
    }
    let Some(operations) = capabilities["operations"].as_object_mut() else {
        return;
    };
    for name in GATED {
        let Some(operation) = operations.get_mut(name) else {
            continue;
        };
        operation["plan_reference"] = json!({
            "plan_ref": "work record item alias (e.g. cg-1a2b3c4d) or UUID; must be open",
            "agreement": format!("instead of plan_ref: what we agreed, at most {MAX_AGREEMENT_CHARS} characters; recorded now as a new item"),
            "inheritance": "Needed once per human original on a fresh dispatch; later dispatches under the same original, attributed handoffs and returns inherit it. Exact retries, reads, replies, cancels and arbiter consultations need none."
        });
    }
}

#[cfg(test)]
#[path = "plan_ref_tests.rs"]
mod tests;
