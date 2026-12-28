//! The core's Alerts client (#1824): what keeps failing in this conversation
//! must not fail silently once it runs on the new core.
//!
//! Each failure episode opens one Daimon Alerts incident and resolves it when
//! it ends:
//! - `topic_turns`: as the old guard: three failed turns (refused before
//!   work, uncertain, or out of quota after work) of the current session
//!   within an hour of the newest, itself no older than an hour, with no
//!   completed turn after them; stops and holds are neutral. A turn that
//!   completes after the newest failure ends it, nothing else;
//! - `session_start`: the session did not open three times in a row (the core
//!   tries on, later each time): its turns never begin, so none fails. A
//!   worker that opens it ends the episode, nothing else: the count starts
//!   again with the entry;
//! - `session_held`: a process of an earlier session still has it, twice in a
//!   row, and nothing here ends that process: somebody does, with the command
//!   the alert gives ([`crate::leftover`]). The person was told in the topic.
//!   It is no `session_start`, and ends when a worker opens the session;
//! - `matrix_body`: the binding of the body the conversation signs as is not
//!   verified for `body_after_seconds` (binding.rs); the conversation goes on;
//! - `identity`: the session is fenced as `IdentityRefused`, or the owner's
//!   standing identity file is not valid (the last valid revision is
//!   served), or there is no valid revision and the entry refuses to start
//!   ([`startup_refused`]: opened before the refusal, resolved by the next
//!   start that serves);
//! - `release_behind`: a day after `current` was set this entry still runs
//!   another release (crossing.rs); it says what it waits for;
//! - `release_refused`: the release that `current` names did not open here:
//!   the one before serves, or nothing does ([`told_by_start`]);
//! - `relay_down`: its relay has not listened for a minute;
//! - `entry_ends`: the entry ended and was started five times in an hour, of a
//!   release that had opened ([`told_by_start`]);
//! - `opening_refused`: the settings of projects or the store refuse the
//!   start, until one serves; apart from `entry_ends`, which its starts bring
//!   and which would hide the reason;
//! - `loop_brake`: the loop brake paused the conversation or its goal;
//! - `harness_version`: the harness runs a version other than the one its
//!   adapter was qualified with, by the adapter's own report. The turns run;
//!   it says how to qualify the version, and ends when they match;
//! - `goal_recovery`: the active goal's own continuations (its revision, its
//!   session) keep failing for `goal_after_seconds` from the first failure
//!   observed; a new revision or session supersedes the chain.
//!
//! The contract is the old engine's (`[goal_recovery.alerts]`,
//! docs/goal-service.md): the same operator command (for example
//! `scripts/goal_recovery_alerts.py --config PRIVATE_JSON`) is given one
//! `daimon-alerts/v1` projection on its standard input and answers with the
//! service's receipt, within 8 s. Revision 1 opens, revision 2 resolves.
//!
//! Every decision (its incident id, its exact projection and the general's
//! notice) is written to the state before it is offered anywhere; a state
//! that cannot be written delivers nothing until it is. Deliveries wait in an
//! ordered, bounded outbox, apart from the episodes in progress, so an
//! episode that ends and comes back opens again; each destination takes
//! them in order (a resolution never before its open there), each
//! acceptance is written at once, and a crash before that replays the same
//! content under the same key (the service's upsert and the journal's key
//! take it again).
//!
//! Each stage (open, resolved) is also given once to the daimon's general
//! conversation (`general`), attributed to this module, never as human
//! speech: an `alert` return journaled for whichever engine owns it, as the
//! old engine's `topic_failure_alert` deliveries. The receiving new core
//! takes it as routine attention (#1840): it never lifts that
//! conversation's loop brake or ends a goal's wait. Nothing here starts,
//! retries or replays work.
//!
//! An episode of failed turns is also told once to the person, in the
//! conversation itself: the cause in plain words, what happens to their
//! messages and the way out, and one all-clear when it ends (the old
//! guard's notice, #1900). None of the others is sent to the human here. An
//! MCP server that the harness did not connect is in `/status`.
//!
//! State: `alerts.json` and `alerts-later.json` in the entry's directory
//! ([`crate::alert_store`]).

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use daimon_core::contract::Holder;
use daimon_core::host::HostHandle;
use daimon_core::ids::SessionId;
use daimon_core::model::{GoalStatus, InterruptCause, TurnResult};
use daimon_core::observe::{Observation, TurnView};
use daimon_engine_flag::{ConversationKey, EntryPoint, FlagStore, IngressKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::alert_store::{self, load, save};
use crate::identity::Identity;
use crate::{Config, Flag, Reports, call, now};

/// Failed turns that open an episode (the old engine's streak), within
/// [`STREAK_WINDOW_MS`] of the newest, which is itself recent.
pub(crate) const FAILURE_STREAK: usize = 3;
/// The old guard's window (`src/store/turn_failure_guard.rs`).
pub(crate) const STREAK_WINDOW_MS: u64 = 3_600_000;
/// How many deliveries may wait at once: past it no new episode is opened
/// (counted in `overflow`, and opened once there is room); a resolution of
/// an open one always has its place.
pub(crate) const MAX_OUTBOX: usize = 64;
/// How often the conversation is looked at.
const EVERY: Duration = Duration::from_secs(5);
/// How long the operator command may take, writing its input and ending
/// included (the old engine's deadline).
const DEADLINE: Duration = Duration::from_secs(8);
/// The largest projection and answer (the old engine's bounds).
const MAX_INPUT: usize = 16_384;
const MAX_OUTPUT: usize = 32_768;
/// The general delivery kind, as the old engine names it.
pub(crate) const KIND: &str = "topic_failure_alert";
/// The fence of a session whose identity was refused, as observed.
const IDENTITY_FENCE: &str = "fenced:IdentityRefused";

/// The Alerts client's configuration (the old engine's
/// `[goal_recovery.alerts]`, and the general to tell).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AlertsConfig {
    /// Trusted operator argv; credentials belong in its private file, which
    /// names the same producer, scope and resource.
    pub command: Vec<String>,
    pub producer_id: String,
    pub receiving_scope: String,
    pub resource_ref: String,
    /// The general conversation's key (`CHAT:THREAD`). None, or this
    /// conversation itself: no general delivery.
    #[serde(default)]
    pub general: Option<String>,
    /// How long a goal's chain of failed continuations lasts before it is
    /// told.
    #[serde(default = "goal_after")]
    pub goal_after_seconds: u64,
    /// How long the Matrix body is not verified before it is told. After the
    /// start of the machine of 2026-12-27 it took up to 7 min 16 s to come back.
    #[serde(default = "body_after")]
    pub body_after_seconds: u64,
}

