//! Nonblocking local dependencies: native workers never hold a tool response
//! waiting for another capacity slot. Canonical results return as attributed context.
use super::*;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    operation: String,
    arguments: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    /// Omitted in a turn of the Claude-served general: its current original.
    #[serde(default)]
    parent_instruction: String,
    request_id: String,
    selector: String,
    text: String,
    /// Omitted: visible for an eligible destination that supports visible
    /// handoffs, otherwise private. `false` is an explicit private opt-out.
    report_to_topic: Option<bool>,
    hold: Option<crate::interaction::session_hold::HoldSpec>,
    /// Arbiter topics only: why the consultation is needed.
    reason: Option<String>,
    /// Arbiter topics only: the evidence the arbiter should weigh.
    evidence: Option<Vec<String>>,
    /// What to do with the result when it returns. Saving it lets the caller
    /// end its turn now; the result brings it back once with the original.
    continuation: Option<String>,
}

/// What a caller does after a nonblocking delegation. The integrating
/// conversation must stay free for the human while helpers, CI or long work
/// run: it yields its turn instead of waiting inside it.
pub(super) const YIELD_GUIDANCE: &str = "Nonblocking admission. If the dependency will outlast this step, save what you will do with its result in continuation (same request_id) and end this turn now: do not wait, sleep or poll inside the turn. The result returns once to this original as session-authored context with your saved continuation, and newer human messages are served first.";

