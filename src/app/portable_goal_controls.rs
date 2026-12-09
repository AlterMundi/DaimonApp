//! Integrator goal controls for topics served by a portable harness. Claude
//! takes its native `/goal` command and the other portable harnesses run the
//! Gateway goal loop, both reached through `session_goal`. Codex topics keep
//! the native goal-control path in `goal_controls`; nothing here touches it.
//!
//! `goal_inspect` reports what Gateway itself retains for the topic: the goal
//! commands it forwarded or the Gateway loop it runs. `goal_prepare` retains
//! one immutable interpretation against that exact view without any effect;
//! `goal_execute` submits it once through `session_goal` under the executing
//! turn's current original, with the same authorship and budget rules as
//! `session_request`. An uncertain outcome is never replayed.
use super::*;
use crate::store::GoalAction;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Digest;

/// Seconds a prepared interpretation stays executable, as for Codex controls.
const WINDOW_SECONDS: i64 = 900;
/// Serializes the read-check-write of a claim within this Gateway process.
static CLAIMS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    /// Resolved before parsing; kept so the shape matches the Codex form.
    #[allow(dead_code)]
    selector: String,
    target_binding: Value,
    #[serde(default)]
    input_ref: Option<crate::interaction::InputReference>,
    plan: Plan,
    reason: String,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    action: GoalAction,
    expected: Expected,
    #[serde(default)]
    objective: Option<String>,
    #[serde(default)]
    token_budget: Option<i64>,
    #[serde(default)]
    followup: Option<String>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Expected {
    revision: String,
    #[serde(default)]
    goal: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    id: String,
}

fn control_key(human: i64, entry: SessionKey, id: &str) -> String {
    format!(
        "portable_goal_control:{human}:{}:{}:{id}",
        entry.chat_id, entry.thread_id
    )
}

fn selector(shared: &AppShared, target: SessionKey) -> String {
    match shared.config.interaction.as_ref() {
        Some(cfg) if cfg.entry() == target => "general".to_owned(),
        _ => format!("t{}", target.thread_id),
    }
}

/// Gateway's own retained view of a portable topic's goal and its revision.
/// Claude: the condition Gateway last forwarded and the last attributed change.
/// Other portable harnesses: the Gateway goal loop record.
pub(super) fn observed(shared: &AppShared, human: i64, target: SessionKey) -> Result<Value> {
    let goal = if super::goals::portable_goal_unavailable(shared, target)
        == Some(crate::interaction::ForegroundEngine::Claude.name())
    {
        let condition = shared.store.bot_state_value(&format!(
            "claude_goal_condition:{}:{}",
            target.chat_id, target.thread_id
        ))?;
        let change = shared
            .store
            .bot_state_value(&format!(
                "goal_attribution:{}:{}",
                target.chat_id, target.thread_id
            ))?
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        if condition.is_none() && change.is_none() {
            Value::Null
        } else {
            json!({"control":"claude_native_goal_command","retained_condition":condition,"last_change":change})
        }
    } else {
        shared
            .store
            .gateway_goal(target, human)?
            .map(|goal| json!({"control":"gateway_goal_loop","goal":goal}))
            .unwrap_or(Value::Null)
    };
    let digest = sha2::Sha256::digest(goal.to_string().as_bytes());
    let revision = format!(
        "gateway:{}",
        digest
            .iter()
            .take(16)
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    Ok(json!({"goal":goal,"revision":revision}))
}

/// Read-only inspection of a portable topic, shaped like the Codex inspection.
pub(super) fn inspect(
    shared: &AppShared,
    human: i64,
    target: SessionKey,
    harness: &str,
    binding: Value,
    busy: bool,
) -> Result<Value> {
    let snapshot = observed(shared, human, target)?;
    let requests = shared.store.interactions_page(target, human, 0, false)?;
    if shared.store.conversation_request_binding(human, target)? != binding {
        bail!("Selected session changed during inspection");
    }
    let claude = harness == crate::interaction::ForegroundEngine::Claude.name();
    Ok(
        json!({"kind":"goal_inspection","target":target,"label":super::routing::label(shared,target),
        "harness":harness,"availability":"gateway_retained","snapshot":snapshot,"target_binding":binding,
        "receiver_busy":busy,"pending_human_actions":requests.pending_total,
        "stop_held":shared.store.stop_fenced(target)?,"maintenance_held":shared.store.maintenance_writer_held(target)?,
        "read_only":true,
        "control":{"prepare":"goal_prepare with this target_binding and snapshot revision, then goal_execute","direct":"session_goal","selector":selector(shared,target)},
        "meaning":if claude {
            "Gateway's record of the goal commands it forwarded to this Claude topic. Claude keeps its goal natively: a /goal the human typed in the topic and Claude's own progress are not observed here; session_goal status asks Claude. No goal change or new turn was requested."
        } else {
            "The Gateway goal loop record of this topic. No goal change, resume or new turn was requested."
        }}),
    )
}

fn reject(reason: &str) -> Value {
    json!({"kind":"goal_control_rejected","native_mutation":false,"reason":reason})
}

/// The session_goal arguments one plan names, or why it has none.
fn session_goal_arguments(plan: &Plan) -> std::result::Result<Value, &'static str> {
    if plan.token_budget.is_some() {
        return Err("A portable harness has no goal token budget; omit token_budget.");
    }
    if plan.followup.is_some() {
        return Err("A follow-up is a separate session_request to the topic; omit followup.");
    }
    let objective = plan
        .objective
        .as_deref()
        .map(str::trim)
        .filter(|o| !o.is_empty());
    match (&plan.action, objective) {
        (GoalAction::Start | GoalAction::Edit | GoalAction::Replace, Some(o))
            if o.chars().count() <= 4000 =>
        {
            Ok(json!({"action":"set","condition":o}))
        }
        (GoalAction::Start | GoalAction::Edit | GoalAction::Replace, _) => {
            Err("start, edit and replace need an objective of at most 4000 characters.")
        }
        (_, Some(_)) => Err("Only start, edit and replace take an objective."),
        (GoalAction::Pause, None) => Ok(json!({"action":"pause"})),
        (GoalAction::Resume, None) => Ok(json!({"action":"resume"})),
        (GoalAction::Clear, None) => Ok(json!({"action":"clear"})),
    }
}