fn goal_after() -> u64 {
    600
}

pub(crate) fn body_after() -> u64 {
    900
}

/// The kinds of episodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    TopicTurns,
    SessionStart,
    SessionHeld,
    HarnessVersion,
    Identity,
    LoopBrake,
    GoalRecovery,
    MatrixBody,
    ReleaseBehind,
    ReleaseRefused,
    RelayDown,
    EntryEnds,
    OpeningRefused,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::TopicTurns => "topic_turns",
            Kind::SessionStart => "session_start",
            Kind::SessionHeld => "session_held",
            Kind::HarnessVersion => "harness_version",
            Kind::Identity => "identity",
            Kind::LoopBrake => "loop_brake",
            Kind::GoalRecovery => "goal_recovery",
            Kind::MatrixBody => "matrix_body",
            Kind::ReleaseBehind => "release_behind",
            Kind::ReleaseRefused => "release_refused",
            Kind::RelayDown => "relay_down",
            Kind::EntryEnds => "entry_ends",
            Kind::OpeningRefused => "opening_refused",
        }
    }
}

/// An episode in progress: its incident and the exact open projection its
/// resolution keeps the provenance of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Active {
    pub incident: String,
    pub open: Value,
    /// For failed turns: when the newest failure that opened it finished
    /// (ms); a completed turn after it ends the episode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_failure: Option<u64>,
    /// The bounded reason class it opened with (what the person is told).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// For a harness's version: the harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// The general this incident's notices go to, decided with its open and
    /// kept for its whole life, its resolution included (#1848 r3): `to`
    /// None with `pinned` is a decision to tell no general. A general named
    /// later applies to new incidents only. `pinned` false: written before
    /// the destination was kept with the episode; the general named now.
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// A stage of an episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Open,
    Resolved,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Open => "open",
            Stage::Resolved => "resolved",
        }
    }
}

/// A delivery owed, kept exactly as it was decided: replayed with the same
/// content to the service and under the same journal key to the general.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub incident: String,
    /// The name of its [`Kind`], or of one that only a later entry knows.
    pub kind: String,
    pub stage: Stage,
    /// The projection.
    pub payload: Value,
    /// The general's notice (None: no general was configured when the stage
    /// was decided).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<Value>,
    /// The general it is for, as decided with the stage: never redirected
    /// when the configuration names another one later (the journal's key is
    /// per conversation), nor dropped while it is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The service's receipt matched it.
    #[serde(default)]
    pub accepted: bool,
    /// The general's owner journaled it, or no general was configured when
    /// the stage was decided.
    #[serde(default)]
    pub told: bool,
}

/// A goal's chain of failed continuations, from its first observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GoalChain {
    pub revision: u64,
    pub session: String,
    /// When the first failure of the uninterrupted chain finished (ms), as
    /// the history shows it: a completed continuation after it starts
    /// another chain, also one seen only after a restart.
    pub first_failure: u64,
    pub since_ms: u64,
}

/// What the client keeps ([`crate::alert_store`]), written before anything of it is
/// delivered.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct State {
    /// The episode in progress of each kind.
    #[serde(default)]
    pub active: BTreeMap<Kind, Active>,
    /// The deliveries owed, in the order they were decided; each destination
    /// takes them in that order.
    #[serde(default)]
    pub outbox: Vec<Pending>,
    /// Episodes not opened because the outbox was full.
    #[serde(default)]
    pub overflow: u64,
    /// The active goal's chain of failed continuations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalChain>,
    /// The episodes of kinds that only a later entry knows, as it left them.
    #[serde(skip)]
    pub unknown: BTreeMap<String, Value>,
}

/// A failure the conversation is in now: its kind and a bounded reason class.
pub(crate) type Failing = BTreeMap<Kind, String>;

/// How a turn counts in a streak.
enum Count {
    Failed(String),
    Completed,
    /// A stop, a hold or a worker ended for one: neither.
    Neutral,
}

fn count(result: &TurnResult) -> Count {
    match result {
        TurnResult::RefusedBeforeWork { reason, .. } => {
            Count::Failed(format!("refused_{}", format!("{reason:?}").to_lowercase()))
        }
        TurnResult::Uncertain => Count::Failed("uncertain".into()),
        TurnResult::Interrupted {
            cause: InterruptCause::QuotaAfterWork { .. },
            ..
        } => Count::Failed("quota_after_work".into()),
        TurnResult::Interrupted { .. } => Count::Neutral,
        TurnResult::Completed { .. } => Count::Completed,
    }
}

fn failed(result: &TurnResult) -> Option<String> {
    match count(result) {
        Count::Failed(why) => Some(why),
        _ => None,
    }
}