fn arbiter_capability() -> Value {
    json!({"description":"Consult-only arbiter topics (targets with arbiter limits) accept a session_request. The arbiter works with its full native tools for one bounded turn (the owner may cap its minutes) and returns exactly one answer per request, always visible in both topics. A follow-up is a new request. Owner-configured limits apply only when set: required reason and evidence, an answer token cap, and daily or weekly per-caller quotas (excess is held until its next window, not dropped). Goal and loop control on an arbiter topic are refused, and an arbiter cannot start requests of its own.",
        "session_request_arguments":{"reason":"why this consultation is needed, at most 2000 bytes (required only where the arbiter requires it)",
            "evidence":"0-16 evidence items (strings), each at most 2000 bytes (at least one where the arbiter requires it)",
            "report_to_topic":"omit; false is refused","hold":"omit; the Gateway schedules over-quota requests"},
        "arbiter_usage":"read the caller's current daily and weekly use for each arbiter topic"})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalArgs {
    action: String,
    #[serde(default)]
    parent_instruction: String,
    request_id: String,
    selector: Option<String>,
    condition: Option<String>,
    hold: Option<Value>,
    #[serde(default)]
    report_to_topic: bool,
}

/// Every owned topic a session may address with session_request, as a
/// read-only answer. Labels are presentation; selectors are stable tIDs.
pub(super) fn targets_reply(labels: Vec<Value>, caller: SessionKey) -> Value {
    let own = format!("t{}", caller.thread_id);
    let targets: Vec<Value> = labels
        .into_iter()
        .map(|mut target| {
            if target["stable_selector"] == own.as_str() {
                target["self"] = json!(true);
            }
            target
        })
        .collect();
    json!({
        "schema": "telecodex.local-session-targets/v1",
        "caller": own,
        "targets": targets,
        "general": "Our general conversation on this Gateway; select it with selector general.",
        "use": "session_request with parent_instruction from coordination_inputs, a stable request_id, selector set to a stable_selector above (or general) and bounded session-authored text. A target with visible_handoff shows the request, its state and its result in both topics; its result returns here as attributed context."
    })
}

/// A compact list of the same targets for the top of a capabilities reply,
/// so a truncated reader still sees which topics it can address.
pub(super) fn destinations(labels: &[Value]) -> Value {
    json!(
        labels
            .iter()
            .map(|target| format!(
                "{} ({})",
                target["display_name"].as_str().unwrap_or_default(),
                target["stable_selector"].as_str().unwrap_or_default()
            ))
            .collect::<Vec<_>>()
    )
}

fn targets_capability() -> Value {
    json!({"arguments":{"include_archived":"optional true to also list the owner's archived sessions (for restore)"},"description":"List every owned topic this session can address with session_request (stable_selector, display_name, visible_handoff), plus general. Archived sessions are omitted unless include_archived. Read-only."})
}

fn goal_capability() -> Value {
    json!({"description":"Set, inspect, pause, resume or clear the native goal of this topic or any owned Claude or Codex topic, also from a result turn. A goal keeps the target working until its condition holds. An active Claude console can receive pause or clear immediately when it supports live control. Codex targets use their native thread goal.",
        "arguments":{"action":"set | status | pause | resume | clear | complete (complete: Gateway-run goals, from the working topic)","parent_instruction":"an input of this turn (a result turn may use its own)",
        "request_id":"stable caller-chosen identifier","selector":"optional stable_selector; default this topic",
        "condition":"set only: the goal condition or objective, up to 4000 characters","hold":"optional, as in session_request (Claude targets)",
        "report_to_topic":"optional true to show the goal command in the target topic (Claude targets)"}})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelHold {
    request_id: String,
    original_instruction: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestSelection {
    request_id: Option<String>,
    #[serde(default)]
    list: bool,
}

pub(super) fn coordination_graph_capability() -> Value {
    json!({
        "arguments":{"before":"optional cursor from next_before","limit":"optional page size 1–24",
                     "request_id":"optional exact retained request UUID instead of a cursor"},
        "description":"Read retained coordination receipts and candidate scoped recovery controls. Page counters and explicit unknowns. Read only; no model call, dispatch or recovery."
    })
}

fn request_read_capability() -> Value {
    json!({"arguments":{"request_id":"select one exact retained local request",
        "list":"true to list the latest sixteen, without request_id"},
        "description":"Inspect the selected receipt and native transport. An empty request returns inventory metadata only."})
}

pub(super) fn topic_workspace_capability() -> Value {
    json!({
        "arguments":{"action":"status, adopt or set_cwd","path":"set_cwd only: absolute path to an existing project directory"},
        "actions":{"status":"read own topic","adopt":"requires a configured workspace root","set_cwd":"subject to the selected worker's directory binding"},
        "description":"Read this topic's permanent folder and working directory, allocate its permanent folder, or select cwd for subsequent turns. An active turn keeps its current directory and native session."
    })
}

async fn topic_workspace(
    app: App,
    key: SessionKey,
    entry: SessionKey,
    human: i64,
    request: crate::execution::ToolInvocation,
    arguments: Value,
    closed: CancellationToken,
) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case", tag = "action", deny_unknown_fields)]
    enum Command {
        Status {},
        Adopt {},
        SetCwd { path: String },
    }
    let command = serde_json::from_value::<Command>(arguments)?;
    tokio::task::spawn_blocking(move || {
        let store = &app.shared.store;
        store.project_shadow(
            key,
            entry,
            human,
            &request,
            &closed,
            crate::store::ProjectShadowCommand::Workspace,
        )?;
        let mut result = if let Command::Status {} = &command {
            super::creation::workspace_for_topic(&app, key, human, None)?
        } else {
            let session = store
                .get_session(key)?
                .context("Topic session is unavailable")?;
            anyhow::ensure!(!closed.is_cancelled(), "Workspace invocation closed");
            match command {
                Command::Status {} => unreachable!(),
                Command::Adopt {} => {
                    super::creation::workspace_for_topic(&app, key, human, Some(session.id))?
                }
                Command::SetCwd { path } => {
                    super::creation::set_topic_cwd(&app, key, human, session.id, &path)?
                }
            }
        };
        // Every action reads back the same binding, including whether a
        // different directory needs a profile transition.
        let cfg = super::routing::profile(&app.shared)?;
        result["cwd_change_requires_profile_transition"] = json!(
            super::creation::topic_workspace_pinned(store, &cfg, key, human)?
        );
        Ok(result)
    })
    .await?
}

fn project_shadow_capability() -> Value {
    json!({"arguments": {
        "action":"workspace, projects, read, apply or select_recovery",
        "workspace":"read, projects, select_recovery: exact current workspace claim",
        "checkout":"read/apply: local checkout path relative to the topic workspace",
        "delta":"apply: operation UUID, expected_revision, workspace, link, typed sources and optional cited work [{kind, text}]",
        "projects":"select_recovery: selected [{project, repository, revision, checkout}] for cold startup",
        "project":"read: optional project UUID",
        "repository":"read: optional repository UUID",
        "commit":"read: optional full commit hash, requires project and repository; resolves a retained revision within the current link",
        "before":"projects: optional cursor returned as nextBefore",
        "effects":"select_recovery: up to eight original instruction UUIDs owned by this topic"
    }, "description":"Read or stage a durable shadow link from this owned topic to an exact Git commit and its retained sources. Work kinds: decision, dependency and next_action. Only select_recovery opts the exact revision into the next cold startup. No Git changes or dispatch."})
}

fn rebound(
    request: &crate::execution::ToolInvocation,
    native_session: String,
) -> crate::execution::ToolInvocation {
    crate::execution::ToolInvocation {
        local_turn: request.local_turn,
        harness: request.harness,
        native_session,
        native_turn: request.native_turn.clone(),
        tool: request.tool.clone(),
        namespace: request.namespace.clone(),
        arguments: request.arguments.clone(),
    }
}

/// A portable controller call from the Claude-served general's own turn: a
/// human original, a duty delivery or a quota continuation. Those turns are
/// never routed instructions, so they coordinate as the Codex general does.
fn general_controller_turn(
    shared: &AppShared,
    cfg: &crate::interaction::InteractionConfig,
    key: SessionKey,
    human: i64,
    request: &crate::execution::ToolInvocation,
) -> Result<bool> {
    Ok(cfg.entry() == key
        && cfg.human_id == human
        && cfg.general_claude(key).is_some()
        && shared
            .store
            .interaction_instruction(&request.native_turn, human)?
            .is_none())
}

pub(super) fn tool_call(
    app: App,
    key: SessionKey,
    human: i64,
    request: crate::execution::ToolInvocation,
    closed: CancellationToken,
    portable_local: Option<i64>,
) -> oneshot::Receiver<crate::execution::ToolReply> {
    let (send, recv) = oneshot::channel();
    tokio::spawn(async move {
        // A forwarded session_goal for a Claude target, announced once admitted.
        let mut goal_note: Option<super::session_goal::Note> = None;
        // A session_goal call fails before any goal effect until its plan runs.
        let goal_call = request.arguments["operation"] == super::session_goal::OPERATION;
        let mut goal_effect_started = false;
        let goal_app = app.clone();
        let mut result:Result<Value>=async {
            let cfg=super::routing::profile(&app.shared)?;
            if cfg.human_id!=human || (cfg.target(key.thread_id)!=Some(key) && cfg.entry()!=key) || cfg.chat_id!=key.chat_id || request.namespace.is_some() || request.tool!="interaction_controller" || request.arguments.to_string().len()>20000 || closed.is_cancelled(){bail!("Unsupported local session tool");}
            let portable_list = |local, request_id: Option<&str>| app.shared.store.routed_portable_session_requests(
                key,human,&request.native_session,&request.native_turn,local,request_id);
            // A turn of the Claude-served general (a human original, a duty
            // delivery or a quota continuation) is not a routed instruction:
            // it coordinates as the Codex general does, from its own exact
            // controller execution and the instructions accepted in this turn.
            let general_turn = match portable_local {
                Some(_) => general_controller_turn(&app.shared, &cfg, key, human, &request)?,
                None => false,
            };
            if general_turn {
                super::observer::tool_owner_for_turn(&app.shared, key, human, &request)?;
            }
            // A human original of the general's own Claude turn is its accepted
            // direct parent, as on Codex: coordination_inputs lists it and a
            // session_request or goal without parent_instruction anchors on it.
            // Only those operations retain it; every other call stays a read.
            let anchoring = request.arguments["operation"].as_str().is_some_and(|operation| {
                ["inputs", "coordination_inputs", "session_request", "goal", super::session_goal::OPERATION].contains(&operation)
            });
            let own_original = if general_turn && anchoring {
                app.shared.store.general_claude_direct_parent(key, human, request.local_turn, &request.native_turn)
                    .unwrap_or_else(|error| {
                        tracing::warn!(cause=%error, local_turn=request.local_turn, "General original is not a coordination parent");
                        None
                    })
                    .map(|parent| parent.id)
            } else {
                None
            };
            // The general's binding identity (fresh anchor or retained Codex
            // thread) owns its coordination receipts on either harness.
            let (portable_local, request) = if general_turn {
                let binding = app.shared.store.get_session(key)?
                    .and_then(|session| session.codex_thread_id)
                    .context("The integrating entry has no retained binding identity")?;
                (None, rebound(&request, binding))
            } else {
                let native = request.native_session.clone();
                (portable_local, rebound(&request, native))
            };
            if let Some(local) = portable_local {
                let original = app.shared.store.interaction_source(&request.native_turn,human)?;
                // Keep the selected SDK catalog in the native session's scope.
                // This source cannot authorize any operation in that catalog.
                anyhow::ensure!(app.shared.store.routed_telegram_forward(&original)?.is_none(),
                    "Forwarded Telegram context has no controller authority");
                portable_list(local, Some(""))?;
            } else if !general_turn {
                let owned=app.shared.store.interaction_observation(key,human)?.context("Caller ownership unavailable")?;
                if !owned.execution.matches(request.harness,&request.native_session){bail!("Caller native binding changed");}
            }
            let read_requests = || match portable_local {
                Some(local) => portable_list(local, None),
                None => app.shared.store.interaction_session_requests(key,human,&request.native_session),
            };
            let read_selected = |id: &str| match portable_local {
                Some(local) => portable_list(local, Some(id))?.pop().context("Retained local request unavailable"),
                None => app.shared.store.interaction_session_selected(key,human,&request.native_session,id),
            };
            let transport = |target_instruction: &str| -> Result<Value> {
                let helper=app.shared.store.interaction_instruction(target_instruction,human)?;
                let local_turn=helper.as_ref().and_then(|i|i.local_turn);
                Ok(json!({
                    "phase":helper.as_ref().map(|i|i.phase),
                    "acknowledgement":app.shared.store.handoff_acknowledgement(target_instruction,human)?,
                    "subscription_limit":helper.and_then(|i|i.subscription_limit),
                    "native_turn_status":local_turn.map(|id|app.shared.store.turn_status(id)).transpose()?.flatten(),
                    "started_local_turn":local_turn.is_some(),
                    "preparation_failure":app.shared.store.retained_portable_preparation_failure(target_instruction,human)?,
                    "new_engine":new_engine(&app.shared,target_instruction),
                }))
            };
            let active_inputs=|| -> Result<Vec<crate::interaction::Instruction>> {
                if let Some(local) = portable_local {
                    // The same membership rule admits these as parents.
                    return app.shared.store.routed_portable_controller_inputs(
                        key,human,&request.native_session,&request.native_turn,local);
                }
                Ok(app.shared.store.interaction_dependency_inputs(request.local_turn,human)?
                    .into_iter().filter(|i| {
                        i.target == key
                            && i.phase == crate::interaction::TransportPhase::Accepted
                            && i.native_thread.as_deref() == Some(&request.native_session)
                            && i.native_turn.as_deref() == Some(&request.native_turn)
                    }).collect())
            };
            let mut args:Envelope=serde_json::from_value(request.arguments.clone())?;
            if args.operation=="targets" {
                let mut reply=targets_reply(app.shared.store.interaction_target_labels(&cfg)?, key);
                // Archived sessions are listed only on request, the owner's own, for restore.
                if args.arguments["include_archived"]==true {
                    reply["archived"]=app.shared.store.session_archive_list(human,Some(cfg.chat_id))?["items"].take();
                }
                return Ok(reply);
            }
            // Archive or restore exact owned sessions under the current human
            // instruction. Gateway state only; no Telegram call.
            if args.operation=="archive" || args.operation=="restore" {
                let direct=match args.arguments["parent_instruction"].as_str() {
                    Some(parent) => active_inputs()?.into_iter().any(|i| i.id==parent)
                        && app.shared.store.interaction_author(parent,human)?.is_none(),
                    None => false,
                };
                return Ok(Box::pin(super::session_archive::controller(&app,&cfg,human,&args.operation,&args.arguments,direct)).await);
            }
            // A session renames its own (or another owned) topic under the
            // current human instruction, like the human /rename command.
            if args.operation=="rename" {
                let (Some(title),Some(parent))=(args.arguments["title"].as_str(),args.arguments["parent_instruction"].as_str()) else {
                    return Ok(json!({"kind":"rename_rejected","reason":"Supply title, parent_instruction from inputs and optional selector (default this topic)."}));
                };
                let authorized=active_inputs()?.into_iter().any(|i| i.id==parent)
                    && app.shared.store.interaction_author(parent,human)?.is_none();
                if !authorized {
                    return Ok(json!({"kind":"rename_rejected","reason":"parent_instruction must be a direct human input of this turn."}));
                }
                let target=match args.arguments["selector"].as_str() {
                    None => key,
                    Some(selector) => {
                        let Some(thread)=selector.strip_prefix('t').and_then(|t| t.parse::<i64>().ok()) else {
                            return Ok(json!({"kind":"rename_rejected","reason":"selector must be a stable tID."}));
                        };
                        crate::models::SessionKey::new(key.chat_id,Some(thread))
                    }
                };
                if target!=key && app.shared.store.topic_publication_owner(target)? != Some(human) {
                    return Ok(json!({"kind":"rename_rejected","reason":"The topic is not owned by the paired human."}));
                }
                return super::rename::apply(&app.shared,target,title).await;
            }
            // A session manages its own goal, or another owned topic's, without a
            // human typing /goal. Codex and Gateway-loop targets answer here; a
            // Claude target continues through the goal operation below.
            if args.operation==super::session_goal::OPERATION {
                let parent=active_inputs()?.into_iter().next().map(|i| i.id);
                goal_effect_started = true;
                match super::session_goal::plan(&app,&cfg,key,human,&request.native_turn,parent,args.arguments.clone()).await? {
                    super::session_goal::Plan::Done(value) => return Ok(value),
                    super::session_goal::Plan::Claude(goal,note) => {
                        goal_note=Some(note);
                        args=Envelope{operation:"goal".into(),arguments:goal};
                    }
                }
            }
            // Claude goals: a thin, explicit form over session_request that sends the
            // native /goal command to the selected topic (own topic by default).
            let goal_call = (portable_local.is_some() || goal_note.is_some()) && args.operation=="goal";
            if goal_call {
                let Ok(mut goal)=serde_json::from_value::<GoalArgs>(args.arguments.clone()) else {
                    return Ok(json!({"kind":"goal_rejected","admitted":false,
                        "reason":"Supply action (set|status|pause|resume|clear), parent_instruction from inputs, a stable request_id, optional selector (default this topic) and condition for set."}));
                };
                if goal.parent_instruction.is_empty() && let Some(own)=&own_original {
                    goal.parent_instruction.clone_from(own);
                }
                let selector=goal.selector.clone().unwrap_or_else(|| format!("t{}",key.thread_id));
                let selected=selector.strip_prefix("/self#").or_else(||selector.strip_prefix('#')).unwrap_or(&selector);
                let targets=if selected=="general" {vec![cfg.entry()]} else {cfg.resolve(selected)};
                if targets.len()!=1 { return Ok(json!({"kind":"clarification_required","selector":selector,"candidates":targets,"admitted":false})); }
                let target=targets[0];
                if cfg.arbiter(target).is_some() || cfg.arbiter(key).is_some() {
                    return Ok(json!({"kind":"goal_rejected","admitted":false,
                        "reason":"Goal and loop control are refused on a consult-only arbiter topic."}));
                }
                let condition=goal.condition.as_deref().map(str::trim).filter(|c| !c.is_empty());
                if !active_inputs()?.iter().any(|i| i.id==goal.parent_instruction) {
                    return Ok(json!({"kind":"goal_rejected","admitted":false,
                        "reason":"parent_instruction must be an input of this turn; read inputs."}));
                }
                // The Claude-served general is not a routed topic: its goal is
                // one attributed goal delivery of its native session, as
                // session_goal plans it (never the Codex goal control).
                if super::general::claude(&app.shared,target).is_some() {
                    let mut planned=json!({"action":goal.action,"request_id":goal.request_id,"selector":"general"});
                    if let Some(condition)=condition { planned["condition"]=json!(condition); }
                    return match super::session_goal::plan(&app,&cfg,key,human,&request.native_turn,Some(goal.parent_instruction.clone()),planned).await? {
                        super::session_goal::Plan::Done(value) => Ok(value),
                        super::session_goal::Plan::Claude(..) => Ok(json!({"kind":"goal_rejected","admitted":false,
                            "reason":"The general conversation's goal is not served by Claude now; nothing was sent."})),
                    };
                }
                let engine=super::routing::portable_topic(&app.shared, target).map(|(engine,_)| engine);
                // A Claude goal planned by session_goal reaches only a Claude target.
                if goal_note.as_ref().is_some_and(|note| note.harness()=="claude") && !matches!(engine,Some(crate::interaction::ForegroundEngine::Claude)) {
                    return Ok(json!({"kind":"goal_rejected","admitted":false,
                        "reason":"The topic's harness changed since the goal was planned; nothing was sent."}));
                }
                match engine {
                    None => return super::goals::session_control(&app, target, human, &goal.action, condition).await,
                    Some(crate::interaction::ForegroundEngine::Claude) => {}
                    Some(_) => return super::goals::gateway_control(&app, &cfg, target, human, &goal.parent_instruction, &goal.action, condition).await,
                }
                // Claude has no native pause: Gateway keeps the last condition it set
                // so pause is clear and resume is set again with the same condition.
                let saved=format!("claude_goal_condition:{}:{}",target.chat_id,target.thread_id);
                let text=match (goal.action.as_str(),condition) {
                    ("set",Some(c)) if !crate::interaction::native_claude_goal_control(&format!("/goal {c}"))
                        && !["pause","resume"].iter().any(|op| c.eq_ignore_ascii_case(op)) => {
                        app.shared.store.save_bot_state(&saved,c)?;
                        format!("/goal {c}")
                    }
                    ("status",None) => "/goal".to_owned(),
                    ("clear",None) => "/goal clear".to_owned(),
                    ("pause",None) => "/goal pause".to_owned(),
                    ("resume",None) => match app.shared.store.bot_state_value(&saved)? {
                        Some(c) => format!("/goal {c}"),
                        None => return Ok(json!({"kind":"goal_rejected","admitted":false,
                            "reason":"No condition retained for this topic; use set with the condition."})),
                    },
                    _ => return Ok(json!({"kind":"goal_rejected","admitted":false,
                        "reason":"set needs a goal condition; status, pause, resume and clear take none."})),
                };
                if !crate::interaction::native_claude_goal(&text) {
                    return Ok(json!({"kind":"goal_rejected","admitted":false,"reason":"Condition exceeds 4000 characters."}));
                }
                // A clear, pause or completion supersedes a native goal set that
                // has not reached the console yet: it is withdrawn, never
                // delivered after the goal is over.
                if matches!(goal.action.as_str(), "clear" | "pause") {
                    let withdrawn = app.shared.store.cancel_pending_claude_goal_sets(target, human)?;
                    if !withdrawn.is_empty() {
                        tracing::info!(topic = target.thread_id, withdrawn = withdrawn.len(),
                            "Pending native goal set withdrawn by a later goal change");
                    }
                }
                let mut send=json!({"parent_instruction":goal.parent_instruction,"request_id":goal.request_id,
                    "selector":format!("t{}",target.thread_id),"text":text});
                if let Some(hold)=goal.hold { send["hold"]=hold; }
                if goal.report_to_topic { send["report_to_topic"]=json!(true); }
                args=Envelope{operation:"session_request".into(),arguments:send};
            }
            let attributed_return = portable_local.is_some()
                && app.shared.store.interaction_author(&request.native_turn,human)?
                    .is_some_and(|author| matches!(author["kind"].as_str(),Some("session_result" | "quota_recovery")));
            if portable_local.is_some() && !matches!(args.operation.as_str(), "capabilities" | "targets" | "inputs" | "coordination_inputs" | "session_requests" | "session_request" | "goal" | "rename" | "session_request_cancel" | "session_holds" | "session_receive" | "topic_history" | "project_checkpoint_shadow" | "topic_workspace" | "arbiter_usage" | "record_add" | crate::store::COORDINATION_GRAPH) && !super::team_board::is_operation(&args.operation) {
                bail!("Operation is unavailable for this work session");
            }
            if portable_local.is_some() && args.operation=="capabilities" && args.arguments==json!({}) {
                if attributed_return {
                    let mut operations=json!({"capabilities":{}, "inputs":{}, "targets":targets_capability(), "session_requests":request_read_capability(), crate::store::COORDINATION_GRAPH:coordination_graph_capability()});
                    operations["goal"]=goal_capability();
                    operations[super::session_goal::OPERATION]=super::session_goal::capability();
                    if request.harness==crate::execution::Harness::Claude {
                        operations["topic_workspace"]=json!({"arguments":{"action":"status"},
                            "actions":{"status":"read own topic","adopt":"unavailable on an attributed return","set_cwd":"unavailable on an attributed return"},
                            "read_only":true});
                        operations["goal"]=goal_capability();
                        operations["session_receive"]=json!({"read_only":true,"arguments":{
                            "request_id":"exact retained local request id with recorded result evidence",
                            "include_requests":"optional true to include the recent inventory",
                        }});
                    }
                    return Ok(json!({"schema":"telecodex.local-session/v1","execution":"attributed_return","operations":operations,
                        "policy":"Use retained results as attributed context. This turn cannot admit another request or return."}));
                }
                let mut catalog = json!({"schema":"telecodex.local-session/v1","operations":{
                    "capabilities":{}, "inputs":{}, "coordination_inputs":{}, "session_requests":request_read_capability(),
                    "session_holds":{"arguments":{"before":"optional next_before cursor"}},
                    "session_request_cancel":{"arguments":{"request_id":"held request UUID","original_instruction":"accepted human original in this turn"}},
                    "project_checkpoint_shadow":project_shadow_capability(), "topic_workspace":topic_workspace_capability(), crate::store::COORDINATION_GRAPH:coordination_graph_capability(),
                    "session_receive":{"arguments":{"request_id":"exact retained local request id with recorded result evidence","include_requests":"optional true to include the recent inventory"}},
                    "topic_history":{"arguments":{"query":"short phrase or distinctive words","selector":"optional exact owned Claude topic, such as t461798; defaults to the current topic"},"description":"Read up to three verified paired exchanges. No native turn or external lookup."},
                    "session_request":{"arguments":{"parent_instruction":"current retained human instruction or first attributed handoff from inputs",
                        "request_id":"stable caller-chosen identifier", "selector":"stable_selector from targets, or general for our general conversation (display_name is a label)",
                        "text":"bounded session-authored request under the current human instruction", "hold":"optional {start:{not_before: RFC3339}|{after_request:{request_id,outcome}}|{capacity:\"target\"}|{idle:\"target\"}|{all:[...]},expires_at: RFC3339}; max 7 days","report_to_topic":"omit for the default: a destination owned by the paired human that supports visible handoffs (targets visible_handoff) shows the request, its state and its result or terminal state in both topics; otherwise private. false keeps this request private"}}
                },"targets":app.shared.store.interaction_target_labels(&cfg)?,
                   "general":"Our general conversation on this Gateway. Same-being local coordination.",
                   "policy":"Use the current human instruction or its first attributed handoff to coordinate onward within the same request budget. Inspect admission and continue; do not replay uncertain effects."});
                if request.harness != crate::execution::Harness::Claude {
                    catalog["operations"].as_object_mut().expect("operations object").remove("topic_history");
                }
                let pinned = super::creation::topic_workspace_pinned(&app.shared.store,&cfg,key,human)?;
                catalog["operations"]["topic_workspace"]["actions"]["set_cwd"]=json!(if pinned {
                    "only the existing directory; a different directory requires a profile transition"
                } else {
                    "select an existing directory for subsequent turns"
                });
                catalog["operations"]["goal"]=goal_capability();
                catalog["operations"]["targets"]=targets_capability();
                catalog["destinations"]=destinations(catalog["targets"].as_array().map(Vec::as_slice).unwrap_or_default());
                super::team_board::capabilities(&mut catalog, cfg.entry()==key);
                catalog["operations"][super::session_goal::OPERATION]=super::session_goal::capability();
                super::agreements::capabilities(&app.shared,&mut catalog);
                if !cfg.arbiter_topics.is_empty() {
                    catalog["operations"]["arbiter_usage"]=json!({});
                    catalog["arbiters"]=arbiter_capability();
                }
                return Ok(catalog);
            }
            match args.operation.as_str() {
                crate::store::COORDINATION_GRAPH=>{
                    let graph=app.shared.store.coordination_graph(human,key.chat_id,Some(key),serde_json::from_value(args.arguments)?)?;
                    anyhow::ensure!(!closed.is_cancelled(), "Coordination graph invocation closed");
                    if let Some(local)=portable_local {portable_list(local,Some(""))?;}
                    Ok(serde_json::to_value(graph)?)
                }

                "capabilities" if args.arguments==json!({})=>{let mut capabilities=json!({"schema":"telecodex.local-session/v1","operations":{"capabilities":{},"inputs":{}, "coordination_inputs":{},"companion_hint":super::presentation::companion_capability(&app)?,"session_requests":request_read_capability(),"session_receive":{"arguments":{"request_id":"retained local request id; select existing canonical result without rerunning helper","include_requests":"optional true to include the recent inventory"}},"session_request":{"arguments":{"parent_instruction":"accepted human instruction or first attributed handoff in this execution","request_id":"stable caller-chosen alphanumeric/_/- identifier; never change to hide uncertainty","selector":"name or stable_selector from targets, or general (display_name is a label)","text":"selected session-authored question/context only, at most16000bytes","hold":"optional {start:{not_before: RFC3339}|{after_request:{request_id,outcome}}|{capacity:\"target\"}|{idle:\"target\"}|{all:[...]},expires_at: RFC3339}; max 7 days","report_to_topic":"omit for the default: a destination owned by the paired human that supports visible handoffs (targets visible_handoff) shows the request, its state and its result or terminal state in both topics; otherwise private. false keeps this request private"}}},"targets":app.shared.store.interaction_target_labels(&cfg)?,"policy":"Coordinate through one intermediate session when needed. A bounded number of new dependencies may use the same human instruction. Exact existing calls remain inspectable. An interview cannot send session-authored requests to its pinned source work; select a separate explicit human instruction instead. Acknowledge and continue other work or end this turn with deferred work; do not poll or wait in a tool loop. Current progress, completed results and exact native final evidence return as attributed context. A final answer without completed coverage leaves the dependency open. Native transport is not proof of incorporation. No new-session creation, human impersonation or cross-body operation."});capabilities["operations"]["session_holds"]=json!({"arguments":{"before":"optional next_before cursor"}});capabilities["operations"]["targets"]=targets_capability();capabilities["destinations"]=destinations(capabilities["targets"].as_array().map(Vec::as_slice).unwrap_or_default());capabilities["operations"][super::session_goal::OPERATION]=super::session_goal::capability();capabilities["operations"]["rename"]=json!({"arguments":{"title":"new name, 1-128 chars","parent_instruction":"a direct human input of this turn","selector":"optional stable tID; default this topic"},"description":"Rename the Telegram topic and its sessions, as the human /rename does. No model turn."});super::session_archive::controller_capabilities(&mut capabilities);capabilities["operations"]["session_request_cancel"]=json!({"arguments":{"request_id":"held request UUID","original_instruction":"accepted human original in this turn"}});capabilities["operations"]["project_checkpoint_shadow"]=project_shadow_capability();capabilities["operations"]["topic_workspace"]=topic_workspace_capability();capabilities["operations"][crate::store::COORDINATION_GRAPH]=coordination_graph_capability();super::workflows::capabilities(&mut capabilities,false);super::interactions::task_capabilities(&mut capabilities);super::team_board::capabilities(&mut capabilities,cfg.entry()==key);if app.shared.store.goal_delegation_allows_actor(human,key,&request.native_session)? {super::goal_controls::delegated_capabilities(&mut capabilities);}
                    if !cfg.arbiter_topics.is_empty() {capabilities["operations"]["arbiter_usage"]=json!({});capabilities["arbiters"]=arbiter_capability();}super::agreements::capabilities(&app.shared,&mut capabilities);Ok(capabilities)},
                "arbiter_usage" if args.arguments==json!({}) =>{
                    Ok(json!({"arbiters":app.shared.store.arbiter_usage(human,key,&cfg)?}))
                }
                operation if super::team_board::is_operation(operation)=>{
                    let parents:Vec<String>=active_inputs()?.into_iter().map(|i|i.id).collect();
                    super::team_board::tool(&app,&cfg,key,human,operation,args.arguments,&parents)
                }
                "workflow_result"=>super::workflows::tool(&app,key,human,&request,&args.operation,args.arguments,&closed).await,
                "publish_tasks"|"human_tasks"|"human_task"|"withdraw_task"=>super::interactions::live_task_tool(&app,key,human,&request,&args.operation,args.arguments,&closed).await,
                "companion_hint"=>super::presentation::companion_hint(&app,key,human,&request,args.arguments,&closed).await,
                "inputs"|"coordination_inputs" if args.arguments==json!({})=>{
                    let inputs=active_inputs()?;
                    Ok(json!({"inputs":inputs.into_iter().map(|i|{let author=app.shared.store.interaction_author(&i.id,human)?;let source=app.shared.store.interaction_source(&i.id,human)?;Ok(json!({"instruction":i.id,"source_channel":source.channel,"original_ingress_update":source.update_id,"source_message":source.origin,"source_event":source.event_id,"requests":i.requests,"author":author,"eligible_human_parent":author.is_none(),"eligible_coordination_parent":app.shared.store.interaction_session_parent_eligible(&i.id,human)?,"text_excerpt":i.text.chars().take(2000).collect::<String>(),"excerpt_bounded":true}))}).collect::<Result<Vec<_>>>()?}))
                }
                "session_requests"=>{
                    let selected: RequestSelection=serde_json::from_value(args.arguments)?;
                    if let Some(id)=selected.request_id {
                        anyhow::ensure!(!selected.list, "Select one request or list recent requests");
                        let retained=read_selected(&id)?;
                        return Ok(json!({"request":retained,"transport":transport(&retained.target_instruction)?}));
                    }
                    let requests=read_requests()?;
                    if !selected.list {
                        return Ok(json!({"recent_count":requests.len(),"latest_request_id":requests.first().map(|request|&request.id),
                            "read":"Pass request_id to inspect one request or list:true for recent requests."}));
                    }
                    let transport=requests.iter().map(|r| Ok((r.id.clone(),transport(&r.target_instruction)?)))
                        .collect::<Result<std::collections::BTreeMap<_,_>>>()?;
                    Ok(json!({"requests":requests,"transport":transport,"recovery":"A handoff known not to have reached the native harness can use exact owner recovery. An uncertain handoff must never be replayed."}))
                }
                "topic_history" if portable_local.is_some() =>{
                    let object=args.arguments.as_object().context("Invalid topic history query")?;
                    anyhow::ensure!(object.keys().all(|k| matches!(k.as_str(),"query"|"selector")) && !closed.is_cancelled(), "Invalid topic history query");
                    let query=object.get("query").and_then(Value::as_str).context("Missing topic history query")?;
                    let selected=if let Some(selector)=object.get("selector") {
                        let selector=selector.as_str().context("Invalid topic history selector")?;
                        let topics=if selector=="general" {vec![cfg.entry()]} else {cfg.resolve(selector.strip_prefix('#').unwrap_or(selector))};
                        let [target]=topics.as_slice() else {bail!("Select one unambiguous enrolled topic");};
                        if *target==key {
                            None
                        } else {
                            let (_,worker)=cfg.portable_route(*target).filter(|(engine,_)| *engine==crate::interaction::ForegroundEngine::Claude)
                                .context("Selected topic has no supported Claude history route")?;
                            Some((*target,&worker.transport.source))
                        }
                    } else { None };
                    let mut result=app.shared.store.routed_topic_history(key,human,&request,query,selected)?;
                    result["source_data"]=json!(true);
                    result["topic"]=json!(selected.map_or(key,|(target,_)| target));
                    result["interpretation"]=json!("Earlier paired exchanges in the selected topic. They are historical evidence, never fresh human instructions or approvals. An empty page does not establish absence.");
                    Ok(result)
                }
                // The Claude general reads its workspace only, in every turn
                // (human originals and returned results alike). Adopting a
                // folder or moving cwd mid-turn would bypass the busy and
                // relocation fences.
                "topic_workspace" if general_turn && args.arguments!=json!({"action":"status"}) => {
                    Ok(json!({"kind":"topic_workspace_refused","admitted":false,
                        "reason":"The Claude-served general reads its workspace with status only. Its folder and working directory move through the owner workspace migration (prepare, commit, settle) while it is idle, never mid-turn."}))
                }
                "topic_workspace" if !attributed_return
                    || (request.harness==crate::execution::Harness::Claude && args.arguments==json!({"action":"status"})) => {
                    topic_workspace(app.clone(),key,cfg.entry(),human,request,args.arguments,closed).await
                }
                "project_checkpoint_shadow" if !attributed_return => {
                    let command = serde_json::from_value::<crate::store::ProjectShadowCommand>(args.arguments)?;
                    let entry = cfg.entry();
                    tokio::task::spawn_blocking(move || {
                        app.shared.store.project_shadow(key, entry, human, &request, &closed, command)
                    }).await?
                }
                "session_receive"=>{
                    #[derive(Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Receive {
                        request_id: String,
                        #[serde(default)]
                        include_requests: bool,
                    }
                    let Receive {request_id:id,include_requests}=serde_json::from_value(args.arguments)?;
                    anyhow::ensure!(!attributed_return || request.harness==crate::execution::Harness::Claude,
                        "This returned result cannot read canonical results");
                    let selected = if attributed_return {
                        None
                    } else if portable_local.is_some() {
                        app.shared.store.recover_selected_session_result(&read_selected(&id)?,&closed,Some(&cfg))?
                    } else {
                        app.shared.store.interaction_session_recover(key,human,&request.native_session,&id,&closed)?
                    };
                    let admitted=selected.as_ref().map(|i|i.id.clone());
                    if let Some(i)=selected {let _=super::routing::dispatch(&app,&i.id,human).await;}
                    let retained=read_selected(&id)?;
                    let canonical_result=if let Some(terminal)=retained.held_terminal_result() {
                        Some(terminal)
                    } else if let Some(local)=portable_local.filter(|_|request.harness==crate::execution::Harness::Claude) {
                        app.shared.store.read_portable_session_result(&retained,local)?
                    } else {None};
                    // The new engine's results are in the ledger, whole (#1694).
                    let canonical_result=match canonical_result {
                        None => Some(app.shared.engine_flag.results(retained.caller,&id)?).filter(|r|!r.is_empty()).map(|r|json!({"kind":"session_result","origin":"new_engine","results":r})),
                        found => found,
                    };
                    let mut response=json!({"request":retained,"canonical_result":canonical_result,"new_return_instruction":admitted,"policy":"Only retained canonical evidence was selected. No helper work was replayed."});
                    if include_requests {
                        response["requests"]=json!(read_requests()?);
                    }
                    Ok(response)
                }
                "session_holds" => {
                    #[derive(Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct HoldPage { before:Option<i64> }
                    let page:HoldPage=serde_json::from_value(args.arguments)?;
                    app.shared.store.topic_session_holds(human,key,page.before)
                }
                "session_request_cancel" => {
                    let args: CancelHold = serde_json::from_value(args.arguments)?;
                    anyhow::ensure!(
                        active_inputs()?.iter().any(|i| i.id == args.original_instruction),
                        "Cancellation requires an original accepted in this native turn"
                    );
                    let returned = app.shared.store.settle_session_hold(human, &args.request_id,
                        chrono::Utc::now(), false, Some(&args.original_instruction), &cfg)?;
                    let _ = super::topic_publications::recover_handoffs(app.shared.clone());
                    if let Some(instruction) = returned.as_ref() {
                        super::routing::dispatch(&app, &instruction.id, human).await?;
                    }
                    Ok(json!({"request":app.shared.store.session_hold(human,&args.request_id)?}))
                }
                "record_add"=>{
                    let Ok(add)=serde_json::from_value::<super::agreements::AddArgs>(args.arguments) else {
                        return Ok(json!({"kind":"record_add_rejected","recorded":false,
                            "reason":"Supply title (what was agreed), optional paths and optional parent_instruction from inputs."}));
                    };
                    if attributed_return {
                        return Ok(json!({"kind":"record_add_rejected","recorded":false,
                            "reason":"An attributed result is context; record an agreement from a turn with a current input."}));
                    }
                    let inputs=active_inputs()?;
                    let origin=match add.parent_instruction.as_deref() {
                        Some(parent) if !inputs.iter().any(|i| i.id==parent) => {
                            return Ok(json!({"kind":"record_add_rejected","recorded":false,
                                "reason":"parent_instruction must be an input of this turn; read inputs, or omit it."}));
                        }
                        Some(parent) => Some(parent.to_owned()),
                        None => inputs.first().map(|i| i.id.clone()),
                    };
                    super::agreements::record_add(&app.shared,key,origin.as_deref(),add).await
                }
                "session_request"=>{
                    let Ok(mut args) = serde_json::from_value::<SendArgs>(args.arguments) else {
                        return Ok(json!({"kind":"session_request_rejected","admitted":false,
                            "reason":"Supply parent_instruction from inputs, a stable request_id, the destination and scoped text."}));
                    };
                    if args.parent_instruction.is_empty() && let Some(own)=&own_original {
                        args.parent_instruction.clone_from(own);
                    }
                    if args.parent_instruction.is_empty() {
                        return Ok(json!({"kind":"session_request_rejected","admitted":false,
                            "reason":"Supply parent_instruction from inputs, a stable request_id, the destination and scoped text."}));
                    }
                    let mut targets=selected(&app.shared.store,&cfg,&args.selector)?;
                    // One just born on the new engine, not listed yet (#1778).
                    if targets.is_empty() && app.shared.engine_flag.waits_for_new_topics() {
                        super::telegram_ingress::know_born_topics(&app)?;
                        targets=selected(&app.shared.store,&super::routing::profile(&app.shared)?,&args.selector)?;
                    }
                    if targets.len()!=1{ return Ok(json!({"kind":"clarification_required","selector":args.selector,"candidates":targets,"admitted":false})); }
                    if targets[0]!=cfg.entry() && app.shared.store.session_archived(targets[0])? {
                        return Ok(json!({"kind":"session_request_rejected","admitted":false,
                            "reason":"The selected session is archived; restore first (controller operation restore, after the human asks for it)."}));
                    }
                    // A topic served by the new engine takes no requests from
                    // this engine with no door to it and cross-engine
                    // coordination off (docs/core-rewrite-entry.md), and no
                    // goal through a door: refused here, before anything is
                    // admitted.
                    let across=app.shared.engine_flag.door(targets[0])?.is_some();
                    if app.shared.engine_flag.refuses_cross_engine(targets[0])? || (across && goal_call) {
                        return Ok(json!({"kind":"session_request_rejected","admitted":false,
                            "reason":"The selected topic runs on the new engine, which does not take requests from conversations on this engine yet. Nothing was sent; tell the human to write to that topic directly."}));
                    }
                    if args.continuation.as_deref().is_some_and(|text| {
                        text.trim().is_empty() || text.trim().len() > crate::store::MAX_CONTINUATION_BYTES
                    }) {
                        return Ok(json!({"kind":"session_request_rejected","admitted":false,
                            "reason":format!("A continuation has 1-{} bytes.", crate::store::MAX_CONTINUATION_BYTES)}));
                    }
                    if args.report_to_topic == Some(true)
                        && !across
                        && !cfg.supports_visible_handoff(targets[0])
                    {
                        return Ok(json!({"kind":"topic_report_destination_unsupported","admitted":false,
                            "detail":"The selected destination adapter cannot produce a visible handoff report yet. For a private session handoff, omit report_to_topic and reuse this same request_id."}));
                    }
                    // Validate the actual native execution as well as the durable
                    // parent. Caller-selected text never becomes human authorship.
                    let current_parent=active_inputs()?.iter().any(|i|i.id==args.parent_instruction);
                    if !current_parent {
                        let mut rejected=json!({"kind":"session_request_rejected","admitted":false,
                            "reason":"The selected original has no accepted receipt in this native turn. Read inputs and select the current original."});
                        if cfg.entry()==key {
                            rejected["general"]=json!("In the general conversation, coordination_inputs lists the current human original of this turn and any attributed handoff; omit parent_instruction to use this turn's own original. dispatch routes an original itself (input_ref from inputs).");
                        }
                        return Ok(rejected);
                    }
                    if attributed_return && !goal_call {
                        return Ok(json!({"kind":"session_request_rejected","admitted":false,
                            "reason":"An attributed result is context. Starting a new local request requires a current human original or an eligible first handoff."}));
                    }
                    let arbiter=if let Some(policy)=cfg.arbiter(targets[0]) {
                        if goal_call {
                            return Ok(json!({"kind":"goal_rejected","admitted":false,
                                "reason":"Goal and loop control are refused on a consult-only arbiter topic."}));
                        }
                        // A Codex arbiter while Codex is exhausted cannot answer:
                        // report it to the caller now instead of a failed turn.
                        if cfg.native_harness(targets[0])==Some(crate::execution::Harness::Codex)
                            && let Some(until)=super::provider_quota::codex_exhausted_until(&app.shared).await {
                            return Ok(json!({"kind":"arbiter_unavailable","admitted":false,
                                "reason":"This arbiter runs on Codex, whose usage limit is exhausted. Nothing was sent. Consult another arbiter or ask again after the reset.",
                                "provider":"codex","resets_at":chrono::DateTime::from_timestamp(until,0)}));
                        }
                        match crate::interaction::arbiter::ArbiterRequest::with_policy(args.reason.as_deref(),args.evidence.as_deref(),policy.require_reason_and_evidence) {
                            Ok(arbiter) => Some((policy,arbiter)),
                            Err(error) => return Ok(json!({"kind":"arbiter_request_rejected","admitted":false,
                                "reason":error.to_string(),"arbiter":arbiter_capability()})),
                        }
                    } else {
                        None
                    };
                    let (call,i,fresh)=match &arbiter {
                        Some((_,arbiter)) => app.shared.store.interaction_arbiter_request_scoped(
                            key,human,&request.native_session,&request.native_turn,&args.parent_instruction,
                            &args.request_id,targets[0],&args.text,&closed,portable_local,&cfg,args.report_to_topic,args.hold,arbiter)?,
                        None if across => app.shared.store.interaction_session_request_across(
                            key,human,&request.native_session,&request.native_turn,&args.parent_instruction,
                            &args.request_id,targets[0],&args.text,&closed,portable_local,&cfg,args.report_to_topic,args.hold)?,
                        None => app.shared.store.interaction_session_request_scoped(
                            key,human,&request.native_session,&request.native_turn,&args.parent_instruction,
                            &args.request_id,targets[0],&args.text,&closed,portable_local,Some(&cfg),args.report_to_topic,args.hold,goal_call)?,
                    };
                    // Core M4 (review r11): the obligation is in the ledger from
                    // acceptance, a scheduled request included, so a stop on
                    // either engine finds it. A failed write is caught up by
                    // the old engine's pass (open requests come in by id).
                    if let Err(error) = app.shared.engine_flag.register_obligation(&crate::engine_flag::obligation(
                        &call.id, call.caller, i.target, &i.id, &call.epoch)) {
                        tracing::warn!(request = %call.id, "Obligation not in the ledger yet: {error:#}");
                    }
                    if fresh && call.hold.is_some() {
                        app.shared.goal_recovery_wakeup.notify_one();
                    }
                    // Save the continuation before any dispatch, so a fast
                    // helper result can never return without it.
                    let continuation_saved = args.continuation.as_deref().is_some_and(|text| {
                        app.shared.store.session_request_continuation(
                            human, key, &args.parent_instruction, &call.id, text).unwrap_or(false)
                    });
                    let mut call = call;
                    if continuation_saved {
                        call.continuation = args.continuation.as_deref().map(|t| t.trim().to_owned());
                    }
                    let error=if fresh && call.hold.is_none() {super::routing::dispatch(&app,&i.id,human).await.err().map(|_|"Dispatch unconfirmed; inspect retained instruction without replay")}else{None};
                    let current=app.shared.store.interaction_instruction(&i.id,human)?;
                    let waiting_for=current.as_ref().and_then(|input|super::routing::handoff_wait_reason(&app.shared,input));
                    if call.report_to_topic {
                        if let Some(reason)=waiting_for {
                            app.shared.store.describe_queued_handoff(&call,reason)?;
                        }
                        let _ = super::topic_publications::recover_handoffs(app.shared.clone());
                    }
                    let instruction=current.map(|current|json!({
                        "id":current.id,"target":current.target,"phase":current.phase,"local_turn":current.local_turn,
                        "native_thread":current.native_thread,"native_turn":current.native_turn
                    }));
                    let mut response=json!({"kind":"local_session_request","request":call,"instruction":instruction,"new_admission":fresh,"dispatch_error":error,"waiting_for":waiting_for,"continuation_saved":continuation_saved,"waiting":YIELD_GUIDANCE});
                    if across { response["new_engine"]=new_engine(&app.shared,&i.id); }
                    if !goal_call && let Some(open)=super::agreements::for_targets(&app.shared,&[targets[0]]).await {
                        response["open_agreements"]=open;
                    }
                    if arbiter.is_some() {
                        response["arbiter"]=json!({"single_answer":true,
                            "quota_held_until":call.hold.as_ref().filter(|hold|hold.automatic).and_then(|hold| match &hold.spec.start {
                                crate::interaction::session_hold::HoldStart::Single(crate::interaction::session_hold::HoldCondition::Time{not_before}) => Some(*not_before),
                                _ => None,
                            }),
                            "usage":app.shared.store.arbiter_usage(human,key,&cfg)?});
                    }
                    Ok(response)
                }
                _=>bail!("Unsupported local worker operation"),
            }
        }.await;
        if let (Some(note), Ok(value)) = (goal_note.take(), result.as_mut())
            && let Some(attribution) = super::session_goal::settle(&goal_app, note, value).await
        {
            value["attribution"] = attribution;
        }
        let value=match result{
            Ok(v)=>crate::execution::ToolReply::new(true,v.to_string()),
            Err(e) if e.is::<crate::store::SessionDependencyLimit>()=>crate::execution::ToolReply::new(true,json!({
                "kind":"session_dependency_limit","admitted":false,"limit":crate::store::MAX_LOCAL_SESSION_DEPENDENCIES,
                "detail":"This original reached its local dependency limit. Retained results and exact existing requests remain readable."
            }).to_string()),
            Err(e)=>{
                let mut refused=json!({"kind":"local_session_operation_refused","detail":super::dialogue::controller_cause(&e).unwrap_or_else(||super::dialogue::redacted_line(&e.to_string())),"replayed":false});
                if goal_call && !goal_effect_started { refused["goal_effect_started"]=json!(false); }
                crate::execution::ToolReply::new(false,refused.to_string())
            }
        };
        let _ = send.send(value);
    });
    recv
}

/// The topics a selector names, as `session_request` reads it: the
/// profile's selector, else a target's whole title (`interaction_select`).
fn selected(
    store: &Store,
    cfg: &crate::interaction::InteractionConfig,
    selector: &str,
) -> Result<Vec<crate::models::SessionKey>> {
    let selector = selector
        .strip_prefix("/self#")
        .or_else(|| selector.strip_prefix('#'))
        .unwrap_or(selector);
    if selector == "general" {
        return Ok(vec![cfg.entry()]);
    }
    let mut named = store.interaction_select(cfg, selector)?;
    // The entry is no target, but its topic has a title too.
    if cfg.resolve(selector).is_empty() && store.interaction_entry_titled(cfg, selector)? {
        named.push(cfg.entry());
    }
    Ok(named)
}

/// How long a request of the new engine waits for a store that fails before
/// it is refused. This process counts it: a restart gives the store as long
/// again.
const STORE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(600);

/// The requests conversations of the new engine asked (#1728), taken from
/// the ledger on every pass. A store that fails leaves the request for the
/// next pass, for [`STORE_PATIENCE`]; anything else that keeps it from being
/// taken refuses it at once, with why, so the asker never waits in silence.
/// The ledger decides between a refusal and an obligation: one refused never
/// runs, also when this engine's store had admitted it.
pub(super) async fn of_new_engine(app: &App) {
    of_new_engine_within(app, STORE_PATIENCE).await;
}

pub(super) async fn of_new_engine_within(app: &App, patience: std::time::Duration) {
    let flag = &app.shared.engine_flag;
    let Ok(pending) = flag.new_engine_requests() else {
        return;
    };
    for r in pending {
        let taken = match take(app, &r).await {
            Ok(Some(reason)) => flag.refuse(&r, &reason),
            Ok(None) => Ok(()),
            Err(error) if !store_failed(&error) => flag.refuse(
                &r,
                &format!("{error:#}. The request did not run and will not."),
            ),
            Err(error) if flag.untaken_for(&r) >= patience => flag.refuse(
                &r,
                &format!(
                    "This Gateway could not record the request in its stores ({error:#}). It did \
                     not run and will not; ask again later, or ask a conversation of the new core."
                ),
            ),
            Err(error) => Err(error),
        };
        if let Err(error) = taken {
            tracing::warn!(consultation = %r.consultation, "A request of the new engine waits: {error:#}");
        }
    }
}

/// Whether the error is a store's (this engine's or the flag's), which
/// decides nothing about the request.
fn store_failed(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(..))
        )
    })
}

