//! What `/status` tells a person of the conversation: the same text on
//! Telegram and in the app (the ingress' one command path).
//!
//! What the harness runs with (its model, its effort, its seat of a pool, how
//! much of its account's limits is left, how much of its context it uses, what
//! it offers) is what the adapter reported since it
//! was last started; before its first turn, the configured model and effort.

use daimon_core::Core;
use daimon_core::engine::people_time;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{Goal, GoalStatus};
use daimon_core::segment::shortened;
use serde_json::Value;

use crate::binding::Stands;
use crate::settings::Chosen;
use crate::{Config, Reports};

/// How much of a goal's objective, or of what it waits for, `/status` shows,
/// in Telegram's units: the whole answer fits one message.
const SHOWN: usize = 800;
/// What the kit reports of the harness at each turn's start.
const MODEL: &str = "model.json";
/// The seat of its account pool the harness runs on, by its slot alone.
const SEAT: &str = "seat.json";
/// The usage windows of the account it runs on, as its provider told them.
const USAGE: &str = "usage.json";
/// The version of the harness that runs, the qualified one, and the models and
/// commands it offers.
const HARNESS: &str = "harness.json";
/// What its first line begins with.
pub(crate) const BEGINS: &str = "Status of ";
/// How much of its context the session uses.
const CONTEXT: &str = "context.json";
/// Where the harness's latest start put the being's identity.
const PLACED: &str = "identity-placement.json";
/// A reading older than this, in seconds, is shown with its age.
const FRESH: u64 = 300;

/// The conversation's state, for a person.
pub(crate) fn text(
    core: &Core,
    now: Timestamp,
    config: &Config,
    reports: &Reports,
    chosen: &Chosen,
) -> String {
    let seen = core.observe();
    let id = ConversationId::new(&config.conversation.id);
    let view = seen.conversations.iter().find(|c| c.id == id);
    let harness = view
        .and_then(|c| c.harness.as_deref())
        .unwrap_or(&config.conversation.harness);
    let mut lines = vec![
        format!(
            "{BEGINS}{} (new engine)",
            chosen.name.as_deref().unwrap_or(&config.conversation.name)
        ),
        String::new(),
        format!("Harness: {harness}"),
    ];
    lines.extend(runs_with(config, reports, harness, chosen));
    if let Some(icon) = &chosen.icon {
        lines.push(match icon.emoji.as_deref() {
            _ if icon.id.is_empty() => "Icon: the default".to_string(),
            Some(emoji) if !emoji.is_empty() => format!("Icon: {emoji}"),
            _ => "Icon: a custom emoji".to_string(),
        });
    }
    match &chosen.rename {
        Some(r) if r.icon.is_some() => lines.push("Change of icon: not settled yet".into()),
        Some(r) => lines.push(format!("Rename to \"{}\": not settled yet", r.name)),
        None => {}
    }
    lines.extend(usage(reports.of(harness, USAGE).as_ref(), now));
    lines.push(context(reports.of(harness, CONTEXT).as_ref()));
    lines.extend(offered(reports.of(harness, HARNESS).as_ref()));
    lines.extend(placed(reports.of(harness, PLACED).as_ref()));
    lines.extend(matrix_body(reports));

    lines.extend(servers_missing(reports));

    let turn = seen.turns.iter().find(|t| {
        t.conversation == id && matches!(t.state.as_str(), "preparing" | "running" | "recovering")
    });
    let state = match (view, turn) {
        (Some(c), _) if c.stop_state.as_deref() == Some("stopping") => "stopping".into(),
        (Some(c), _) if c.stopped => "stopped (/resume continues it)".into(),
        (_, Some(t)) => {
            let minutes = now.0.saturating_sub(t.started_at.0) / 60_000;
            let doing = if t.continuation {
                "working on its goal"
            } else {
                "working on a message"
            };
            match minutes {
                0 => format!("{doing}, for less than a minute"),
                m => format!("{doing}, for {m} min"),
            }
        }
        (Some(c), _) if let Some(held) = &c.failures_held => held_words(
            held.at,
            c.failures_trial.as_deref(),
            c.loop_paused.is_some(),
        ),
        (Some(c), _) if c.loop_paused.is_some() => {
            "held by the loop brake until your next message".into()
        }
        _ => "at rest".to_string(),
    };
    lines.push(format!("State: {state}"));
    if let Some(p) = core.pause_of(&id) {
        let until = people_time(p.until);
        lines.push(format!(
            "Everything on this host is paused until {until}: what you write here is answered, and the rest goes on by itself then. /resume goes on here now."
        ));
    }
    let waiting = seen
        .originals
        .iter()
        .filter(|o| o.conversation == id && matches!(o.outcome.as_str(), "queued" | "held"))
        .count();
    if waiting > 0 {
        lines.push(format!("Messages waiting: {waiting}"));
    }
    // What it is asked about a project is worked beside it.
    for p in core.projects_of(&id) {
        let mut doing = Vec::new();
        if p.running {
            doing.push("working".to_string());
        }
        if p.queued > 0 {
            let why = p
                .waits_for
                .map_or_else(String::new, |w| format!(" for {w}"));
            doing.push(format!("{} waiting{why}", p.queued));
        }
        if !doing.is_empty() {
            let doing = shortened(&doing.join(", "), SHOWN, "… [cut]");
            lines.push(format!("Project {}: {doing}", p.project));
        }
    }

    if config.arbiter.is_some() {
        let quota = crate::core_config(config).arbiter_quota;
        let usage = core.arbiter_usage(&id);
        let used = (usage.iter()).map(|(_, u)| format!("#{}: {}", u.name, quota.words(u)));
        let used: Vec<String> = used.collect();
        lines.push(format!(
            "Arbiter, requests by who asked: {}",
            if used.is_empty() {
                "none this week".into()
            } else {
                used.join("; ")
            }
        ));
    }

    let objective = |g: &Goal| shortened(&g.objective, SHOWN, "… [cut: /goal shows it whole]");
    lines.push(match core.goal(&id) {
        Some(g) if g.status == GoalStatus::Paused => format!("Goal (paused): {}", objective(g)),
        Some(g) if g.status == GoalStatus::Active => format!("Goal (active): {}", objective(g)),
        _ => "Goal: none".into(),
    });
    if let Some(c) = view {
        let waiting = c.goal_waiting.as_deref();
        lines.extend(waiting.map(|w| shortened(w, SHOWN, "… [cut]")));
        let session = c.session.as_ref().map_or("none", |s| s.0.as_str());
        lines.push(format!("Session: {session} (revision {})", c.revision));
    }
    lines.join("\n")
}