/// The failures of the conversation in this observation. `state` keeps
/// the goal's chain and tells which episodes are in progress.
pub(crate) fn failing(
    obs: &Observation,
    conversation: &str,
    identity: Option<&str>,
    state: &mut State,
    now_ms: u64,
    goal_after_ms: u64,
) -> Failing {
    let mut out = Failing::new();
    let conv = obs
        .conversations
        .iter()
        .find(|c| c.id.as_str() == conversation);
    // The conversations it keeps for projects too (#1784), each session by
    // itself.
    let kept: Vec<_> = (obs.projects.iter())
        .filter(|p| p.parent.as_str() == conversation)
        .collect();
    let mut finished: Vec<(&TurnView, &TurnResult, u64)> = obs
        .turns
        .iter()
        .filter(|t| of_its_own(obs, conversation, t))
        .filter_map(|t| Some((t, t.result.as_ref()?, t.finished_at?.0)))
        .collect();
    finished.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.id.cmp(&b.0.id)));
    let sessions = conv.and_then(|c| c.session.as_ref()).into_iter();
    let mut sessions = sessions.chain(kept.iter().filter_map(|p| p.session.as_ref()));
    if let Some(why) = sessions.find_map(|s| turns_failing(&finished, s, state, now_ms)) {
        out.insert(Kind::TopicTurns, why);
    } else if conv.is_some_and(|c| c.failures_held.is_some()) {
        // The core holds it for its failed turns (#1833): the incident lasts
        // as long, however slowly they came.
        out.insert(Kind::TopicTurns, "automatic_turns_held".into());
    }
    if conv.is_some_and(|c| {
        (c.failed_opens as usize >= FAILURE_STREAK && c.held_by.is_none())
            || (state.active.contains_key(&Kind::SessionStart) && !c.serving)
    }) || (kept.iter()).any(|p| p.failed_opens as usize >= FAILURE_STREAK && p.held_by.is_none())
    {
        out.insert(Kind::SessionStart, "session_does_not_open".into());
    }
    if conv.is_some_and(|c| c.session_state == IDENTITY_FENCE) {
        out.insert(Kind::Identity, "identity_refused".into());
    } else if identity.is_some() {
        out.insert(Kind::Identity, "standing_identity_invalid".into());
    }
    let goal = obs
        .goals
        .iter()
        .find(|g| g.conversation.as_str() == conversation)
        .filter(|g| g.status == GoalStatus::Active);
    // Why, and in a second line what lifts it, both in the core's words.
    let paused = conv
        .and_then(|c| c.loop_paused.as_ref())
        .map(|p| p.reason.as_str());
    let braked = goal
        .and_then(|g| g.braked.as_ref())
        .map(|b| b.reason.as_str());
    if let Some(why) = paused.or(braked) {
        let lifts = conv.and_then(|c| c.lifted_by.as_deref());
        out.insert(
            Kind::LoopBrake,
            format!("{why}\n{}", lifts.unwrap_or_default()),
        );
    }
    // The uninterrupted chain of the active goal's own failed
    // continuations (its revision, its session; stops are neutral, a
    // completed one ends it), counted from its first observation. Another
    // chain (a new revision or session, or a completion in between, also one
    // only the history shows) starts a fresh interval; an episode open for
    // the chain before resolves first.
    let chain = goal.and_then(|g| {
        let mut why = None;
        let mut first = None;
        for (t, r, at) in finished.iter().rev() {
            if !(t.continuation && t.goal_revision == Some(g.revision) && t.session == g.session) {
                continue;
            }
            match count(r) {
                Count::Failed(w) => {
                    why.get_or_insert(w);
                    first = Some(*at);
                }
                Count::Completed => break,
                Count::Neutral => {}
            }
        }
        Some((g, why?, first?))
    });
    match chain {
        Some((g, why, first)) => {
            let same = state.goal.as_ref().is_some_and(|c| {
                c.revision == g.revision
                    && c.session == g.session.as_str()
                    && c.first_failure == first
            });
            let fresh = !same;
            if fresh {
                state.goal = Some(GoalChain {
                    revision: g.revision,
                    session: g.session.as_str().to_string(),
                    first_failure: first,
                    since_ms: now_ms,
                });
            }
            let since = state.goal.as_ref().map_or(now_ms, |c| c.since_ms);
            let resolving = fresh && state.active.contains_key(&Kind::GoalRecovery);
            if !resolving && now_ms.saturating_sub(since) >= goal_after_ms {
                out.insert(Kind::GoalRecovery, why);
            }
        }
        None => state.goal = None,
    }
    out
}

/// One session of the conversation, or of one it keeps for a project.
struct Session<'a> {
    id: &'a SessionId,
    failed_opens: u32,
    held_by: Option<&'a Holder>,
    open: bool,
}

fn sessions<'a>(obs: &'a Observation, conversation: &str) -> Vec<Session<'a>> {
    let home = obs.conversations.iter();
    let home = home.filter(|c| c.id.as_str() == conversation);
    let home = home.filter_map(|c| {
        Some(Session {
            id: c.session.as_ref()?,
            failed_opens: c.failed_opens,
            held_by: c.held_by.as_ref(),
            open: c.serving,
        })
    });
    let kept = obs.projects.iter();
    let kept = kept.filter(|p| p.parent.as_str() == conversation);
    let kept = kept.filter_map(|p| {
        Some(Session {
            id: p.session.as_ref()?,
            failed_opens: p.failed_opens,
            held_by: p.held_by.as_ref(),
            open: p.session_state == "open",
        })
    });
    home.chain(kept).collect()
}

/// The sessions that a process still has: for the health, each with the
/// command that ends it.
pub(crate) fn holders(obs: &Observation, conversation: &str, config: &Path) -> Vec<Value> {
    let held = sessions(obs, conversation).into_iter();
    held.filter_map(|s| {
        let by = s.held_by?;
        let command = crate::leftover::command(config, by);
        let why = command.is_none().then_some(crate::leftover::NO_COMMAND);
        Some(
            json!({ "session": s.id, "pid": by.pid, "start": by.start, "stopped": by.stopped,
            "unwritten": by.unwritten, "of_session": by.session, "ends_it": command,
            "needs": crate::leftover::needs(by), "no_command": why }),
        )
    })
    .collect()
}

const LOSES: &str = "It has an answer that it could not write, and its end loses it";

/// What is known of a holder before anybody ends it. Short: with what its end
/// takes and the command, the alert's action has 500 characters ([`within`]),
/// and the command comes last.
fn known(by: &Holder) -> String {
    let stopped = by
        .stopped
        .then_some("It is stopped: somebody paused it.".to_string());
    let answer = match by.unwritten {
        Some(true) => Some(format!(
            "{LOSES}; it leaves by itself once its disk takes it."
        )),
        Some(false) => None,
        None => Some("Whether it has an answer that it could not write is not known.".into()),
    };
    let said: Vec<String> = stopped.into_iter().chain(answer).collect();
    said.join(" ")
}