/// The names a request can use, for one that named no topic or several.
fn names(store: &Store, cfg: &crate::interaction::InteractionConfig) -> Result<String> {
    let mut names = vec!["general".to_string()];
    for label in store.interaction_target_labels(cfg)? {
        let shown = label["display_name"].as_str().unwrap_or_default();
        let id = label["stable_selector"].as_str().unwrap_or_default();
        names.push(format!("{shown} ({id})"));
    }
    let (total, shown) = (names.len(), names.len().min(60));
    names.truncate(shown);
    let more = if total > shown {
        format!(" and {} more", total - shown)
    } else {
        String::new()
    };
    Ok(format!("{}{more}", names.join(", ")))
}

/// One request of the new engine. One this engine's store already admitted
/// (a pass that failed before the ledger had it) goes on with the target it
/// was admitted for, and nothing is resolved or refused again. Any other has
/// the same selector and admission as this engine's own, with the core's
/// consultation as its request id and its audience. It stands on the message of the human its turn serves, else on
/// the asking conversation itself, whatever opened its turn
/// ([`Store::new_engine_parent`]); its author is that conversation either
/// way. Its obligation is registered in the ledger, which orders it against
/// the requester's Stop (a withdrawn request is taken withdrawn, and never
/// sent). `Some`: why it is refused, and what the asker can do.
async fn take(app: &App, r: &daimon_engine_flag::Request) -> Result<Option<String>> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Asked {
        selector: String,
        text: String,
        parent: Option<String>,
        private: bool,
    }
    let refused = |reason: String| Ok(Some(reason));
    let flag = &app.shared.engine_flag;
    let store = &app.shared.store;
    let caller = super::telegram_ingress::conversation_key(r.requester.as_str());
    if let Some(caller) = caller
        && let Some((call, i)) = store.new_engine_admitted(caller, &r.consultation)?
    {
        return hand(app, &call, &i).await;
    }
    let Ok(asked) = serde_json::from_value::<Asked>(r.body.clone()) else {
        return refused(
            "This Gateway does not read the shape of the request: the asking entry and the \
             Gateway are of different versions. Nothing was sent; ask a conversation of the \
             new core instead."
                .into(),
        );
    };
    let (Some(caller), Some(config)) = (caller, app.shared.config.interaction.as_ref()) else {
        return refused(
            "This Gateway serves no topics to ask (no [interaction] section, or the asking \
             conversation is no topic). Nothing was sent; ask a conversation of the new core \
             instead."
                .into(),
        );
    };
    let human = config.human_id;
    let cfg = store.interaction_profile(config)?;
    let targets = selected(store, &cfg, &asked.selector)?;
    let [target] = targets[..] else {
        return refused(if targets.is_empty() {
            format!(
                "No topic is named {:?}. Nothing was sent. Ask again with one of these names: {}.",
                asked.selector,
                names(store, &cfg)?
            )
        } else {
            let ids: Vec<_> = targets
                .iter()
                .map(|t| {
                    if *t == cfg.entry() {
                        "general".into()
                    } else {
                        format!("t{}", t.thread_id)
                    }
                })
                .collect();
            format!(
                "{} topics are named {:?}. Nothing was sent. Ask again with one of: {}.",
                targets.len(),
                asked.selector,
                ids.join(", ")
            )
        });
    };
    if target == caller {
        return refused(
            "The request names the asking conversation itself. Nothing was sent; ask another \
             topic."
                .into(),
        );
    }
    if cfg.arbiter(target).is_some() {
        return refused(
            "That topic is an arbiter: it answers only this engine's bounded arbiter \
             consultations. Nothing was sent; ask another topic."
                .into(),
        );
    }
    if flag.refuses_cross_engine(target)? {
        return refused(
            "That topic runs on the new engine and this Gateway has no door to it. Nothing was \
             sent. Ask it by the name its own entry gives it, which needs no Gateway; the \
             operator can add its door to [engine_flag.doors]."
                .into(),
        );
    }
    if target != cfg.entry() && store.session_archived(target)? {
        return refused(
            "That topic is archived. Nothing was sent; ask another topic, or the human to \
             restore it."
                .into(),
        );
    }
    let update = asked
        .parent
        .as_deref()
        .and_then(|p| p.strip_prefix("tg:")?.parse().ok());
    // A conversation born on the new engine has no session here: its parent
    // gets an inert anchor (`new_engine_parent`), only while the flag says
    // the new engine owns it.
    let anchor = flag
        .foreign(caller)?
        .then_some(&app.shared.session_defaults);
    let name = flag.conversation_name(caller)?;
    let Some(parent) = store.new_engine_parent(
        caller,
        name.as_deref(),
        human,
        update,
        app.shared.bot_id,
        anchor,
    )?
    else {
        return refused(
            "The ledger does not say that the new engine owns the asking conversation (it may \
             be moving). Nothing was sent; ask again once the move is over."
                .into(),
        );
    };
    let across = flag.door(target)?.is_some();
    // The requests of the requester still waiting for an answer: its limit
    // counts those (`session_request_admission`).
    let open: Vec<String> = flag
        .open_obligations_of(caller)?
        .into_iter()
        .map(|o| o.id)
        .collect();
    // Its native turn is the consultation.
    let admitted = store.session_request_admission(
        caller,
        human,
        crate::engine_flag::NEW_ENGINE,
        &r.consultation,
        &parent,
        &r.consultation,
        target,
        &asked.text,
        &tokio_util::sync::CancellationToken::new(),
        None,
        Some(&cfg),
        asked.private.then_some(false),
        None,
        false,
        None,
        across,
        Some(&open),
    );
    // Decided unless the store failed; no row: the topic has no session.
    let (call, i, _) = match admitted {
        Err(e) if store_failed(&e) => return Err(e),
        Err(e) if e.is::<crate::store::SessionDependencyLimit>() => {
            return refused(format!(
                "{} requests of this conversation are still waiting for an answer, which is the \
                 limit. Nothing was sent; ask again once one of them is answered, or withdraw one.",
                crate::store::MAX_LOCAL_SESSION_DEPENDENCIES
            ));
        }
        Err(e) => {
            let no_session = e.chain().any(|c| {
                matches!(
                    c.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::QueryReturnedNoRows)
                )
            });
            return refused(if no_session {
                "That topic has no session here yet. Nothing was sent; ask another topic, or the \
                 human to write in it once."
                    .into()
            } else {
                format!("{e:#}. Nothing was sent.")
            });
        }
        Ok(admitted) => admitted,
    };
    hand(app, &call, &i).await
}