/// Whether the Matrix body is verified, and why not; nothing where there is no
/// body.
fn matrix_body(reports: &Reports) -> Option<String> {
    let why = match crate::binding::stands(reports) {
        Stands::Verified => None,
        Stands::Lost(_, why) => Some(why),
        Stands::Without => return None,
        Stands::Unknown => crate::binding::read(reports)?.unverified,
    };
    Some(why.map_or("Matrix body: verified".into(), |why| {
        format!(
            "Matrix body: not verified, so no memory is written and the tribe's messages are neither read nor sent. Reason: {}",
            shortened(&why, SHOWN / 2, "… [cut]")
        )
    }))
}

/// The MCP servers that the harness says it has not connected, the core's own
/// too. The model reads the same with every message.
fn servers_missing(reports: &Reports) -> Option<String> {
    let report = reports.latest("mcp-servers.json")?;
    let of = |key: &str| report[key].as_array().into_iter().flatten();
    let names: Vec<&str> = of("servers")
        .chain(of("core"))
        .filter(|s| s["connected"] == false)
        .filter_map(|s| s["name"].as_str())
        .collect();
    (!names.is_empty()).then(|| {
        let names = shortened(&names.join(", "), SHOWN / 2, "… [cut]");
        format!("MCP servers not connected: {names}")
    })
}

/// A conversation held for its failed turns: since when, what it tries by
/// itself, and whether the loop brake holds it as well.
fn held_words(since: Timestamp, trial: Option<&str>, braked: bool) -> String {
    let since: String = since.rfc3339().chars().take(19).collect();
    let mut words = format!("held after failed turns since {since}Z, until your next message");
    for more in trial
        .into_iter()
        .chain(braked.then_some("the loop brake holds it too"))
    {
        words.push_str("; ");
        words.push_str(more);
    }
    words
}