fn process(pid: u32, start: u64) -> String {
    format!("process {pid} (start {start})")
}

/// Whether the alert in progress says of that process that its end loses an
/// answer: the entry keeps that in its own directory.
pub(crate) fn loses(state: &State, pid: u32, start: u64) -> bool {
    let told = state.active.get(&Kind::SessionHeld);
    let told = told.and_then(|a| a.reason.as_deref()).unwrap_or_default();
    told.lines().next() == Some(&process(pid, start)) && told.contains(LOSES)
}

/// A session that a process still has when it was tried twice, as its person
/// is told: which process, the command that ends it, and what to look at
/// before. What was told goes on after a restart, until a worker opens that
/// session or it does not open for another reason.
fn held(obs: &Observation, conversation: &str, config: &Path, state: &State) -> Option<String> {
    let all = sessions(obs, conversation);
    let mut now = all.iter().filter(|s| s.failed_opens >= 2);
    if let Some((s, by)) = now.find_map(|s| Some((s, s.held_by?))) {
        let end = crate::leftover::command(config, by).map_or_else(
            || {
                format!(
                    "There is no command for it: {}.",
                    crate::leftover::NO_COMMAND
                )
            },
            |command| {
                let how = crate::leftover::needs(by).map_or_else(
                    || "See first whether it is at work. If it is hung, end it:".into(),
                    |needs| format!("It is ended {needs}. The command:"),
                );
                format!("{how} {command}")
            },
        );
        let end = format!("{} {end}", known(by));
        let end = end.trim();
        // Of which session of the topic, for its end to be known.
        return Some(format!("{}\n{end}\n{}", process(by.pid, by.start), s.id));
    }
    let open = state.active.get(&Kind::SessionHeld)?;
    let told = open.reason.as_deref().unwrap_or_default();
    let still = |s: &Session<'_>| !s.open && s.failed_opens < 2 && told.contains(s.id.as_str());
    all.iter().any(still).then(|| told.to_string())
}

/// How long the goal's failures have to go on before they are told. While the
/// person had everything paused it had no step to end their chain with, so that
/// time does not count, also what passed with no entry here or between looks.
pub(crate) fn told_after(state: &State, flag: &FlagStore, key: &str, now_ms: u64, ms: u64) -> u64 {
    let since = state.goal.as_ref().map_or(now_ms, |c| c.since_ms);
    match flag.paused_ms(&ConversationKey::new(key), since, now_ms) {
        Ok(stood) => ms.saturating_add(stood),
        Err(e) => {
            eprintln!("daimon-entry: how long everything was paused could not be read: {e}");
            ms
        }
    }
}

/// Failed turns: an episode in progress lasts until a turn completes after
/// its newest failure; a new one opens on [`FAILURE_STREAK`] failures of the
/// current session within [`STREAK_WINDOW_MS`] of the newest, itself no
/// older than that, with no completed turn after them. Stops and holds are
/// neutral: they neither count nor end a streak.
fn turns_failing(
    finished: &[(&TurnView, &TurnResult, u64)],
    session: &daimon_core::ids::SessionId,
    state: &State,
    now_ms: u64,
) -> Option<String> {
    if let Some(a) = state.active.get(&Kind::TopicTurns) {
        let since = a.newest_failure.unwrap_or(0);
        let healed = finished
            .iter()
            .any(|(_, r, at)| *at > since && matches!(count(r), Count::Completed));
        return (!healed).then(|| "continuing".into());
    }
    let mut fails = Vec::new();
    for (_, r, at) in finished
        .iter()
        .rev()
        .filter(|(t, _, _)| &t.session == session)
    {
        match count(r) {
            Count::Failed(why) => fails.push((why, *at)),
            Count::Completed => break,
            Count::Neutral => {}
        }
    }
    let (why, newest) = fails.first().cloned()?;
    let recent = now_ms.saturating_sub(newest) <= STREAK_WINDOW_MS;
    let within = fails
        .iter()
        .filter(|(_, at)| newest.saturating_sub(*at) <= STREAK_WINDOW_MS)
        .count();
    (recent && within >= FAILURE_STREAK).then_some(why)
}

/// Another version than the qualified one, from the harness's `report`: the two,
/// and in a second line what the adapter says to do about it. With no report
/// since the adapter started, an open episode stays as it is, while the
/// conversation is `on` the harness it is of.
pub(crate) fn version(report: Option<&Value>, state: &State, on: Option<&str>) -> Option<String> {
    if let Some(r) = report {
        crate::status::other_version(r).map(|(runs, qualified)| {
            let todo = r["requalify"].as_str().unwrap_or_default();
            format!("{runs} runs, {qualified} is qualified\n{todo}")
        })
    } else {
        let open = state.active.get(&Kind::HarnessVersion)?;
        let moved = on.is_some() && open.harness.is_some() && open.harness.as_deref() != on;
        open.reason.clone().filter(|_| !moved)
    }
}

/// Whether a turn is the conversation's, or of one it keeps for a project.
fn of_its_own(obs: &Observation, conversation: &str, t: &TurnView) -> bool {
    let kept = |p: &daimon_core::ProjectView| {
        p.parent.as_str() == conversation && p.conversation == t.conversation
    };
    t.conversation.as_str() == conversation || obs.projects.iter().any(kept)
}

/// When the newest failure of the current session finished, or the core held
/// the conversation for one.
fn newest_failure(obs: &Observation, conversation: &str) -> Option<u64> {
    obs.turns
        .iter()
        .filter(|t| of_its_own(obs, conversation, t))
        .filter(|t| t.result.as_ref().and_then(failed).is_some())
        .filter_map(|t| t.finished_at.map(|f| f.0))
        .chain(
            (obs.conversations.iter())
                .filter(|c| c.id.as_str() == conversation)
                .filter_map(|c| c.failures_held.as_ref().map(|h| h.at.0)),
        )
        .max()
}