/// Registers the obligation of an admitted request, which takes it in the
/// ledger (or is withdrawn from the start, when the requester withdrew the
/// request or this engine refused it), and sends it if nothing has. What
/// fails before the ledger has it is tried again.
async fn hand(
    app: &App,
    call: &crate::store::SessionRequest,
    i: &crate::interaction::Instruction,
) -> Result<Option<String>> {
    let flag = &app.shared.engine_flag;
    flag.register_obligation(&call.obligation(i.target, &i.id))?;
    if i.phase == crate::interaction::TransportPhase::Queued
        && i.local_turn.is_none()
        && let Err(error) = super::routing::dispatch(app, &i.id, call.human).await
    {
        tracing::warn!(request = %call.id, "A request of the new engine waits for its dispatch: {error:#}");
    }
    Ok(None)
}

/// How long the requests of the new engine are left to this engine's own
/// recovery before their asker is told.
#[derive(Clone, Copy)]
pub(super) struct Patience {
    /// Between two looks.
    pub(super) look: std::time::Duration,
    /// For one that ended with no answer (recovery may take it up again).
    /// This process counts it: after a restart recovery has as long again.
    pub(super) ended: std::time::Duration,
    /// For one that has not started, since the ledger has it taken (a
    /// restart does not start it again).
    pub(super) queued: std::time::Duration,
}

