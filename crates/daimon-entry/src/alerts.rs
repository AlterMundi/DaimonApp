//! The core's Alerts client (#1824): what keeps failing in this conversation
//! must not fail silently once it runs on the new core.
//!
//! Each failure episode opens one Daimon Alerts incident and resolves it when
//! it ends:
//! - `topic_turns`: three or more failed turns in a row (refused before
//!   work, uncertain, or out of quota after work), with no completed turn
//!   between them; a later completed turn ends it;
//! - `identity`: the session is fenced because its identity was refused, or
//!   the owner's standing identity file is not valid (the last valid
//!   revision is served);
//! - `loop_brake`: the loop brake paused the conversation or its goal;
//! - `goal_recovery`: an active goal whose last continuation failed, and
//!   that is still so after `goal_after_seconds`.
//!
//! The contract is the old engine's (`[goal_recovery.alerts]`,
//! docs/goal-service.md): the same operator command (for example
//! `scripts/goal_recovery_alerts.py --config PRIVATE_JSON`) is given one
//! `daimon-alerts/v1` projection on its standard input and answers with the
//! service's receipt, within 8 s. Revision 1 opens, revision 2 resolves; a
//! projection is kept exactly and offered again until its receipt matches
//! (the service's upsert takes the same content again), and a resolution
//! never goes before its open is accepted.
//!
//! Each stage (open, resolved) is also given once to the daimon's general
//! conversation (`general`), attributed to this module, never as human
//! speech: an `alert` return journaled for whichever engine owns it, as the
//! old engine's `topic_failure_alert` deliveries. Nothing here starts,
//! retries or replays work, and nothing is sent to the human.
//!
//! State: `alerts.json` in the entry's directory (written whole, then
//! renamed into place).

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use daimon_core::host::HostHandle;
use daimon_core::model::{GoalStatus, InterruptCause, TurnResult};
use daimon_core::observe::Observation;
use daimon_engine_flag::{ConversationKey, EntryPoint, IngressKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::identity::Identity;
use crate::{Config, Flag, call, now};

/// Failed turns in a row that open an episode (the old engine's streak).
pub(crate) const FAILURE_STREAK: usize = 3;
/// How often the conversation is looked at.
const EVERY: Duration = Duration::from_secs(5);
/// How long the operator command may take (the old engine's deadline).
const DEADLINE: Duration = Duration::from_secs(8);
/// The largest projection and answer (the old engine's bounds).
const MAX_INPUT: usize = 16_384;
const MAX_OUTPUT: usize = 32_768;
/// The general delivery kind, as the old engine names it.
pub(crate) const KIND: &str = "topic_failure_alert";

/// The Alerts client's configuration (the old engine's
/// `[goal_recovery.alerts]`, and the general to tell).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AlertsConfig {
    /// Trusted operator argv; credentials belong in its private file.
    pub command: Vec<String>,
    pub producer_id: String,
    pub receiving_scope: String,
    pub resource_ref: String,
    /// The general conversation's key (`CHAT:THREAD`). None, or this
    /// conversation itself: no general delivery.
    #[serde(default)]
    pub general: Option<String>,
    /// How long a goal's failed continuation stays so before it is told.
    #[serde(default = "goal_after")]
    pub goal_after_seconds: u64,
}

fn goal_after() -> u64 {
    600
}

/// The kinds of episodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    TopicTurns,
    Identity,
    LoopBrake,
    GoalRecovery,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::TopicTurns => "topic_turns",
            Kind::Identity => "identity",
            Kind::LoopBrake => "loop_brake",
            Kind::GoalRecovery => "goal_recovery",
        }
    }
}

/// One episode, from its open to its resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Episode {
    pub incident: String,
    /// The two projections, kept exactly; `true` once the service accepted it.
    pub open: (Value, bool),
    #[serde(default)]
    pub resolved: Option<(Value, bool)>,
    /// The stages the general was given (`open`, `resolved`).
    #[serde(default)]
    pub told: Vec<String>,
}

/// What the client keeps.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct State {
    /// The open (or not yet fully settled) episode of each kind.
    #[serde(default)]
    pub episodes: BTreeMap<Kind, Episode>,
    /// Since when (ms) an active goal's last continuation has failed.
    #[serde(default)]
    pub goal_failing_since: Option<u64>,
}

/// A failure the conversation is in now: its kind and a bounded reason class.
pub(crate) type Failing = BTreeMap<Kind, String>;