fn problem_code(kind: Kind, reason: &str) -> &'static str {
    match kind {
        // Neither needs an act of the person: `authentication_failed` would
        // promise them a card for it (`dashboard/alert_lexicon.json`).
        Kind::MatrixBody => "service_unavailable",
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
        Kind::HarnessVersion => (
            format!("The new-core topic {name} runs a harness version that is not the qualified one: {}. Its turns run; what the adapter reads of it may have changed, and a report or a Stop could be lost without a word.", reason.lines().next().unwrap_or_default()),
            reason.lines().skip(1).collect(),
        ),
        Kind::SessionStart => (
            format!("The session of the new-core topic {name} does not open ({FAILURE_STREAK} or more attempts in a row): it answers nothing."),
            "Inspect the entry's log and its harness (program, login, pool, workspace). The human was told in the topic; their messages wait and are answered once it opens. The entry keeps trying.".into(),
        ),
        Kind::SessionHeld => (
            format!("The new-core topic {name} answers nothing: an earlier session's {} still has it, and nothing ends that by itself.", reason.lines().next().unwrap_or_default()),
            reason.lines().nth(1).unwrap_or_default().into(),
        ),
        Kind::Identity => (
            format!("The new-core topic {name} cannot use its identity ({reason})."),
            "Inspect the session's identity binding or the owner's standing identity file; the last valid revision, if any, is served.".into(),
        ),
        Kind::MatrixBody => (
            format!("The Matrix body of the new-core topic {name} is not verified: {reason}. Its conversation goes on; it writes no memory and neither reads nor sends the tribe's messages."),
            "Inspect the body's messaging grant and its Matrix runtime (the matrix_chat custody of the topic's MCP list). The topic checks it again every few seconds and comes back by itself; no restart is needed.".into(),
        ),
        Kind::ReleaseBehind => (
            format!("The new-core topic {name} has not crossed to the release that serves the others in a day: {reason}. It goes on working."),
            "Look at what it waits for (`daimon-release status`). It crosses by itself between two turns once that is over; end that work if it never will be.".into(),
        ),
        Kind::ReleaseRefused => (
            format!("The new-core topic {name} is not on the release that serves the others: {reason}."),
            "Look at the log of its unit. `daimon-release status` says whether it goes on with the release before or no release can take it. That last is asked again by itself every ten minutes, and ends when what is named is repaired. One that did not open is tried again when `daimon-release use` sets a release again.".into(),
        ),
        Kind::RelayDown => (
            format!("The relay of the new-core topic {name} does not listen ({reason}): nothing reaches Telegram from it. The topic goes on, in the app and with its goal."),
            "Look at the log of its relay's unit, daimon-NAME-relay: its token, its environment file and its port. What is owed is sent once it is back.".into(),
        ),
        Kind::EntryEnds => (
            format!("The entry of the new-core topic {name} keeps ending and is started again each time: {reason}. What runs when it ends is cut."),
            "Look at the log of its unit, daimon-NAME. The way out for all is `daimon-release use` of another release, as the one before. This ends once it has not happened so often for an hour.".into(),
        ),
        Kind::OpeningRefused => (
            format!("The new-core topic {name} does not open: {reason}"),
            "Put right what the reason names; the log of its unit, daimon-NAME, has it whole. It is started again each time and opens by itself then.".into(),
        ),
        Kind::LoopBrake => (
            format!("The loop brake paused the new-core topic {name} or its goal: {}.", reason.lines().next().unwrap_or_default()),
            format!("{} Nothing queued is lost; this notice resumes nothing.", reason.lines().nth(1).unwrap_or("Inspect the goal and the last continuations.")),
        ),
        Kind::GoalRecovery => (
            format!("A goal of the new-core topic {name} remains blocked: its last continuation failed ({reason})."),
            "Inspect the goal and its continuation outcomes. Acknowledging this notice does not resume work.".into(),
        ),
    }
}

/// The text as the alerts contract takes it: one line, of so many characters. A
/// longer one is refused whole, and nobody would be told: its end is left out.
fn within(text: &str, most: usize) -> String {
    let mut line: String = (text.chars())
        .map(|c| if c.is_ascii_control() { ' ' } else { c })
        .collect();
    if line.chars().count() > most {
        line = line.chars().take(most - 1).collect();
        line.push('…');
    }
    line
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
    let (summary, action) = (within(&summary, 280), within(&action, 500));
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

/// Who the client speaks for: this topic, and the general it tells.
pub(crate) struct Topic<'a> {
    pub key: &'a str,
    pub name: &'a str,
    pub general: Option<&'a str>,
}

/// The client's decisions for one observation: resolve what ended, open what
/// began. Each decision is a delivery owed, kept exactly; the caller writes
/// the state before anything is delivered. True when the state changed.
pub(crate) fn decide(
    a: &AlertsConfig,
    topic: &Topic<'_>,
    state: &mut State,
    now: &Failing,
    newest_failure: Option<u64>,
    now_ms: u64,
) -> bool {
    let mut changed = false;
    let seconds = now_ms / 1000;
    let ended: Vec<Kind> = state
        .active
        .keys()
        .filter(|k| !now.contains_key(k) || replaced(state, now, **k))
        .copied()
        .collect();
    for kind in ended {
        let Some(e) = state.active.remove(&kind) else {
            continue;
        };
        let payload = resolved_payload(&e.open, seconds);
        // The resolution goes where its open went, even when the
        // configuration names another general (or none) now.
        let to = if e.pinned {
            e.to.as_deref()
        } else {
            topic.general
        };
        state.outbox.push(pending(
            topic,
            to,
            &e.incident,
            kind,
            Stage::Resolved,
            payload,
        ));
        changed = true;
    }
    for (kind, reason) in now {
        if state.active.contains_key(kind) {
            continue;
        }
        if state.outbox.len() >= MAX_OUTBOX {
            state.overflow += 1;
            eprintln!(
                "daimon-entry: alerts outbox full ({MAX_OUTBOX}): the {} episode opens once there is room ({} so far)",
                kind.name(),
                state.overflow
            );
            changed = true;
            continue;
        }
        let plain: String = topic
            .key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let incident = format!("core-{}-{plain}-{now_ms}", kind.name());
        let open = open_payload(a, &incident, *kind, reason, topic.name, seconds);
        state.outbox.push(pending(
            topic,
            topic.general,
            &incident,
            *kind,
            Stage::Open,
            open.clone(),
        ));
        state.active.insert(
            *kind,
            Active {
                incident,
                open,
                newest_failure: (*kind == Kind::TopicTurns)
                    .then_some(newest_failure)
                    .flatten(),
                reason: Some(reason.clone()),
                harness: None,
                pinned: true,
                to: topic.general.map(str::to_string),
            },
        );
        changed = true;
    }
    changed
}

