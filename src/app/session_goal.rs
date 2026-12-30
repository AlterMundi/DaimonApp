//! A session manages its own goal without a human typing /goal. It can set or
//! update the goal, pause, resume, complete, clear or read it, in its own
//! topic or, through the owner-scoped controller, in another topic of the same
//! being. Claude receives its native `/goal` command at its next turn
//! boundary, typed as one line; Codex uses its native thread goal; the other
//! harnesses use the Gateway goal loop. Every change is attributed to the
//! being, announced in the target topic and shown by /status. A human /goal
//! always overrides it; nothing here pauses, resumes or replays on its own.
use super::*;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const OPERATION: &str = "session_goal";
const ACTIONS: [&str; 6] = ["set", "status", "pause", "resume", "complete", "clear"];
const EXCERPT_CHARS: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    action: String,
    #[serde(default, alias = "objective")]
    condition: Option<String>,
    selector: Option<String>,
    request_id: Option<String>,
    #[serde(default)]
    report_to_topic: bool,
    /// The harness a prepared goal control was checked against; a topic that
    /// moved to another harness since then is refused before any effect.
    #[serde(default)]
    expected_harness: Option<String>,
}

pub(super) fn capability() -> Value {
    json!({"description":"Manage your own goal without the human typing /goal: set or update it, pause, resume, mark it complete, clear it or read it. Defaults to this topic; a selector reaches another owned topic of this being. A Claude topic receives its native /goal at its next turn boundary, a Codex topic its native thread goal, other harnesses the Gateway goal loop. Each change is attributed to you, announced in the target topic and shown in /status. The human's own /goal always overrides it.",
        "arguments":{"action":"set | status | pause | resume | complete | clear",
            "condition":"set only: the goal condition or objective, up to 4000 characters",
            "selector":"optional stable_selector from targets, or general; default this topic",
            "request_id":"optional stable identifier; the same call in the same turn returns its retained admission",
            "report_to_topic":"optional true to also show a Claude target's /goal handoff in the target topic"}})
}

/// The goal change a forwarded Claude call records once it is admitted.
pub(super) struct Note {
    target: SessionKey,
    source: SessionKey,
    action: String,
    condition: Option<String>,
    harness: &'static str,
}

fn rejected(reason: &str) -> Value {
    json!({"kind":"goal_rejected","admitted":false,"reason":reason})
}

fn excerpt(text: &str) -> String {
    let cut: String = text.chars().take(EXCERPT_CHARS).collect();
    if text.chars().count() > EXCERPT_CHARS {
        format!("{cut}…")
    } else {
        cut
    }
}

fn attribution_key(target: SessionKey) -> String {
    format!("goal_attribution:{}:{}", target.chat_id, target.thread_id)
}

/// The being's owner-selected display name; the dashboard uses the same default.
pub(super) fn daimon_name(shared: &AppShared) -> String {
    shared
        .config
        .interaction
        .as_ref()
        .and_then(|cfg| cfg.daimon_name.clone())
        .unwrap_or_else(|| "Daimon".to_owned())
}

fn topic_label(shared: &AppShared, key: SessionKey) -> String {
    match shared.config.interaction.as_ref() {
        Some(cfg) if cfg.entry() == key => "our general conversation".to_owned(),
        _ => super::routing::label(shared, key),
    }
}

/// The short system line shown in the target topic.
fn line(shared: &AppShared, note: &Note) -> String {
    let name = daimon_name(shared);
    let mut text = match (note.action.as_str(), note.condition.as_deref()) {
        ("set", Some(condition)) => format!("Goal set by {name}: {}", excerpt(condition)),
        ("pause", _) => format!("Goal paused by {name}."),
        ("resume", _) => format!("Goal resumed by {name}."),
        ("complete", _) => format!("Goal marked complete by {name}."),
        _ => format!("Goal cleared by {name}."),
    };
    if note.source != note.target {
        text.push_str(&format!(" (from {})", topic_label(shared, note.source)));
    }
    text
}

/// The action a human /goal argument names; anything else sets a condition.
pub(super) fn human_action(argument: &str) -> &'static str {
    let argument = argument.trim();
    if crate::interaction::native_claude_goal_control(&format!("/goal {argument}")) {
        return "clear";
    }
    match argument.to_ascii_lowercase().as_str() {
        "pause" => "pause",
        "resume" => "resume",
        _ => "set",
    }
}