/// The model, the effort and the seat the harness runs with.
fn runs_with(config: &Config, reports: &Reports, harness: &str, chosen: &Chosen) -> Vec<String> {
    let adapters = config.harness_adapters().unwrap_or_default();
    let configured = |key: &str| adapters.get(harness).and_then(|a| a.option(key));
    let reported = reports.of(harness, MODEL);
    let of = |key: &str, chosen: Option<String>| {
        let ran = reported.as_ref().and_then(|r| r[key].as_str());
        match (chosen, ran) {
            // A family of models, or a choice no turn ran with yet.
            (Some(c), Some(ran)) if c != ran => format!("{c} (chosen; the last turn: {ran})"),
            (Some(c), _) => format!("{c} (chosen)"),
            (None, ran) => ran
                .or(configured(key))
                .unwrap_or("the harness's default")
                .to_string(),
        }
    };
    let chosen = chosen.of(harness);
    let mut lines = vec![
        format!("Model: {}", of("model", chosen.model)),
        format!("Effort: {}", of("effort", chosen.effort)),
    ];
    let seat = reports.of(harness, SEAT);
    match seat.as_ref().and_then(|r| r["slot"].as_str()) {
        Some(slot) => lines.push(format!("Seat: {slot}")),
        None if configured("account-pool").is_some() => {
            lines.push("Seat: none taken since its worker started".into());
        }
        None => {}
    }
    lines
}

/// The two versions, when another than the qualified one runs.
pub(crate) fn other_version(reported: &Value) -> Option<(&str, &str)> {
    let said = |key: &str| reported[key].as_str();
    let (version, qualified) = (said("version")?, said("qualified")?);
    (version != qualified).then_some((version, qualified))
}

/// Where the identity went, when that is not before the operating text reviewed
/// for the version that runs.
fn placed(reported: Option<&Value>) -> Option<String> {
    let r = reported?;
    let said = |key: &str| r[key].as_str().unwrap_or("unknown");
    if r["outcome"] == "failed" {
        return Some("Identity: the harness did not take the start that carried it".into());
    }
    if let Some(why) = r["why"].as_str() {
        return Some(format!(
            "Identity: after the harness's own text, not before it. Reason: {}",
            shortened(why, SHOWN / 2, "… [cut]")
        ));
    }
    (r["exact"] == false).then(|| {
        format!(
            "Identity: first, with the operating text {}: there is none reviewed for {}",
            said("appendix"),
            said("version")
        )
    })
}

/// How much of its context the session used at the end of its last turn.
fn context(reported: Option<&Value>) -> String {
    let of = |key: &str| reported.and_then(|r| r[key].as_u64());
    let (Some(used), Some(window)) = (of("used"), of("window").filter(|w| *w > 0)) else {
        return "Context: the harness has told none".into();
    };
    // Rounded up: what is used is never told as less than it is.
    let percent = used.saturating_mul(100).div_ceil(window);
    format!("Context: {percent}% used ({used} of {window} tokens)")
}

/// What the harness said of itself as it started.
fn offered(reported: Option<&Value>) -> Vec<String> {
    let Some(said) = reported else {
        return Vec::new();
    };
    let names = |key: &str| -> Vec<&str> {
        let all = said[key].as_array().into_iter().flatten();
        all.filter_map(Value::as_str).collect()
    };
    let (models, commands) = (names("models"), names("commands"));
    let mut lines = Vec::new();
    if let Some((version, qualified)) = other_version(said) {
        lines.push(format!(
            "Harness version: {version}, not the qualified one ({qualified})"
        ));
    }
    if !models.is_empty() {
        let all = shortened(&models.join(", "), SHOWN / 2, "… [cut]");
        lines.push(format!("Models it offers: {all}"));
    }
    if !commands.is_empty() {
        let all = shortened(&commands.join(", "), SHOWN, "… [cut]");
        let n = commands.len();
        lines.push(format!(
            "The harness's own commands ({n}, not run from here): {all}"
        ));
    }
    lines
}