/// Another process has the session, or it turns out that its end loses an
/// answer: the episode of before is over, as its action is not right now.
fn replaced(state: &State, now: &Failing, kind: Kind) -> bool {
    let had = state.active.get(&kind).and_then(|a| a.reason.as_ref());
    let has = now.get(&kind);
    let process = |why: Option<&String>| why?.lines().next().map(str::to_string);
    let loses = |why: Option<&String>| why.is_some_and(|why| why.contains(LOSES));
    kind == Kind::SessionHeld && (process(had) != process(has) || loses(has) && !loses(had))
}

/// A stage owed: to the service, and to `general` (the incident's).
fn pending(
    topic: &Topic<'_>,
    general: Option<&str>,
    incident: &str,
    kind: Kind,
    stage: Stage,
    payload: Value,
) -> Pending {
    let notice = general.map(|_| {
        let source = format!("{incident}:{}", stage.name());
        let dedup = format!("alert:{KIND}:{source}");
        json!({ "kind": KIND, "source": source, "dedup": dedup, "module": "alerts",
                "text": general_text(topic, incident, &payload, stage) })
    });
    Pending {
        incident: incident.to_string(),
        kind: kind.name().to_string(),
        stage,
        to: general.map(str::to_string),
        told: notice.is_none(),
        payload,
        notice,
        accepted: false,
    }
}

/// Gives one projection to the operator command: its receipt, checked.
/// Writing the input, reading the answer and ending the command all fit in
/// [`DEADLINE`].
fn publish(a: &AlertsConfig, payload: &Value) -> Result<(), String> {
    let input = payload.to_string();
    if input.len() > MAX_INPUT {
        return Err("the projection exceeds its bound".into());
    }
    let (program, args) = a.command.split_first().ok_or("no alerts command")?;
    let until = Instant::now() + DEADLINE;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("alerts command: {e}"))?;
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    let (wrote_tx, wrote) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let wrote = stdin.map(|mut s| s.write_all(input.as_bytes()));
        let _ = wrote_tx.send(matches!(wrote, Some(Ok(()))));
    });
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut raw = Vec::new();
        let read = stdout.map(|s| s.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut raw));
        let _ = tx.send(read.map(|_| raw));
    });
    let left = || until.saturating_duration_since(Instant::now());
    let written = wrote.recv_timeout(left()).unwrap_or(false);
    let raw = rx.recv_timeout(left()).ok().flatten();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    if !written {
        return Err("the alerts command did not take its input in time".into());
    }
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
pub(crate) fn general_text(topic: &Topic<'_>, incident: &str, p: &Value, stage: Stage) -> String {
    let at = format!("\"{}\" ({})", topic.name, topic.key);
    let head = format!(
        "[Core topic alert · {incident} · {}]\nAttribution: the alerts module of the new core's entry serving topic {at}, \
supervising this daimon's own topics. This is operational context for you in your general conversation, not \
human speech; this text was not sent to the human.",
        stage.name()
    );
    match stage {
        Stage::Open => format!(
            "{head}\n\n{}\n{}\n\n{}The human's messages in that topic are retained; do not resend them. Keep your answer \
here short: what you found and did. Tell the human only if their own action is needed. You will get one more \
notice when the episode ends.",
            p["summary"].as_str().unwrap_or_default(),
            p["action"].as_str().unwrap_or_default(),
            if p["phase"] == Kind::TopicTurns.name() || p["phase"] == Kind::SessionHeld.name() {
                "The human reads one short notice of it in that topic, and another when it ends. "
            } else {
                ""
            }
        ),
        Stage::Resolved => format!(
            "{head}\n\nTopic {at}: the episode of {} has ended. No action is needed for it. If you were repairing it, \
close that work; otherwise answer with at most one short line.",
            p["phase"].as_str().unwrap_or_default()
        ),
    }
}

/// What the core remembers it told the person about failed turns.
const TOLD: &str = "topic_turns";
/// Told, or never to be told: no episode is open.
const ANSWERING: &str = "answering";

/// The person's notice that is due, with the state it leaves told: the open
/// episode of failed turns, or the end of one they were told of.
pub(crate) fn person(state: &State, told: Option<&str>) -> Option<(String, String)> {
    let told = told.unwrap_or(ANSWERING);
    let Some(open) = state.active.get(&Kind::TopicTurns) else {
        return (told != ANSWERING).then(|| {
            (
                ANSWERING.into(),
                "This conversation is answering again.".into(),
            )
        });
    };
    if told == open.incident {
        return None;
    }
    let reason = open.reason.as_deref().unwrap_or_default();
    let quota = reason.contains("quota");
    let why = match reason {
        _ if quota => " (the account's usage limit was reached)",
        "refused_busy" => " (its harness was busy with other work)",
        "refused_unavailable" => " (its session was unavailable)",
        "uncertain" => " (its work was cut before it ended)",
        _ => "",
    };
    // The core has said of each message it refused or cut for the quota
    // whether it is sent again: this notice does not say another thing.
    let messages = if quota || reason.starts_with("refused_") {
        "Your messages are kept; the notice of each says whether it is sent again."
    } else {
        "Your messages are kept; if you see no answer to the last one when it is back, send it again."
    };
    // A new session on the same account has the same limit.
    let way_out = if quota {
        "It answers again once the limit resets."
    } else {
        "If you would rather not wait, /renew opens a new session here."
    };
    Some((
        open.incident.clone(),
        format!("This conversation failed several times in a row{why}. {messages} {way_out}"),
    ))
}