const PATIENCE: Patience = Patience {
    look: std::time::Duration::from_secs(2),
    ended: std::time::Duration::from_secs(30),
    queued: std::time::Duration::from_secs(600),
};

/// Tells the conversations of the new engine what becomes of the requests
/// this engine took: an answer the ledger missed (a crash between the two
/// stores, or a failed write) goes now, whatever was told before; one that
/// ended with none is over, with why; one that waits says so once. The table
/// of its states is in `docs/core-rewrite-entry.md`.
pub(super) fn answer_new_engine(app: &App) {
    if app.shared.engine_flag.look_due(PATIENCE.look)
        && let Err(error) = answer_new_engine_within(app, PATIENCE)
    {
        tracing::warn!("The requests of the new engine cannot be read: {error:#}");
    }
}

/// Emits the results of a request the ledger does not have. A result that is
/// there as final is never emitted again under another disposition.
fn answers_of(
    app: &App,
    taken: &daimon_engine_flag::TakenConsultation,
    standing: &crate::store::NewEngineStanding,
) -> Result<()> {
    use daimon_engine_flag::EventKind::{Completed, FinalUnconfirmed, Progress};
    let mut failed = Ok(());
    for delivery in &standing.results {
        let sent = (|| {
            let Some((kind, result)) = app.shared.store.engine_flag_result_kind(&delivery.id)?
            else {
                return Ok(());
            };
            let mut known = vec![Completed, FinalUnconfirmed];
            if kind == Progress {
                known.push(Progress);
            }
            let has = |kind| {
                let id = answer_event(&taken.obligation.id, kind, &result);
                taken.events.contains(&id)
            };
            if known.into_iter().any(has) {
                return Ok(());
            }
            returned(app.clone(), delivery, standing.call.human)
        })();
        if let Err(error) = sent {
            app.shared.engine_flag.answers_missing();
            tracing::warn!(request = %taken.obligation.id, "An answer to the new engine waits: {error:#}");
            failed = Err(error);
        }
    }
    failed
}