/// A turn that failed: why, in a plain class; None for one that did not.
fn failed(result: &TurnResult) -> Option<String> {
    match result {
        TurnResult::RefusedBeforeWork { reason, .. } => {
            Some(format!("refused_{}", format!("{reason:?}").to_lowercase()))
        }
        TurnResult::Uncertain => Some("uncertain".into()),
        TurnResult::Interrupted {
            cause: InterruptCause::QuotaAfterWork { .. },
            ..
        } => Some("quota_after_work".into()),
        _ => None,
    }
}

/// The failures of the conversation in this observation.
pub(crate) fn failing(
    obs: &Observation,
    conversation: &str,
    identity: Option<&str>,
    state: &mut State,
    now_ms: u64,
    goal_after_ms: u64,
) -> Failing {
    let mut out = Failing::new();
    let mut finished: Vec<_> = obs
        .turns
        .iter()
        .filter(|t| t.conversation.as_str() == conversation)
        .filter_map(|t| t.result.as_ref().map(|r| (t, r)))
        .collect();
    finished.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    let streak: Vec<String> = finished
        .iter()
        .rev()
        .map_while(|(_, r)| failed(r))
        .collect();
    if streak.len() >= FAILURE_STREAK {
        out.insert(Kind::TopicTurns, streak[0].clone());
    }
    let conv = obs
        .conversations
        .iter()
        .find(|c| c.id.as_str() == conversation);
    if conv.is_some_and(|c| c.session_state.contains("Identity")) {
        out.insert(Kind::Identity, "identity_refused".into());
    } else if identity.is_some() {
        out.insert(Kind::Identity, "standing_identity_invalid".into());
    }
    let goal = obs
        .goals
        .iter()
        .find(|g| g.conversation.as_str() == conversation);
    if conv.is_some_and(|c| c.loop_paused.is_some())
        || goal.is_some_and(|g| g.status == GoalStatus::Active && g.braked.is_some())
    {
        out.insert(Kind::LoopBrake, "loop_brake".into());
    }
    let continuation = finished.iter().rev().find(|(t, _)| t.continuation);
    let goal_failed = goal.is_some_and(|g| g.status == GoalStatus::Active)
        && continuation.and_then(|(_, r)| failed(r)).is_some();
    if goal_failed {
        let since = *state.goal_failing_since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) >= goal_after_ms {
            let why = continuation
                .and_then(|(_, r)| failed(r))
                .unwrap_or_default();
            out.insert(Kind::GoalRecovery, why);
        }
    } else {
        state.goal_failing_since = None;
    }
    out
}

fn problem_code(kind: Kind, reason: &str) -> &'static str {
    match kind {
        Kind::Identity => "authentication_failed",
        _ if reason.contains("quota") => "quota_exhausted",
        Kind::GoalRecovery => "provider_error",
        _ => "dispatch_unresolved",
    }
}

fn summary(kind: Kind, reason: &str, name: &str) -> (String, String) {
    match kind {
        Kind::TopicTurns => (
            format!("Turns in the new-core topic {name} keep failing ({FAILURE_STREAK} or more in a row, no completed turn between them). Reason class: {reason}."),
            "Inspect the topic's turn outcomes (/v1/observe of its entry) and its harness. The human's messages are retained; this notice starts no work.".into(),
        ),
        Kind::Identity => (
            format!("The new-core topic {name} cannot use its identity ({reason})."),
            "Inspect the session's identity binding or the owner's standing identity file; the last valid revision, if any, is served.".into(),
        ),
        Kind::LoopBrake => (
            format!("The loop brake paused the new-core topic {name} or its goal (repetition or spend without progress)."),
            "Inspect the goal and the last continuations. A human message or a goal decision lifts it; this notice resumes nothing.".into(),
        ),
        Kind::GoalRecovery => (
            format!("A goal of the new-core topic {name} remains blocked: its last continuation failed ({reason})."),
            "Inspect the goal and its continuation outcomes. Acknowledging this notice does not resume work.".into(),
        ),
    }
}

/// The open projection of a new episode.
pub(crate) fn open_payload(
    a: &AlertsConfig,
    incident: &str,
    kind: Kind,
    reason: &str,
    name: &str,
    now_s: u64,
) -> Value {
    let (summary, action) = summary(kind, reason, name);
    json!({"schema": "daimon-alerts/v1", "producer_id": a.producer_id,
        "incident_id": incident, "operation_id": incident, "revision": 1,
        "receiving_scope": a.receiving_scope, "phase": kind.name(),
        "resource_ref": a.resource_ref, "severity": "error",
        "problem_code": problem_code(kind, reason), "summary": summary, "action": action,
        "source_at": now_s, "updated_at": now_s, "processing_state": "open", "work_preserved": true})
}