/// Tells the person what is due, once: the core writes down with the notice
/// that it was told, so one that failed is tried at the next look.
fn tell_person(handle: &HostHandle, config: &Config, state: &State) {
    let (home, state) = (crate::ingress::home(config, None), state.clone());
    let _ = call(handle, move |core, now| {
        let due = core
            .told_state(TOLD)
            .map(|told| person(&state, told.as_deref()));
        let told = match due {
            Ok(None) => Ok(()),
            Ok(Some((is, text))) => core.notify_state(now, home, text, (TOLD, &is)),
            Err(e) => Err(e),
        };
        if let Err(e) = told {
            eprintln!("daimon-entry: the person is not told of the failed turns yet: {e}");
        }
    });
}

/// Hands a notice to the general's owner, once (its journal key).
fn tell_general(flag: &Flag, general: &str, notice: &Value) -> Result<(), String> {
    let dedup = notice["dedup"].as_str().unwrap_or_default();
    match flag.with(|s| {
        s.journal_for_owner(
            &ConversationKey::new(general),
            EntryPoint::Alert,
            IngressKind::Return,
            dedup,
            notice,
            now(),
        )
    }) {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) => Err(e.to_string()),
        None => Err("engine flag store poisoned".into()),
    }
}

/// Hands a notice to a general: `(general, notice)`.
pub(crate) type OfferGeneral<'a> = dyn FnMut(&str, &Value) -> Result<(), String> + 'a;

/// Offers what is owed, in order, to each destination: a delivery waits for
/// the ones before it there (a resolution never goes before its open). The
/// general's notices go to the general named with each stage; with no way to
/// reach it now (`offer_general` None) they wait, and are never marked told
/// unless journaled. A general that refuses a notice holds back only its own
/// later notices this pass; other generals are still told (#1848 r3). Each
/// acceptance is checkpointed at once (`checkpoint`, false: not written, and
/// nothing more is delivered now); a crash before it replays the same
/// content under the same key. What both destinations took is dropped.
pub(crate) fn deliver(
    state: &mut State,
    offer_service: &mut dyn FnMut(&Value) -> Result<(), String>,
    mut offer_general: Option<&mut OfferGeneral<'_>>,
    checkpoint: &mut dyn FnMut(&State) -> bool,
) {
    for i in 0..state.outbox.len() {
        if state.outbox[i].accepted {
            continue;
        }
        match offer_service(&state.outbox[i].payload) {
            Ok(()) => {
                state.outbox[i].accepted = true;
                if !checkpoint(state) {
                    return;
                }
            }
            Err(why) => {
                eprintln!(
                    "daimon-entry: alert {} ({}) not accepted yet: {why}",
                    state.outbox[i].incident,
                    state.outbox[i].stage.name()
                );
                break;
            }
        }
    }
    let mut held: Vec<String> = Vec::new();
    for i in 0..state.outbox.len() {
        if state.outbox[i].told {
            continue;
        }
        // Its general, as decided with it; none reachable now: it waits.
        let Some(offer) = offer_general.as_mut() else {
            break;
        };
        let (Some(to), Some(notice)) = (state.outbox[i].to.clone(), state.outbox[i].notice.clone())
        else {
            continue;
        };
        if held.contains(&to) {
            continue;
        }
        match offer(&to, &notice) {
            Ok(()) => {
                state.outbox[i].told = true;
                if !checkpoint(state) {
                    return;
                }
            }
            Err(why) => {
                eprintln!(
                    "daimon-entry: the general {to} is not told of {} ({}) yet: {why}",
                    state.outbox[i].incident,
                    state.outbox[i].stage.name()
                );
                held.push(to);
            }
        }
    }
    let before = state.outbox.len();
    state.outbox.retain(|p| !(p.accepted && p.told));
    if state.outbox.len() != before {
        checkpoint(state);
    }
}

/// The client's loop, for the life of the entry. A decision is written
/// before it is delivered: while it cannot be written nothing is delivered,
/// and the write is tried again.
pub(crate) fn run(
    handle: &HostHandle,
    config: &Config,
    flag: &Flag,
    identity: Option<&Arc<Identity>>,
    reports: &Arc<Reports>,
    crossing: Option<&crate::crossing::Crossing>,
    mut state: State,
) {
    let Some(a) = config.alerts.as_ref() else {
        return;
    };
    let id = config.conversation.id.clone();
    let general = a.general.as_deref().filter(|g| *g != id);
    let topic = Topic {
        key: &id,
        name: &config.conversation.name,
        general,
    };
    // A state read at start may hold deliveries owed: written as it is.
    // Notices decided for another general still go there (#1848 r2).
    for p in state
        .outbox
        .iter()
        .filter(|p| !p.told && p.to.as_deref() != general)
    {
        eprintln!(
            "daimon-entry: alert {} ({}) is still owed to {}, the general when it was decided; the configuration now names {}",
            p.incident,
            p.stage.name(),
            p.to.as_deref().unwrap_or("none"),
            general.unwrap_or("none")
        );
    }
    let mut relay = Relay::of(config);
    let mut dirty = alert_store::misplaced(config).is_ok_and(|kinds| !kinds.is_empty());
    loop {
        let invalid = identity.and_then(|i| i.invalid());
        let (conv, mut next) = (id.clone(), state.clone());
        let path = config.path.clone();
        let goal_after_ms = a.goal_after_seconds * 1000;
        let goal_after_ms = flag
            .with(|s| told_after(&state, s, &id, now(), goal_after_ms))
            .unwrap_or(goal_after_ms);
        let Some(observed) = call(handle, move |core, _| {
            let now = now();
            let obs = core.observe();
            let mut found = failing(
                &obs,
                &conv,
                invalid.as_deref(),
                &mut next,
                now,
                goal_after_ms,
            );
            let held = held(&obs, &conv, &path, &next);
            found.extend(held.map(|why| (Kind::SessionHeld, why)));
            let newest = newest_failure(&obs, &conv);
            let on = obs.conversations.iter().find(|c| c.id.as_str() == conv);
            (found, newest, next, now, on.and_then(|c| c.harness.clone()))
        }) else {
            return;
        };
        let (mut found, newest, mut next, at, on) = observed;
        let harness = reports.latest("harness.json");
        if let Some(why) = version(harness.as_ref(), &next, on.as_deref()) {
            found.insert(Kind::HarnessVersion, why);
        }
        let open = (next.active.get(&Kind::MatrixBody)).and_then(|open| open.reason.as_deref());
        let body = (reports.body.lock().ok())
            .and_then(|known| known.failing(open, at, crate::binding::grace(config)));
        found.extend(body.map(|why| (Kind::MatrixBody, why)));
        found.extend(
            crossing
                .and_then(|c| c.failing(handle, at))
                .map(|(refused, why)| {
                    let kind = if refused {
                        Kind::ReleaseRefused
                    } else {
                        Kind::ReleaseBehind
                    };
                    (kind, why)
                }),
        );
        found.extend(relay.silent().map(|why| (Kind::RelayDown, why)));
        let ends = crossing.and_then(|c| c.keeps_ending(at));
        found.extend(ends.map(|why| (Kind::EntryEnds, why)));
        decide(a, &topic, &mut next, &found, newest, at);
        if let (Some(open), Some(report)) = (next.active.get_mut(&Kind::HarnessVersion), harness) {
            open.harness = report["harness"].as_str().map(str::to_string);
        }
        if next != state {
            state = next;
            dirty = true;
        }
        if dirty {
            if let Err(e) = save(config, &state) {
                eprintln!("daimon-entry: alerts state not written, nothing delivered: {e}");
                std::thread::sleep(EVERY);
                continue;
            }
            dirty = false;
        }
        tell_person(handle, config, &state);
        let mut unwritten = false;
        deliver(
            &mut state,
            &mut |p| publish(a, p),
            Some(&mut |g, n| tell_general(flag, g, n)),
            &mut |s| match save(config, s) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("daimon-entry: an alert receipt is not written yet: {e}");
                    unwritten = true;
                    false
                }
            },
        );
        dirty |= unwritten;
        std::thread::sleep(EVERY);
    }
}