/// Retain who last changed this topic's goal. A human /goal records the
/// human; a session call records the being and the topic it called from.
pub(super) fn record_human(shared: &AppShared, target: SessionKey, action: &str) {
    // The human's own /goal overrides a session's goal set still on its way.
    if let Some(human) = shared.config.interaction.as_ref().map(|cfg| cfg.human_id) {
        match shared.store.cancel_pending_claude_goal_sets(target, human) {
            Ok(withdrawn) if !withdrawn.is_empty() => tracing::info!(
                topic = target.thread_id,
                withdrawn = withdrawn.len(),
                "Pending native goal set withdrawn by the human's /goal"
            ),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "Pending native goal sets not checked"),
        }
    }
    let value = json!({"by":"human","action":action,"at":chrono::Utc::now().to_rfc3339()});
    if let Err(error) = shared
        .store
        .save_bot_state(&attribution_key(target), &value.to_string())
    {
        tracing::warn!(%error, "Goal attribution not retained");
    }
}

/// Retain that the repetition guard cleared this topic's goal.
pub(super) fn record_guard(shared: &AppShared, target: SessionKey) {
    let value = json!({"by":"guard","action":"clear","at":chrono::Utc::now().to_rfc3339()});
    if let Err(error) = shared
        .store
        .save_bot_state(&attribution_key(target), &value.to_string())
    {
        tracing::warn!(%error, "Goal attribution not retained");
    }
}

fn record_session(shared: &AppShared, note: &Note) -> Value {
    let value = json!({"by":"session","actor":daimon_name(shared),
        "source_topic":note.source,"source_label":topic_label(shared, note.source),
        "action":note.action,"condition":note.condition.as_deref().map(excerpt),
        "harness":note.harness,"at":chrono::Utc::now().to_rfc3339()});
    if let Err(error) = shared
        .store
        .save_bot_state(&attribution_key(note.target), &value.to_string())
    {
        tracing::warn!(%error, "Goal attribution not retained");
    }
    value
}

/// The last attributed change of this topic's goal, if retained.
pub(super) fn last_change(shared: &AppShared, target: SessionKey) -> Option<Value> {
    serde_json::from_str(
        &shared
            .store
            .bot_state_value(&attribution_key(target))
            .ok()??,
    )
    .ok()
}

/// The /status line for the last attributed goal change, if any.
pub(super) fn status_line(shared: &AppShared, target: SessionKey) -> Option<String> {
    let value: Value = serde_json::from_str(
        &shared
            .store
            .bot_state_value(&attribution_key(target))
            .ok()??,
    )
    .ok()?;
    let action = match value["action"].as_str()? {
        "set" => "set",
        "pause" => "paused",
        "resume" => "resumed",
        "complete" => "marked complete",
        "clear" => "cleared",
        _ => "changed",
    };
    let when = value["at"]
        .as_str()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
        .map(|at| {
            format!(
                " · {} (Argentina)",
                crate::limits::people_time(at).format("%Y-%m-%d %H:%M")
            )
        })
        .unwrap_or_default();
    if value["by"] == "human" {
        return Some(format!("Goal last {action} by you{when}"));
    }
    if value["by"] == "guard" {
        return Some(format!("Goal last {action} by the repetition guard{when}"));
    }
    let mut text = format!(
        "Goal last {action} by {}",
        value["actor"].as_str().unwrap_or("Daimon")
    );
    if value["source_topic"] != json!(target)
        && let Some(label) = value["source_label"].as_str()
    {
        text.push_str(&format!(" from {label}"));
    }
    text.push_str(&when);
    if let Some(condition) = value["condition"].as_str() {
        text.push_str(&format!(": {condition}"));
    }
    Some(text)
}

/// Record the change and announce it in the target topic, in call order. The
/// announcement is best effort and bounded: the record and the /status line are
/// kept without it.
async fn announce(app: &App, note: &Note) -> Value {
    let record = record_session(&app.shared, note);
    let text = line(&app.shared, note);
    let target = note.target;
    match tokio::time::timeout(
        Duration::from_secs(5),
        super::new_core::say_where_they_are(
            app,
            target,
            &format!("goal-{}", uuid::Uuid::now_v7()),
            &text,
        ),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::debug!(%error, "Goal announcement not delivered"),
        Err(_) => tracing::debug!("Goal announcement unconfirmed"),
    }
    record
}