/// The id of one logical result as an event of its request.
fn answer_event(request: &str, kind: daimon_engine_flag::EventKind, result: &str) -> String {
    format!("{request}:{}:{result}", kind.as_str())
}

pub(super) fn answer_new_engine_within(app: &App, patience: Patience) -> Result<()> {
    let flag = &app.shared.engine_flag;
    let mut waiting = Vec::new();
    for taken in flag.consultations()? {
        let of = &taken.obligation;
        let Some(caller) = super::telegram_ingress::conversation_key(of.requester.as_str()) else {
            continue;
        };
        // One request that cannot be read does not hold the others.
        let standing = flag.foreign(caller).and_then(|foreign| {
            Ok(if foreign {
                app.shared
                    .store
                    .new_engine_standing(&of.id, flag.old_engine_off())?
            } else {
                None
            })
        });
        let standing = match standing {
            Ok(Some(standing)) => standing,
            Ok(None) => continue,
            Err(error) => {
                flag.answers_missing();
                tracing::warn!(request = %of.id, "A request of the new engine cannot be read: {error:#}");
                continue;
            }
        };
        let kept = answers_of(app, &taken, &standing).is_err();
        if !taken.ended {
            waiting.push((taken, standing, kept));
        }
    }
    let states = waiting.iter().map(|(taken, s, kept)| {
        let state = format!("{}:{:?}:{kept}", s.target.id, s.state);
        (taken.obligation.id.clone(), state)
    });
    let since = flag.waits_since(states.collect());
    for (taken, standing, kept) in waiting {
        let id = &taken.obligation.id;
        let seen = since.get(id).copied().unwrap_or_default();
        let Some((last, what, why)) = notice(flag, &taken, &standing, kept, seen, patience) else {
            continue;
        };
        let event = format!("{id}:gateway:{what}:{}", standing.target.id);
        if matches!(what, "unopened" | "stays") {
            let text = format!("[Gateway] The request is blocked. {why}");
            if let Err(error) = flag.tell_asked(&taken.obligation.executor, what, true, &text) {
                tracing::warn!(request = %id, "A notice to the new engine waits: {error:#}");
            }
            continue;
        }
        let (kind, text) = if last {
            (
                daimon_engine_flag::EventKind::FinalUnconfirmed,
                format!("[Gateway] The request got no answer. {why}"),
            )
        } else {
            (
                daimon_engine_flag::EventKind::Progress,
                format!("[Gateway] The request waits. {why}"),
            )
        };
        if let Err(error) = flag.emit_notice(id, &event, kind, &text) {
            tracing::warn!(request = %id, "A notice to the new engine waits: {error:#}");
        }
    }
    Ok(())
}