/// The relay of this entry, where it is one of this host.
struct Relay {
    at: Option<std::net::SocketAddr>,
    /// Since when it does not listen.
    since: Option<Instant>,
}

impl Relay {
    /// A restart of it, which a crossing does, is none.
    const SILENT: Duration = Duration::from_secs(60);

    fn of(config: &Config) -> Self {
        let url = config.telegram.strip_prefix("http://");
        let at = url.and_then(|u| u.split('/').next()?.parse().ok());
        Self { at, since: None }
    }

    /// Why it counts as down now.
    fn silent(&mut self) -> Option<String> {
        let wait = Duration::from_secs(1);
        if std::net::TcpStream::connect_timeout(&self.at?, wait).is_ok() {
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert_with(Instant::now);
        (since.elapsed() >= Self::SILENT).then(|| "no connection for a minute".into())
    }
}

/// The entry refuses to start for its standing identity (no valid revision
/// to serve): the identity episode is opened, written and offered before the
/// refusal, so it is not silent (#1848). Called only once this process holds
/// the conversation's writer lock and the flag names this engine its owner
/// (a blocked duplicate leaves the serving producer's state alone). The
/// general is the configured one, as in `run`; what was owed to it before
/// stays owed. The next start that serves resolves it; one that refuses
/// again opens nothing new.
pub(crate) fn startup_refused(config: &Config, a: &AlertsConfig, flag: &Flag, why: &str) {
    eprintln!("daimon-entry: the standing identity refuses the start: {why}");
    let why = "standing_identity_unreadable".into();
    unserved(config, a, flag, Kind::Identity, why);
}

/// The same where the settings of projects or the store refuse the start: it is
/// started again and again, and no start of it lives to say why.
pub(crate) fn opening_refused(config: &Config, a: &AlertsConfig, flag: &Flag, why: &str) {
    unserved(config, a, flag, Kind::OpeningRefused, why.into());
}

/// `daimon-entry not-opened CONFIG WHY`: `start-topic` starts nothing,
/// as no release can take the Topic, and nothing else would say so.
/// `daimon-entry keeps-ending CONFIG WHY`: it starts it once more, and the
/// entry may not live to say it.
pub(crate) fn told_by_start(kind: Kind, args: &[String]) -> i32 {
    let done = (|| {
        let [path, why] = args else {
            return Err("usage: daimon-entry not-opened|keeps-ending <config.json> WHY".into());
        };
        let config = Config::read(std::path::Path::new(path))?;
        let a = config.alerts.as_ref().ok_or("no alerts are configured")?;
        let store = daimon_engine_flag::FlagStore::open(&config.flag_store);
        let store = store.map_err(|e| e.to_string())?;
        let key = ConversationKey::new(&config.conversation.id);
        let _writer = crate::writer_lock(&config.flag_store, &key, Duration::ZERO)?;
        let flag = Flag(std::sync::Mutex::new(store));
        unserved(&config, a, &flag, kind, why.clone());
        Ok::<(), String>(())
    })();
    done.map_or_else(
        |e| {
            eprintln!("daimon-entry: {} is not told: {e}", kind.name());
            1
        },
        |()| 0,
    )
}

/// Opens an episode of a conversation that nobody serves now.
fn unserved(config: &Config, a: &AlertsConfig, flag: &Flag, kind: Kind, why: String) {
    let mut state = match load(config) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("daimon-entry: {e}");
            return;
        }
    };
    let id = config.conversation.id.clone();
    let topic = Topic {
        key: &id,
        name: &config.conversation.name,
        general: a.general.as_deref().filter(|g| *g != id),
    };
    let mut found = Failing::new();
    found.insert(kind, why);
    // What else was in progress stays so: the conversation was not observed.
    for kind in state.active.keys() {
        found.entry(*kind).or_insert_with(|| "continuing".into());
    }
    decide(a, &topic, &mut state, &found, None, now());
    if let Err(e) = save(config, &state) {
        eprintln!("daimon-entry: alerts state not written, nothing delivered: {e}");
        return;
    }
    deliver(
        &mut state,
        &mut |p| publish(a, p),
        Some(&mut |g, n| tell_general(flag, g, n)),
        &mut |s| save(config, s).is_ok(),
    );
}

#[cfg(test)]
#[path = "../tests/unit/alerts.rs"]
mod tests;