impl Note {
    /// The harness this forwarded goal was planned for.
    pub(super) fn harness(&self) -> &'static str {
        self.harness
    }
}

/// A forwarded Claude goal is announced once, when it is newly admitted.
pub(super) async fn settle(app: &App, note: Note, response: &Value) -> Option<Value> {
    if response["kind"] == "local_session_request" && response["new_admission"] == true {
        Some(announce(app, &note).await)
    } else {
        None
    }
}

/// A final `/goal …` line in the reply of a harness that has no outbound
/// controller (Muse, the Antigravity SDK, Goose): the reply without that line
/// and the session_goal arguments it names.
pub(super) fn reply_directive(text: &str) -> Option<(String, Value)> {
    let trimmed = text.trim_end();
    let (body, last) = match trimmed.rfind('\n') {
        Some(index) => (&trimmed[..index], &trimmed[index + 1..]),
        None => ("", trimmed),
    };
    let argument = last.trim().strip_prefix("/goal ")?.trim();
    if argument.is_empty() || argument.chars().count() > 4000 {
        return None;
    }
    let action = argument.to_ascii_lowercase();
    let arguments = match action.as_str() {
        "pause" | "resume" | "complete" | "clear" => json!({"action":action}),
        _ if crate::interaction::native_claude_goal_control(&format!("/goal {argument}")) => {
            json!({"action":"clear"})
        }
        _ => json!({"action":"set","condition":argument}),
    };
    Some((body.trim_end().to_owned(), arguments))
}

/// Apply a reply's own goal line to its topic. The receiver yields the
/// /status line to show when the reply held nothing else. It runs as its own
/// task, as controller calls do: a Codex target can queue a goal turn.
pub(super) fn apply_reply_directive(
    app: &App,
    input: &crate::interaction::Instruction,
    arguments: Value,
) -> oneshot::Receiver<Option<String>> {
    let (send, receive) = oneshot::channel();
    let app = app.clone();
    let (target, human, id) = (input.target, input.human_id, input.id.clone());
    tokio::spawn(async move {
        let shown = async {
            let cfg = super::routing::profile(&app.shared)?;
            plan(&app, &cfg, target, human, &id, Some(id.clone()), arguments).await
        }
        .await;
        let shown = match shown {
            Ok(Plan::Done(value)) if value["attribution"].is_object() => {
                status_line(&app.shared, target)
            }
            Ok(Plan::Done(value)) => {
                tracing::warn!(outcome = %value, "Reply goal line not applied");
                None
            }
            Ok(Plan::Claude(..)) => None,
            Err(error) => {
                tracing::warn!(%error, "Reply goal line not applied");
                None
            }
        };
        let _ = send.send(shown);
    });
    receive
}