fn read(shared: &AppShared, human: i64, entry: SessionKey, id: &str) -> Result<Option<Value>> {
    Ok(shared
        .store
        .bot_state_value(&control_key(human, entry, id))?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

fn save(shared: &AppShared, human: i64, entry: SessionKey, value: &Value) -> Result<()> {
    let id = value["id"]
        .as_str()
        .context("Portable goal control has no id")?;
    shared
        .store
        .save_bot_state(&control_key(human, entry, id), &value.to_string())
}

/// Handles goal_prepare, goal_status and goal_execute when they concern a
/// portable target; `None` leaves the call to the Codex goal controls.
pub(super) async fn tool(
    app: &App,
    key: SessionKey,
    human: i64,
    request: &crate::execution::ToolInvocation,
    operation: &str,
    args: &Value,
    closed: &CancellationToken,
) -> Result<Option<Value>> {
    let Ok(cfg) = super::routing::profile(&app.shared) else {
        return Ok(None);
    };
    if cfg.human_id != human || cfg.entry() != key {
        return Ok(None);
    }
    match operation {
        "goal_prepare" => {
            let Some(selected) = args["selector"].as_str() else {
                return Ok(None);
            };
            let selected = selected
                .strip_prefix("/self#")
                .or_else(|| selected.strip_prefix('#'))
                .unwrap_or(selected);
            let targets = super::goals::resolve_goal_target(&cfg, selected);
            if targets.len() != 1
                || super::goals::portable_goal_unavailable(&app.shared, targets[0]).is_none()
            {
                return Ok(None);
            }
            let target = targets[0];
            let args: Prepare = serde_json::from_value(args.clone())?;
            if let Some(reference) = &args.input_ref {
                reference.validate()?;
            }
            if args.reason.trim().is_empty() || args.reason.len() > 2000 {
                return Ok(Some(reject("Give a bounded reason.")));
            }
            if cfg.arbiter(target).is_some() || cfg.arbiter(key).is_some() {
                return Ok(Some(reject(super::goals::ARBITER_GOAL_REFUSAL)));
            }
            if app.shared.store.stop_fenced(target)? {
                return Ok(Some(reject(
                    "Coordinated Stop holds this topic; no goal change was retained.",
                )));
            }
            let mut arguments = match session_goal_arguments(&args.plan) {
                Ok(arguments) => arguments,
                Err(reason) => return Ok(Some(reject(reason))),
            };
            if app
                .shared
                .store
                .conversation_request_binding(human, target)?
                != args.target_binding
            {
                return Ok(Some(reject(
                    "Selected target binding changed after inspection; inspect again.",
                )));
            }
            if observed(&app.shared, human, target)?["revision"]
                != json!(args.plan.expected.revision)
            {
                return Ok(Some(reject(
                    "Goal changed after inspection; discuss the current definition before a new intent.",
                )));
            }
            let plan = serde_json::to_value(&args.plan)?;
            let id = Uuid::new_v5(
                &Uuid::NAMESPACE_URL,
                format!(
                    "portable-goal-control:{}",
                    json!([human, key, target, plan, args.reason, request.local_turn])
                )
                .as_bytes(),
            );
            arguments["selector"] = json!(selector(&app.shared, target));
            arguments["request_id"] = json!(format!("goal-control-{}", id.simple()));
            let id = id.to_string();
            let _claim = CLAIMS.lock().expect("portable goal claims poisoned");
            if let Some(existing) = read(&app.shared, human, key, &id)? {
                return Ok(Some(
                    json!({"kind":"goal_control","new_intent":false,"control":existing,"native_mutation":false}),
                ));
            }
            if closed.is_cancelled() {
                bail!("Goal intent controller expired before retention");
            }
            let value = json!({"id":id,"phase":"prepared","harness":super::goals::portable_goal_unavailable(&app.shared,target),
                "intent":{"entry":key,"target":target,"target_binding":args.target_binding,"plan":plan,
                    "reason":args.reason,"input_ref":args.input_ref,"session_goal":arguments,
                    "prepared_in_turn":request.local_turn,"expires_at":Utc::now().timestamp()+WINDOW_SECONDS,
                    "created_at":Utc::now().to_rfc3339()},
                "authority":"Executed through session_goal under the executing turn's current original, with its authorship and budget."});
            save(&app.shared, human, key, &value)?;
            Ok(Some(
                json!({"kind":"goal_control","new_intent":true,"control":value,"native_mutation":false}),
            ))
        }
        "goal_status" | "goal_execute" => {
            let Ok(selection) = serde_json::from_value::<Selection>(args.clone()) else {
                return Ok(None);
            };
            let Some(mut value) = read(&app.shared, human, key, &selection.id)? else {
                return Ok(None);
            };
            if operation == "goal_status" {
                return Ok(Some(value));
            }
            let target: SessionKey = serde_json::from_value(value["intent"]["target"].clone())?;
            {
                let _claim = CLAIMS.lock().expect("portable goal claims poisoned");
                value = read(&app.shared, human, key, &selection.id)?
                    .context("Portable goal control unavailable")?;
                if !matches!(value["phase"].as_str(), Some("prepared" | "known_unsent")) {
                    // Submitted, rejected and uncertain outcomes are never replayed.
                    return Ok(Some(value));
                }
                let stale = if value["intent"]["expires_at"]
                    .as_i64()
                    .is_none_or(|deadline| deadline <= Utc::now().timestamp())
                {
                    Some("The prepared goal control expired before execution; prepare it again.")
                } else if super::goals::portable_goal_unavailable(&app.shared, target).is_none() {
                    Some("The target no longer uses a portable harness.")
                } else if app
                    .shared
                    .store
                    .conversation_request_binding(human, target)?
                    != value["intent"]["target_binding"]
                {
                    Some("Selected target binding changed after preparation.")
                } else if observed(&app.shared, human, target)?["revision"]
                    != value["intent"]["plan"]["expected"]["revision"]
                {
                    Some("Goal changed after preparation; inspect it again.")
                } else {
                    None
                };
                if let Some(reason) = stale {
                    value["phase"] = json!("rejected");
                    value["result"] = json!({"reason":reason,"submitted":false});
                    save(&app.shared, human, key, &value)?;
                    return Ok(Some(value));
                }
                value["phase"] = json!("claimed");
                value["claimed_in_turn"] = json!(request.local_turn);
                save(&app.shared, human, key, &value)?;
            }
            let invocation = crate::execution::ToolInvocation {
                local_turn: request.local_turn,
                harness: request.harness,
                native_session: request.native_session.clone(),
                native_turn: request.native_turn.clone(),
                tool: "interaction_controller".into(),
                namespace: None,
                arguments: json!({"operation":super::session_goal::OPERATION,
                    "arguments":value["intent"]["session_goal"].clone()}),
            };
            let portable_local = request.harness.is_portable().then_some(request.local_turn);
            let reply = super::session_requests::tool_call(
                app.clone(),
                key,
                human,
                invocation,
                closed.clone(),
                portable_local,
            )
            .await;
            let (phase, result) = match reply {
                Ok(reply) => {
                    let body = serde_json::from_str::<Value>(&reply.text)
                        .unwrap_or_else(|_| json!({"text":reply.text}));
                    let refused = matches!(
                        body["kind"].as_str(),
                        Some(
                            "goal_rejected" | "session_request_rejected" | "clarification_required"
                        )
                    ) || body["admitted"] == false;
                    if reply.success && refused {
                        ("rejected", body)
                    } else if reply.success {
                        ("submitted", body)
                    } else {
                        ("uncertain", json!({"refusal":body,"automatic_retry":false}))
                    }
                }
                Err(_) => (
                    "uncertain",
                    json!({"error":"Goal submission acknowledgment unavailable","automatic_retry":false}),
                ),
            };
            value["phase"] = json!(phase);
            value["result"] = result;
            save(&app.shared, human, key, &value)?;
            super::topic_publications::wake(app.shared.clone(), target);
            Ok(Some(value))
        }
        _ => Ok(None),
    }
}