/// How much is left of each limit of the account, and until when. A window
/// that started again since it was told of says nothing of now.
fn usage(reported: Option<&Value>, now: Timestamp) -> Vec<String> {
    let seconds = now.0 / 1000;
    let windows = reported.and_then(|r| r["windows"].as_array());
    let lines: Vec<String> = windows
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let resets = w["resets_at"].as_u64().filter(|at| *at > seconds)?;
            let window = match w["minutes"].as_u64()? {
                10_080 => "weekly".into(),
                m if m % 1_440 == 0 => format!("{}-day", m / 1_440),
                m if m % 60 == 0 => format!("{}-hour", m / 60),
                m => format!("{m}-minute"),
            };
            let age = match seconds.saturating_sub(w["seen_at"].as_u64()?) {
                s if s <= FRESH => String::new(),
                s if s < 7_200 => format!(" (seen {} min ago)", s / 60),
                s => format!(" (seen {} h ago)", s / 3_600),
            };
            // Rounded down: what is left is never told as more than it is.
            let left = match w["used_percent"].as_f64() {
                Some(used) => format!("{}% left", (100.0 - used).clamp(0.0, 100.0).floor()),
                None => "how much is left was not told".into(),
            };
            let at = people_time(Timestamp(resets.saturating_mul(1000)));
            Some(format!(
                "Usage, {window} limit: {left}, resets at {at}{age}"
            ))
        })
        .collect();
    if lines.is_empty() {
        return vec!["Usage: the harness has told none".into()];
    }
    lines
}

/// Compact structured topic status for `/v1/health`: the core's live state
/// joined with the harness/model/effort/quota already tracked for `/status`.
pub(crate) fn topic_snapshot(
    ts: &daimon_core::observe::TopicStatus,
    now: Timestamp,
    config: &Config,
    reports: &Reports,
    chosen: &Chosen,
) -> Value {
    let harness = ts
        .harness
        .as_deref()
        .unwrap_or(&config.conversation.harness);
    let adapters = config.harness_adapters().unwrap_or_default();
    let configured = |key: &str| adapters.get(harness).and_then(|a| a.option(key));
    let reported = reports.of(harness, MODEL);
    let choice = chosen.of(harness);
    let pick = |key: &str, selected: Option<String>| -> Option<String> {
        selected
            .or_else(|| {
                reported
                    .as_ref()
                    .and_then(|r| r[key].as_str())
                    .map(str::to_owned)
            })
            .or_else(|| configured(key).map(str::to_owned))
    };
    let model = pick("model", choice.model);
    let effort = pick("effort", choice.effort);
    let seconds = now.0 / 1000;
    let mut usage_map = serde_json::Map::new();
    if let Some(windows) = reports
        .of(harness, USAGE)
        .and_then(|r| r["windows"].as_array().cloned())
    {
        for w in windows {
            let Some(resets) = w["resets_at"].as_u64().filter(|at| *at > seconds) else {
                continue;
            };
            let Some(used) = w["used_percent"].as_f64().filter(|u| u.is_finite()) else {
                continue;
            };
            let Some(seen) = w["seen_at"].as_u64() else {
                continue;
            };
            let prefix = match w["minutes"].as_u64() {
                Some(10_080) => "weekly",
                Some(300) => "session",
                _ => continue,
            };
            let left = (100.0 - used).clamp(0.0, 100.0).floor();
            usage_map.insert(
                format!("{prefix}_available_percent"),
                serde_json::json!(left),
            );
            usage_map.insert(format!("{prefix}_resets_at"), serde_json::json!(resets));
            usage_map.insert(format!("{prefix}_seen_at"), serde_json::json!(seen));
        }
    }
    let mut out = serde_json::json!({
        "conversation": ts.conversation,
        "harness": harness,
        "execution": ts.execution,
        "queued": ts.queued,
        "goal_state": ts.goal_state,
        "waiting_for_human": ts.waiting_for_human,
        "stopped": ts.stopped,
        "error": ts.error,
    });
    if let Some(m) = model {
        out["model"] = serde_json::json!(m);
    }
    if let Some(e) = effort {
        out["effort"] = serde_json::json!(e);
    }
    if let Some(at) = ts.work_started_at {
        out["work_started_at"] = serde_json::json!(at);
    }
    if let Some(rev) = ts.goal_revision {
        out["goal_revision"] = serde_json::json!(rev);
    }
    if let Some(tools) = ts.tools_running {
        out["tools_running"] = serde_json::json!(tools);
    }
    if let Some(at) = ts.last_conversation_at {
        out["last_conversation_at"] = serde_json::json!(at);
    }
    if !usage_map.is_empty() {
        out["usage"] = Value::Object(usage_map);
    }
    out
}

#[cfg(test)]
#[path = "../tests/unit/status.rs"]
mod tests;
