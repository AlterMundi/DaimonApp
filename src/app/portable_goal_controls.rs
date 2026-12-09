//! Integrator goal controls for topics served by a portable harness. Claude
//! takes its native `/goal` command and the other portable harnesses run the
//! Gateway goal loop, both reached through `session_goal`. Codex topics keep
//! the native goal-control path in `goal_controls`; nothing here touches it.
//!
//! `goal_inspect` reports what Gateway itself retains for the topic: the goal
//! commands it forwarded or the Gateway loop it runs. `goal_prepare` retains
//! one immutable interpretation against that exact view without any effect;
//! `goal_execute` submits it once through `session_goal`, with the same
//! authorship and budget rules as `session_request`. An uncertain outcome is
//! never replayed.
//!
//! Authority is tied to the intent: a control prepared without the current
//! turn's own original (`input_ref`) is a proposal and never executes; a
//! prepared control executes only in the turn that prepared it or in a turn
//! whose original is that same `input_ref`. The harness is fixed at
//! preparation, is part of the revision and is checked again by
//! `session_goal` at the effect, so a topic moved to Codex never reaches the
//! Codex goal control through this path.
//!
//! The revision covers what Gateway can observe: the goal commands it
//! forwarded, the Gateway loop record, the topic's recent receiver-retained
//! inputs (a `/goal` the human typed there included) and the harness. Goal
//! changes made inside a Claude console without passing through Gateway (a
//! repetition-guard clear or a session's own console goal) are not observable
//! here, so a Claude `resume` is refused: it would re-arm a condition that
//! may have been cleared outside Gateway. Use `start` with the condition the
//! human states instead.
//!
//! Only a portable-harness general uses this path, and never for its own goal
//! (the general's own Claude goal is served separately).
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
    let harness = super::goals::portable_goal_unavailable(shared, target);
    let goal = if harness == Some(crate::interaction::ForegroundEngine::Claude.name()) {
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
    // Any later input to the topic (a human /goal typed there included)
    // changes the revision, as does a move to another harness.
    let inputs = shared
        .store
        .interaction_recent_target_inputs(target, human)?;
    let digest = sha2::Sha256::digest(json!([harness, goal, inputs]).to_string().as_bytes());
    let revision = format!(
        "gateway:{}",
        digest
            .iter()
            .take(16)
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    Ok(json!({"harness":harness,"goal":goal,"revision":revision}))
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

/// The executing turn's own original reference, when it has one.
fn current_original(shared: &AppShared, key: SessionKey, human: i64, local: i64) -> Option<Value> {
    shared
        .store
        .interaction_portable_entry_source(key, human, local)
        .ok()
        .map(|source| json!(source.event_id))
}

/// The retained outcome of one submission. A controller call refused before
/// session_goal planned any effect is known unsent, so the same frozen intent
/// may be executed again. An error raised after that point (the goal may be
/// saved before a later step fails) and a lost reply are uncertain.
fn outcome(
    reply: std::result::Result<crate::execution::ToolReply, oneshot::error::RecvError>,
) -> (&'static str, Value) {
    match reply {
        Ok(reply) => {
            let body = serde_json::from_str::<Value>(&reply.text)
                .unwrap_or_else(|_| json!({"text":reply.text}));
            let refused = matches!(
                body["kind"].as_str(),
                Some("goal_rejected" | "session_request_rejected" | "clarification_required")
            ) || body["admitted"] == false;
            if !reply.success && body["goal_effect_started"] == false {
                (
                    "known_unsent",
                    json!({"refusal":body,"submitted":false,"automatic_retry":false}),
                )
            } else if !reply.success {
                ("uncertain", json!({"refusal":body,"automatic_retry":false}))
            } else if refused {
                ("rejected", body)
            } else {
                ("submitted", body)
            }
        }
        Err(_) => (
            "uncertain",
            json!({"error":"Goal submission acknowledgment unavailable","automatic_retry":false}),
        ),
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
    if cfg.human_id != human || cfg.entry() != key || !request.harness.is_portable() {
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
            if target == cfg.entry() {
                return Ok(Some(reject(
                    "The general conversation's own goal is not connected to goal_prepare yet. Nothing was retained.",
                )));
            }
            let harness = super::goals::portable_goal_unavailable(&app.shared, target);
            let args: Prepare = serde_json::from_value(args.clone())?;
            if let Some(reference) = &args.input_ref {
                reference.validate()?;
            }
            let original = current_original(&app.shared, key, human, request.local_turn);
            if let Some(reference) = &args.input_ref
                && original.as_ref() != Some(&serde_json::to_value(reference)?)
            {
                return Ok(Some(reject(
                    "input_ref must be this turn's own original (read inputs). Nothing was retained.",
                )));
            }
            if harness == Some(crate::interaction::ForegroundEngine::Claude.name())
                && matches!(args.plan.action, GoalAction::Resume)
            {
                return Ok(Some(reject(
                    "A Claude topic's goal can be cleared outside Gateway (its repetition guard or its own console), so resume could re-arm a cleared condition. Use start with the condition the human states.",
                )));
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
                    json!([
                        human,
                        key,
                        target,
                        plan,
                        args.reason,
                        args.input_ref,
                        request.local_turn
                    ])
                )
                .as_bytes(),
            );
            arguments["selector"] = json!(selector(&app.shared, target));
            arguments["request_id"] = json!(format!("goal-control-{}", id.simple()));
            arguments["expected_harness"] = json!(harness);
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
            // Without the human's own original this is only a proposal.
            let phase = if args.input_ref.is_some() {
                "prepared"
            } else {
                "awaiting_confirmation"
            };
            let value = json!({"id":id,"phase":phase,"harness":harness,
            "intent":{"entry":key,"target":target,"target_binding":args.target_binding,"plan":plan,
                "reason":args.reason,"input_ref":args.input_ref,"session_goal":arguments,
                "prepared_in_turn":request.local_turn,"expires_at":Utc::now().timestamp()+WINDOW_SECONDS,
                "created_at":Utc::now().to_rfc3339()},
            "authority":if args.input_ref.is_some() {
                "Executes once through session_goal in this turn or a turn whose original is this input_ref, with that original's authorship and budget."
            } else {
                "Proposal: it never executes. Ask the human; prepare again with the confirming turn's input_ref."
            }});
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
                if value["phase"] == "awaiting_confirmation" {
                    return Ok(Some(
                        json!({"kind":"goal_control_rejected","native_mutation":false,"control":value,
                        "reason":"This control is a proposal without the human's original. Ask the human, then prepare again with the confirming turn's input_ref."}),
                    ));
                }
                let same_turn = value["intent"]["prepared_in_turn"] == json!(request.local_turn);
                let same_original = !value["intent"]["input_ref"].is_null()
                    && current_original(&app.shared, key, human, request.local_turn).as_ref()
                        == Some(&value["intent"]["input_ref"]);
                if !same_turn && !same_original {
                    return Ok(Some(
                        json!({"kind":"goal_control_rejected","native_mutation":false,"control":value,
                        "reason":"This turn's original is not the one that authorized this control. Nothing was sent."}),
                    ));
                }
                if !matches!(value["phase"].as_str(), Some("prepared" | "known_unsent")) {
                    // Submitted, rejected and uncertain outcomes are never replayed.
                    return Ok(Some(value));
                }
                let stale = if value["intent"]["expires_at"]
                    .as_i64()
                    .is_none_or(|deadline| deadline <= Utc::now().timestamp())
                {
                    Some("The prepared goal control expired before execution; prepare it again.")
                } else if json!(super::goals::portable_goal_unavailable(&app.shared, target))
                    != value["harness"]
                {
                    Some("The target's harness changed after preparation; nothing was sent.")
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
            let (phase, result) = outcome(reply);
            value["phase"] = json!(phase);
            value["result"] = result;
            save(&app.shared, human, key, &value)?;
            super::topic_publications::wake(app.shared.clone(), target);
            Ok(Some(value))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_refusal_before_the_goal_effect_is_known_unsent() {
        let reply =
            |success, text: Value| Ok(crate::execution::ToolReply::new(success, text.to_string()));
        let refused = outcome(reply(
            false,
            json!({"kind":"local_session_operation_refused","replayed":false,"goal_effect_started":false}),
        ));
        assert_eq!(refused.0, "known_unsent");
        assert_eq!(refused.1["submitted"], false);
        // An error after the goal effect may have started stays uncertain.
        let after = outcome(reply(
            false,
            json!({"kind":"local_session_operation_refused","replayed":false}),
        ));
        assert_eq!(after.0, "uncertain");
        assert_eq!(after.1["automatic_retry"], false);
        assert_eq!(
            outcome(reply(
                true,
                json!({"kind":"goal_rejected","admitted":false})
            ))
            .0,
            "rejected"
        );
        assert_eq!(
            outcome(reply(
                true,
                json!({"kind":"local_session_request","new_admission":true})
            ))
            .0,
            "submitted"
        );
        let (send, receive) = oneshot::channel::<crate::execution::ToolReply>();
        drop(send);
        let lost = receive.await;
        assert_eq!(outcome(lost).0, "uncertain");
    }
}