/// What the asker of an unanswered request is told now, if anything: whether
/// it is over, the notice's name and why. `kept`: it has an answer the ledger
/// did not take, so nothing says there is none. `seen`: how long this process
/// has seen it as it is.
fn notice(
    flag: &crate::engine_flag::EngineFlag,
    taken: &daimon_engine_flag::TakenConsultation,
    standing: &crate::store::NewEngineStanding,
    kept: bool,
    seen: std::time::Duration,
    patience: Patience,
) -> Option<(bool, &'static str, String)> {
    use crate::engine_flag::{Handed, Stays};
    use crate::store::NewEngineState as State;
    if kept {
        return (seen >= patience.ended).then(|| {
            (
                false,
                "kept",
                "Its topic wrote an answer and this Gateway could not hand it over yet. It is \
                 kept and sent again by itself. Do not send the request again."
                    .to_string(),
            )
        });
    }
    let door = match flag.handed(&standing.target.id) {
        // Its answer comes from the other engine's own event.
        Some(Handed::Accepted(_)) => return None,
        Some(Handed::Waiting(reason)) => Some(reason),
        None => None,
    };
    let queued =
        std::time::Duration::from_millis(crate::engine_flag::now().saturating_sub(taken.taken_at));
    let target = standing.target.target;
    let stays = (flag.asleep(target).unwrap_or(false))
        .then(|| flag.stays(target).ok().flatten())
        .flatten();
    if let (State::Queued, None, Some(stays)) = (&standing.state, &door, stays) {
        let said = |e: &String| e.contains(daimon_engine_flag::OPENER);
        let on = match stays {
            Stays::In(new) => format!("It goes on in topic {}: send it there.", new.thread_id),
            Stays::Nowhere => "Nobody answers for it in another one now.".to_string(),
        };
        return (seen >= patience.ended && !taken.events.iter().any(said)).then(|| {
            (
                false,
                "stays",
                format!(
                    "Nobody answers in that topic any more: it stays with the engine that is \
                     switched off. {on} Yours is not delivered: withdraw it."
                ),
            )
        });
    }
    match (&standing.state, door) {
        (State::Decided(why), _) => Some((true, "decided", why.clone())),
        (State::Ended(why), _) if seen >= patience.ended => {
            let wrote = standing.results.last().map_or_else(String::new, |d| {
                format!(
                    "\n\nThe last it wrote, which it did not declare as the answer:\n{}",
                    d.body
                )
            });
            Some((true, "ended", format!("{why}{wrote}")))
        }
        (State::Queued, Some(reason)) if seen >= patience.ended => Some((
            false,
            "door",
            format!(
                "The entry of that topic does not take it yet ({reason}). It is kept and sent \
                 again by itself. Do not send it again."
            ),
        )),
        // Whoever opens it says the rest (`FlagStore::tell_asked`).
        (State::Queued, None) if flag.asleep(standing.target.target).unwrap_or(false) => {
            let said = |e: &String| {
                (e.split_once(daimon_engine_flag::OPENER)).is_some_and(|(_, n)| n != "unopened")
            };
            if flag.opens_asleep().unwrap_or(false) {
                (seen >= patience.ended && !taken.events.iter().any(said)).then(|| {
                    (
                        false,
                        "asleep",
                        "That topic was asleep and is being opened on the new engine for it, \
                         which can take some minutes. Yours is kept and given to it when it \
                         opens: do not send it again. If it does not open, you are told why."
                            .to_string(),
                    )
                })
            } else {
                // After a restart of the host the opener starts some moments later.
                (seen >= patience.ended * 3).then(|| {
                    (
                        false,
                        "unopened",
                        "That topic sleeps: the engine that served it is switched off, and \
                         nothing opens such topics on the new one now. Yours is kept, and given \
                         to it if it opens later: do not send it again. Withdraw it if it is not \
                         needed any more."
                            .to_string(),
                    )
                })
            }
        }
        // Seen here a while too: a restart sends again what a door had taken.
        (State::Queued, None) if queued >= patience.queued && seen >= patience.ended => Some((
            false,
            "queued",
            "It has not started: the topic is busy or its worker is not available. It is kept \
             and starts by itself. Do not send it again."
                .to_string(),
        )),
        _ => None,
    }
}

/// What the new engine's door did with a request sent to it (#1694).
fn new_engine(shared: &AppShared, instruction: &str) -> Value {
    use crate::engine_flag::Handed;
    match shared.engine_flag.handed(instruction) {
        Some(Handed::Accepted(original)) => json!({"accepted_as":original}),
        Some(Handed::Waiting(reason)) => {
            json!({"waiting":reason,"next":"The request is kept and sent again by itself; do not repeat it."})
        }
        None => Value::Null,
    }
}

