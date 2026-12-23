//! What `/status` tells a person of the conversation: the same text on
//! Telegram and in the app (the ingress' one command path).
//!
//! What the harness runs with (its model, its effort, its seat of a pool) is
//! what the adapter reported since it was last started; before its first
//! turn, the configured model and effort. Its usage or quota is not told: this
//! entry does not have it.

use daimon_core::Core;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{Goal, GoalStatus};
use daimon_core::segment::shortened;

use crate::settings::Chosen;
use crate::{Config, Reports};

/// How much of a goal's objective, or of what it waits for, `/status` shows,
/// in Telegram's units: the whole answer fits one message.
const SHOWN: usize = 800;
/// What the kit reports of the harness at each turn's start.
const MODEL: &str = "model.json";
/// The seat of its account pool the harness runs on, by its slot alone.
const SEAT: &str = "seat.json";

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
            "Status of {} (new engine)",
            chosen.name.as_deref().unwrap_or(&config.conversation.name)
        ),
        String::new(),
        format!("Harness: {harness}"),
    ];
    lines.extend(runs_with(config, reports, harness, chosen));
    if let Some(r) = &chosen.rename {
        lines.push(format!("Rename to \"{}\": not settled yet", r.name));
    }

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
        (Some(c), _) if c.loop_paused.is_some() => {
            "held by the loop brake until your next message".into()
        }
        _ => "at rest".to_string(),
    };
    lines.push(format!("State: {state}"));
    let waiting = seen
        .originals
        .iter()
        .filter(|o| o.conversation == id && matches!(o.outcome.as_str(), "queued" | "held"))
        .count();
    if waiting > 0 {
        lines.push(format!("Messages waiting: {waiting}"));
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

#[cfg(test)]
#[path = "../tests/unit/status.rs"]
mod tests;