pub(super) enum Plan {
    /// Already answered: Codex native or Gateway loop, or a rejection.
    Done(Value),
    /// Forward to the existing Claude goal operation with these arguments.
    Claude(Value, Note),
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn plan(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    key: SessionKey,
    human: i64,
    native_turn: &str,
    parent: Option<String>,
    arguments: Value,
) -> Result<Plan> {
    let Ok(args) = serde_json::from_value::<Args>(arguments) else {
        return Ok(Plan::Done(rejected(
            "Supply action (set|status|pause|resume|complete|clear), condition for set, and an optional selector (default this topic).",
        )));
    };
    let action = args.action.trim().to_ascii_lowercase();
    if !ACTIONS.contains(&action.as_str()) {
        return Ok(Plan::Done(rejected(
            "action must be set, status, pause, resume, complete or clear.",
        )));
    }
    let condition = args
        .condition
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_owned);
    match (action.as_str(), condition.as_deref()) {
        ("set", Some(c)) if c.chars().count() <= 4000 => {}
        ("set", _) => {
            return Ok(Plan::Done(rejected(
                "set needs a condition of at most 4000 characters.",
            )));
        }
        (_, Some(_)) => return Ok(Plan::Done(rejected("Only set takes a condition."))),
        _ => {}
    }
    let target = match args.selector.as_deref() {
        None => key,
        Some(selector) => {
            let selected = selector
                .strip_prefix("/self#")
                .or_else(|| selector.strip_prefix('#'))
                .unwrap_or(selector);
            let targets = if selected == "general" {
                vec![cfg.entry()]
            } else {
                cfg.resolve(selected)
            };
            if targets.len() != 1 {
                return Ok(Plan::Done(
                    json!({"kind":"clarification_required","selector":selector,"candidates":targets,"admitted":false}),
                ));
            }
            targets[0]
        }
    };
    if cfg.arbiter(target).is_some() || cfg.arbiter(key).is_some() {
        return Ok(Plan::Done(rejected(super::goals::ARBITER_GOAL_REFUSAL)));
    }
    if action != "status" && app.shared.store.stop_fenced(target)? {
        return Ok(Plan::Done(rejected(
            "Coordinated Stop holds this topic; no goal change was submitted.",
        )));
    }
    let engine = if super::general::claude(&app.shared, target).is_some() {
        Some(crate::interaction::ForegroundEngine::Claude)
    } else {
        super::routing::portable_topic(&app.shared, target).map(|(engine, _)| engine)
    };
    let harness = engine.map_or("codex", |engine| engine.name());
    if args
        .expected_harness
        .as_deref()
        .is_some_and(|expected| expected != harness)
    {
        return Ok(Plan::Done(rejected(
            "The topic's harness changed since the goal control was prepared; nothing was sent.",
        )));
    }
    let note = |harness| Note {
        target,
        source: key,
        action: action.clone(),
        condition: condition.clone(),
        harness,
    };
    let label = topic_label(&app.shared, target);
    let (mut value, harness) = match engine {
        None => (
            super::goals::session_control(app, target, human, &action, condition.as_deref())
                .await?,
            "codex",
        ),
        // The Claude-served general takes the command as one attributed
        // delivery of its own native session. A call from the general's own
        // turn (a human original, a delivery or a quota continuation: never a
        // routed instruction) is anchored to that turn's exact controller
        // execution, already verified by the caller; any other caller needs
        // its current parent instruction.
        Some(crate::interaction::ForegroundEngine::Claude) if target == cfg.entry() => {
            // A daimon sets, clears and reads its own goal from any turn of
            // the general (human originals, goal rounds and duty deliveries
            // alike). Only repetition is guarded, below.
            let anchor = match parent {
                Some(parent) => parent,
                None if key == cfg.entry() => native_turn.to_owned(),
                None => {
                    return Ok(Plan::Done(rejected(
                        "This turn has no current Gateway instruction to carry the goal command.",
                    )));
                }
            };
            let command = match (action.as_str(), condition.as_deref()) {
                ("set", Some(c)) => format!("/goal {c}"),
                ("status", None) => "/goal".to_owned(),
                // Claude has no native completion: a met goal is cleared.
                ("clear" | "complete", None) => "/goal clear".to_owned(),
                _ => {
                    return Ok(Plan::Done(rejected(
                        "Pause and resume aren't available for the general conversation's Claude goal yet; clear it, or set it again with its condition.",
                    )));
                }
            };
            if action == "set" && !super::general::goal_set(&command) {
                return Ok(Plan::Done(rejected(
                    "That condition reads as a goal control; state the goal condition itself.",
                )));
            }
            let request_id = args.request_id.clone().unwrap_or_else(|| {
                let seed = format!(
                    "{native_turn}|{}|{}|{action}|{}",
                    target.chat_id,
                    target.thread_id,
                    condition.as_deref().unwrap_or_default()
                );
                format!(
                    "goal-{}",
                    Uuid::new_v5(&Uuid::NAMESPACE_OID, seed.as_bytes()).simple()
                )
            });
            if request_id.is_empty()
                || request_id.len() > 128
                || !request_id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            {
                return Ok(Plan::Done(rejected(
                    "request_id must be 1-128 letters, digits, _ or -.",
                )));
            }
            // The same request of the same anchor is the same delivery.
            let source = format!("{anchor}:{request_id}");
            // A re-arm of the goal already active is a no-op, and a run of
            // re-arms trips the repetition guard: never a second round.
            if action == "set"
                && app
                    .shared
                    .store
                    .general_delivery(&crate::store::general_delivery_id(
                        crate::store::GOAL_KIND,
                        &source,
                        1,
                    ))?
                    .is_none()
                && let Some(mut guarded) =
                    super::general::goal_rearm_guard(app, human, target, &command).await?
            {
                guarded["target_label"] = json!(label);
                guarded["request_id"] = json!(request_id);
                return Ok(Plan::Done(guarded));
            }
            let (record, fresh) =
                super::general::deliver_goal(app, human, target, &source, &command).await?;
            let value = json!({"kind":"goal","harness":"claude","target":target,
                "target_label":label,"action":action,"request_id":request_id,
                "admitted":true,"new_admission":fresh,"delivery":record.id,"phase":record.phase,
                "note":"Claude receives the native /goal command at the general conversation's next turn boundary."});
            if !fresh {
                return Ok(Plan::Done(value));
            }
            (value, "claude")
        }
        Some(crate::interaction::ForegroundEngine::Claude) => {
            let Some(parent) = parent else {
                return Ok(Plan::Done(rejected(
                    "This turn has no current Gateway instruction to carry the goal command.",
                )));
            };
            // Claude has no native completion: a met goal is cleared.
            let forwarded = if action == "complete" {
                "clear"
            } else {
                action.as_str()
            };
            let request_id = args.request_id.clone().unwrap_or_else(|| {
                let seed = format!(
                    "{native_turn}|{}|{}|{forwarded}|{}",
                    target.chat_id,
                    target.thread_id,
                    condition.as_deref().unwrap_or_default()
                );
                format!(
                    "goal-{}",
                    Uuid::new_v5(&Uuid::NAMESPACE_OID, seed.as_bytes()).simple()
                )
            });
            let selector = if target == cfg.entry() {
                "general".to_owned()
            } else {
                format!("t{}", target.thread_id)
            };
            let mut goal = json!({"action":forwarded,"parent_instruction":parent,
                "request_id":request_id,"selector":selector});
            if let Some(condition) = &condition {
                goal["condition"] = json!(condition);
            }
            if args.report_to_topic {
                goal["report_to_topic"] = json!(true);
            }
            return Ok(Plan::Claude(goal, note("claude")));
        }
        Some(_) => {
            let Some(parent) = parent else {
                return Ok(Plan::Done(rejected(
                    "This turn has no current Gateway instruction to anchor the goal loop.",
                )));
            };
            (
                super::goals::gateway_control(
                    app,
                    cfg,
                    target,
                    human,
                    &parent,
                    &action,
                    condition.as_deref(),
                )
                .await?,
                "gateway",
            )
        }
    };
    if action != "status" {
        value["attribution"] = announce(app, &note(harness)).await;
    }
    value["target_label"] = json!(label);
    Ok(Plan::Done(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_final_goal_line_is_the_reply_directive() {
        let (reply, args) = reply_directive("Done for now.\n\n/goal Ship the notes ").unwrap();
        assert_eq!(reply, "Done for now.");
        assert_eq!(args, json!({"action":"set","condition":"Ship the notes"}));
        for (line, action) in [
            ("/goal pause", "pause"),
            ("/goal Resume", "resume"),
            ("/goal complete", "complete"),
            ("/goal clear", "clear"),
            ("/goal cancel", "clear"),
        ] {
            assert_eq!(reply_directive(line).unwrap().1["action"], action, "{line}");
        }
        for text in [
            "No goal here",
            "/goal",
            "/goal   ",
            "/goal clear\nAnd then more text",
            "Use `/goal pause` when needed",
        ] {
            assert!(reply_directive(text).is_none(), "{text}");
        }
    }

    #[test]
    fn human_goal_arguments_name_their_action() {
        assert_eq!(human_action("pause"), "pause");
        assert_eq!(human_action(" RESUME "), "resume");
        assert_eq!(human_action("clear"), "clear");
        assert_eq!(human_action("off"), "clear");
        assert_eq!(human_action("Finish the migration"), "set");
    }

    #[test]
    fn long_conditions_are_excerpted() {
        let long = "x".repeat(EXCERPT_CHARS + 5);
        let cut = excerpt(&long);
        assert_eq!(cut.chars().count(), EXCERPT_CHARS + 1);
        assert!(cut.ends_with('…'));
        assert_eq!(excerpt("short"), "short");
    }
}