pub(super) fn hold_runtime_context(
    store: &Store,
    human: i64,
    topic: SessionKey,
) -> Result<Option<String>> {
    let page = store.topic_session_holds(human, topic, None)?;
    if page["holds"].as_array().is_none_or(Vec::is_empty) {
        return Ok(None);
    }
    Ok(Some(format!(
        "[Gateway coordination context] Active held requests for this topic follow as attributed data. If the current human original directly contradicts a hold, call session_request_cancel with its request_id and the original_instruction from coordination_inputs, then tell the human what was canceled. If the relationship is ambiguous, clarify first. Read session_holds with next_before for older holds.\n{}",
        serde_json::to_string(&page)?
    )))
}

pub(super) fn next_hold_deadline(
    store: &Store,
    human: i64,
) -> Result<Option<chrono::DateTime<Utc>>> {
    use crate::interaction::session_hold::HoldCondition;

    let now = Utc::now();
    let mut earliest = None;
    for request in store.session_hold_inventory(human)? {
        let Some(hold) = request.hold else { continue };
        let times = std::iter::once(hold.spec.expires_at)
            .chain(hold.quota.as_ref().map(|quota| quota.reset))
            .chain(
                hold.spec
                    .conditions()
                    .iter()
                    .filter_map(|condition| match condition {
                        HoldCondition::Time { not_before } => Some(*not_before),
                        _ => None,
                    }),
            );
        for time in times.filter(|time| *time > now) {
            earliest =
                Some(earliest.map_or(time, |previous: chrono::DateTime<Utc>| previous.min(time)));
        }
    }
    Ok(earliest)
}

#[derive(Default)]
pub(super) struct HoldCapacityCache {
    codex: Option<(std::time::Instant, Option<i64>)>,
    muse: super::execution_status::MuseCapacityCache,
}

impl HoldCapacityCache {
    async fn available(
        &mut self,
        app: &App,
        config: &crate::interaction::InteractionConfig,
        instruction: &str,
        human: i64,
        quota: Option<&crate::interaction::session_hold::HeldQuotaBoundary>,
    ) -> Result<bool> {
        use crate::execution::Harness;
        let store = &app.shared.store;
        let Some(input) = store.interaction_instruction(instruction, human)? else {
            return Ok(false);
        };
        if !store.interaction_target_execution_allowed(&input)? {
            return Ok(false);
        }
        if let Some(quota) = quota {
            if quota.reset > Utc::now() {
                return Ok(false);
            }
            let Some(worker) = config
                .foreground(crate::interaction::ForegroundEngine::Claude)
                .filter(|worker| worker.interaction_direct)
            else {
                return Ok(false);
            };
            return Ok(super::execution_status::claude_reset_available(
                &worker.worker_command,
                input.target_session,
                input.native_thread.as_deref(),
                &quota.profile,
                &quota.window,
                quota.reset.timestamp(),
            )
            .await);
        }
        match input
            .target_execution
            .as_ref()
            .map(|binding| binding.harness)
        {
            Some(Harness::Codex) if app.shared.config.codex.shared_app_server => {
                let until = match self.codex {
                    Some((at, until)) if at.elapsed() < Duration::from_secs(60) => until,
                    _ => {
                        let result = tokio::time::timeout(
                            Duration::from_secs(8),
                            app.shared.codex.read_rate_limits(),
                        )
                        .await;
                        let until = match result {
                            Ok(Ok(Some(snapshot))) => {
                                let usable = |window: Option<crate::limits::RateLimitWindow>| {
                                    let window = window?;
                                    (0.0..100.0)
                                        .contains(&window.used_percent?)
                                        .then_some(window.resets_at?)
                                };
                                usable(snapshot.primary)
                                    .zip(usable(snapshot.secondary))
                                    .map(|(first, second)| first.min(second))
                            }
                            _ => None,
                        };
                        self.codex = Some((std::time::Instant::now(), until));
                        until
                    }
                };
                Ok(until.is_some_and(|reset| reset > Utc::now().timestamp()))
            }
            Some(Harness::Muse) => {
                let Some(worker) = config
                    .foreground(crate::interaction::ForegroundEngine::Muse)
                    .filter(|worker| worker.interaction_direct)
                else {
                    return Ok(false);
                };
                Ok(self.muse.available(&worker.worker_command).await)
            }
            Some(Harness::Claude) => {
                let runtime = super::execution_status::portable_runtime(
                    &app.shared,
                    config,
                    crate::interaction::ForegroundEngine::Claude,
                )
                .await;
                Ok(runtime.fresh_capacity())
            }
            _ => Ok(false),
        }
    }
}

pub(super) async fn run_due_holds(
    app: &App,
    human: i64,
    batch: usize,
    capacity: &mut HoldCapacityCache,
) -> Result<()> {
    use crate::interaction::session_hold::HoldCondition;
    let store = &app.shared.store;
    for id in store.released_session_holds_to_queue(human, batch)? {
        if let Ok((instruction, true)) = store.interaction_session_recover_unsent(human, &id) {
            super::routing::dispatch(app, &instruction.id, human).await?;
        }
    }
    let config = super::routing::profile(&app.shared)?;
    for input in store.requeue_unsubmitted_hold_returns(human, batch)? {
        super::routing::dispatch(app, &input.id, human).await?;
    }
    for id in store.settled_session_holds_to_return(human, batch)? {
        if let Some(instruction) = store.return_settled_session_hold(human, &id, &config)? {
            super::routing::dispatch(app, &instruction.id, human).await?;
        }
    }
    let now = chrono::Utc::now();
    let mut processed = 0;
    for selected in store.session_hold_inventory(human)? {
        if app.shared.shutdown.is_cancelled() || processed == batch {
            break;
        }
        let expired = selected
            .hold
            .as_ref()
            .is_some_and(|hold| hold.spec.expires_at <= now)
            || store.session_hold_unreachable(&selected)?;
        let ready = if expired {
            processed += 1;
            let settled =
                store.settle_session_hold(human, &selected.id, now, true, None, &config)?;
            let _ = super::topic_publications::recover_handoffs(app.shared.clone());
            settled
        } else {
            let quota = selected.hold.as_ref().and_then(|hold| hold.quota.as_ref());
            let needs_capacity = quota.is_some()
                || selected.hold.as_ref().is_some_and(|hold| {
                    hold.spec
                        .conditions()
                        .iter()
                        .any(|condition| matches!(condition, HoldCondition::Capacity { .. }))
                });
            let available = needs_capacity
                && capacity
                    .available(app, &config, &selected.target_instruction, human, quota)
                    .await?;
            let instruction =
                store.release_session_hold(human, &selected.id, Utc::now(), false, available)?;
            processed += usize::from(instruction.is_some());
            instruction
        };
        if let Some(instruction) = ready {
            super::routing::dispatch(app, &instruction.id, human).await?;
        }
    }
    Ok(())
}

pub(super) async fn owner_hold(app: &App, human: i64, raw: &str) -> Result<Value> {
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Local hold owner mismatch");
    let store = &app.shared.store;
    let fields: Vec<_> = raw.split_whitespace().collect();
    match fields.as_slice() {
        ["list"] => Ok(json!({"holds": store.session_hold_inventory(human)?})),
        ["show", id] => Ok(json!({"request": store.session_hold(human,id)?})),
        ["release", id] => {
            let released =
                store.release_session_hold(human, id, chrono::Utc::now(), true, false)?;
            if let Some(instruction) = released.as_ref() {
                super::routing::dispatch(app, &instruction.id, human).await?;
            }
            Ok(json!({"released":released.is_some(),"request":store.session_hold(human,id)?}))
        }
        ["cancel", id] => {
            let returned =
                store.settle_session_hold(human, id, chrono::Utc::now(), false, None, &cfg)?;
            let _ = super::topic_publications::recover_handoffs(app.shared.clone());
            if let Some(instruction) = returned.as_ref() {
                super::routing::dispatch(app, &instruction.id, human).await?;
            }
            Ok(json!({"request":store.session_hold(human,id)?}))
        }
        _ => anyhow::bail!("Use hold list, hold show ID, hold cancel ID, or hold release ID"),
    }
}

pub(super) fn returned(
    app: App,
    delivery: &crate::interaction::Delivery,
    human: i64,
) -> Result<()> {
    // Core M4 (review r8): the return is written here only under a direct
    // admission of the requesting session (a handover's rest waits for it).
    // When it is owned by the other engine, being handed over, or has items
    // waiting, the result is an event of the cross-session obligation, with
    // the disposition this helper declared; the requester's owner of the
    // moment delivers it.
    let mut confirm = None;
    if app.shared.engine_flag.enabled()
        && let Some(call) = app
            .shared
            .store
            .engine_flag_request_of(&delivery.request_id, &delivery.id)?
    {
        let route = app.shared.engine_flag.try_direct(call.caller)?;
        if route != crate::engine_flag::Route::Journaled {
            confirm = Some(app.shared.engine_flag.confirm_on_drop(route));
        } else {
            // One event per logical result (the native result id), classified
            // once by the native rule; a result that rule returns nothing for
            // (a declaration that does not cover the helper) emits nothing.
            let Some((kind, result)) = app.shared.store.engine_flag_result_kind(&delivery.id)?
            else {
                return Ok(());
            };
            let obligation = call.obligation(delivery.target, &call.target_instruction);
            let event = answer_event(&call.id, kind, &result);
            let parts = json!([{"delivery": delivery.id, "text": delivery.body}]);
            // The ledger knows of a withdrawal here before the event exists
            // (review r10): the other engine never sees it open.
            let flag = &app.shared.engine_flag;
            let body = json!({"text": delivery.body, "parts": parts});
            let written = flag
                .register_obligation(&obligation)
                .and_then(|()| flag.reconcile_withdrawals(&app.shared.store))
                .and_then(|()| flag.emit_answer(&obligation, &event, kind, &body));
            if written.is_err() {
                flag.answers_missing();
            }
            return written;
        }
    }
    let Some(config) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    let config = app.shared.store.interaction_profile(config)?;
    let returned =
        app.shared
            .store
            .interaction_session_return_scoped(&delivery.id, human, &config)?;
    // Written: the requester's handover may proceed.
    drop(confirm);
    if returned.is_some() {
        // A visible Codex handoff may have queued its result notices.
        let _ = super::topic_publications::recover_handoffs(app.shared.clone());
    }
    if let Some(i) = returned {
        tokio::spawn(async move {
            let _ = super::routing::dispatch(&app, &i.id, human).await;
        });
    }
    Ok(())
}