/// Its resolution: the same provenance, revision 2.
pub(crate) fn resolved_payload(open: &Value, now_s: u64) -> Value {
    let mut p = open.clone();
    p["revision"] = json!(2);
    p["processing_state"] = json!("resolved");
    p["updated_at"] = json!(now_s);
    p["summary"] = json!("The failure episode ended: the condition is no longer observed.");
    p["action"] =
        json!("No action is needed for this episode. No work was started by this notice.");
    p
}

/// The client's decisions for one observation: open what began, resolve what
/// ended. True when the state changed.
pub(crate) fn decide(
    a: &AlertsConfig,
    key: &str,
    name: &str,
    state: &mut State,
    now: Failing,
    now_ms: u64,
) -> bool {
    let mut changed = false;
    let seconds = now_ms / 1000;
    for (kind, episode) in &mut state.episodes {
        if !now.contains_key(kind) && episode.resolved.is_none() {
            episode.resolved = Some((resolved_payload(&episode.open.0, seconds), false));
            changed = true;
        }
    }
    for (kind, reason) in now {
        if state.episodes.contains_key(&kind) {
            continue;
        }
        let plain: String = key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let incident = format!("core-{}-{plain}-{now_ms}", kind.name());
        let open = open_payload(a, &incident, kind, &reason, name, seconds);
        state.episodes.insert(
            kind,
            Episode {
                incident,
                open: (open, false),
                resolved: None,
                told: Vec::new(),
            },
        );
        changed = true;
    }
    changed
}

/// Gives one projection to the operator command: its receipt, checked.
fn publish(a: &AlertsConfig, payload: &Value) -> Result<(), String> {
    let input = payload.to_string();
    if input.len() > MAX_INPUT {
        return Err("the projection exceeds its bound".into());
    }
    let (program, args) = a.command.split_first().ok_or("no alerts command")?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("alerts command: {e}"))?;
    let (mut stdin, stdout) = (child.stdin.take(), child.stdout.take());
    let writer = std::thread::spawn(move || stdin.as_mut().map(|s| s.write_all(input.as_bytes())));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut raw = Vec::new();
        let read = stdout.map(|s| s.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut raw));
        let _ = tx.send(read.map(|_| raw));
    });
    let started = Instant::now();
    let raw = rx.recv_timeout(DEADLINE).ok().flatten();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < DEADLINE => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let _ = writer.join();
    let raw = raw.ok_or("the alerts command did not answer in time")?;
    if raw.len() > MAX_OUTPUT || !status.is_some_and(|s| s.success()) {
        return Err("the alerts command did not accept it".into());
    }
    let receipt: Value = serde_json::from_slice(&raw).map_err(|e| format!("receipt: {e}"))?;
    for field in ["incident_id", "producer_id", "revision"] {
        if receipt[field] != payload[field] {
            return Err(format!(
                "the receipt does not match its projection ({field})"
            ));
        }
    }
    if receipt["schema"] != "daimon-alerts/v1" {
        return Err("the receipt is not daimon-alerts/v1".into());
    }
    Ok(())
}

/// What the general reads of one stage: attributed, not human speech.
pub(crate) fn general_text(config: &Config, e: &Episode, stage: &str) -> String {
    let p = if stage == "open" {
        &e.open.0
    } else {
        e.resolved.as_ref().map_or(&e.open.0, |r| &r.0)
    };
    let topic = format!(
        "\"{}\" ({})",
        config.conversation.name, config.conversation.id
    );
    let head = format!(
        "[Core topic alert · {} · {stage}]\nAttribution: the alerts module of the new core's entry serving topic {topic}, \
supervising this daimon's own topics. This is operational context for you in your general conversation, not \
human speech; it was not sent to the human.",
        e.incident
    );
    if stage == "open" {
        format!(
            "{head}\n\n{}\n{}\n\nThe human's messages in that topic are retained; do not resend them. Keep your answer \
here short: what you found and did. Tell the human only if their own action is needed. You will get one more \
notice when the episode ends.",
            p["summary"].as_str().unwrap_or_default(),
            p["action"].as_str().unwrap_or_default()
        )
    } else {
        format!(
            "{head}\n\nTopic {topic}: the episode of {} has ended. No action is needed for it. If you were repairing it, \
close that work; otherwise answer with at most one short line.",
            e.open.0["phase"].as_str().unwrap_or_default()
        )
    }
}

/// Hands a stage to the general's owner, once (its dedup).
fn tell_general(
    config: &Config,
    flag: &Flag,
    general: &str,
    e: &Episode,
    stage: &str,
) -> Result<(), String> {
    let source = format!("{}:{stage}", e.incident);
    let dedup = format!("alert:{KIND}:{source}");
    let payload = json!({ "kind": KIND, "source": source, "text": general_text(config, e, stage),
                          "dedup": dedup, "module": "alerts" });
    match flag.with(|s| {
        s.journal_for_owner(
            &ConversationKey::new(general),
            EntryPoint::Alert,
            IngressKind::Return,
            &dedup,
            &payload,
            now(),
        )
    }) {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) => Err(e.to_string()),
        None => Err("engine flag store poisoned".into()),
    }
}

/// Offers what is owed of each episode: the open, then its resolution, to
/// the service and to the general. True when the state changed.
fn deliver(config: &Config, a: &AlertsConfig, flag: &Flag, state: &mut State) -> bool {
    let general = a
        .general
        .as_deref()
        .filter(|g| *g != config.conversation.id);
    let mut changed = false;
    let mut settled = Vec::new();
    for (kind, e) in &mut state.episodes {
        if !e.open.1 {
            match publish(a, &e.open.0) {
                Ok(()) => {
                    e.open.1 = true;
                    changed = true;
                }
                Err(why) => eprintln!("daimon-entry: alert {} not accepted yet: {why}", e.incident),
            }
        }
        if e.open.1
            && let Some((payload, accepted)) = e.resolved.as_mut()
            && !*accepted
        {
            match publish(a, payload) {
                Ok(()) => {
                    *accepted = true;
                    changed = true;
                }
                Err(why) => eprintln!(
                    "daimon-entry: alert {} resolution not accepted yet: {why}",
                    e.incident
                ),
            }
        }
        for stage in ["open", "resolved"] {
            let due = stage == "open" || e.resolved.is_some();
            if let Some(general) = general.filter(|_| due && !e.told.iter().any(|t| t == stage)) {
                match tell_general(config, flag, general, e, stage) {
                    Ok(()) => {
                        e.told.push(stage.into());
                        changed = true;
                    }
                    Err(why) => eprintln!(
                        "daimon-entry: the general is not told of {} yet: {why}",
                        e.incident
                    ),
                }
            }
        }
        let told = general.is_none() || e.told.len() == 2;
        if e.resolved.as_ref().is_some_and(|r| r.1) && told {
            settled.push(*kind);
        }
    }
    for kind in settled {
        state.episodes.remove(&kind);
        changed = true;
    }
    changed
}

fn path(config: &Config) -> PathBuf {
    config.dir.join("alerts.json")
}

/// Reads the state; none yet is the default. A file that cannot be read
/// refuses the start (an open incident is never forgotten).
pub(crate) fn load(config: &Config) -> Result<State, String> {
    let path = path(config);
    match std::fs::read(&path) {
        Ok(b) => {
            serde_json::from_slice(&b).map_err(|e| format!("alerts state {}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(format!("alerts state {}: {e}", path.display())),
    }
}

fn save(config: &Config, state: &State) -> Result<(), String> {
    let path = path(config);
    let new = path.with_extension("json.new");
    let body = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
    std::fs::write(&new, body)
        .and_then(|()| std::fs::rename(&new, &path))
        .map_err(|e| e.to_string())
}

/// The client's loop, for the life of the entry.
pub(crate) fn run(
    handle: &HostHandle,
    config: &Config,
    a: &AlertsConfig,
    flag: &Flag,
    identity: Option<&Arc<Identity>>,
    mut state: State,
) {
    let id = config.conversation.id.clone();
    loop {
        let invalid = identity.and_then(|i| i.invalid());
        let (conv, mut next) = (id.clone(), state.clone());
        let goal_after_ms = a.goal_after_seconds * 1000;
        let Some(observed) = call(handle, move |core, _| {
            let now = now();
            let found = failing(
                &core.observe(),
                &conv,
                invalid.as_deref(),
                &mut next,
                now,
                goal_after_ms,
            );
            (found, next, now)
        }) else {
            return;
        };
        let (found, mut next, at) = observed;
        decide(a, &id, &config.conversation.name, &mut next, found, at);
        deliver(config, a, flag, &mut next);
        if next != state {
            match save(config, &next) {
                Ok(()) => state = next,
                // Kept in memory and written again; a restart offers again
                // what it had not written (the service takes it again).
                Err(e) => {
                    eprintln!("daimon-entry: alerts state not written: {e}");
                    state = next;
                }
            }
        }
        std::thread::sleep(EVERY);
    }
}

#[cfg(test)]
#[path = "../tests/unit/alerts.rs"]
mod tests;
