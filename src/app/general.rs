//! The general conversation's harness-neutral integrator layer.
//!
//! Integrator duties (heartbeat attention with its mailbox offers, workflow,
//! routed and Live returns) are expressed as one delivery to the general
//! conversation's current native session. The sink depends on the harness
//! selected by `interaction.general_harness`:
//!
//! - Codex (default): a native tool output into the idle thread, or a steer
//!   into its running turn (`workflows::deliver`).
//! - Claude: one attributed next-turn input of the general's native session,
//!   queued behind the running turn and journaled in `general_deliveries`
//!   (`foreground::run_general_delivery`).
//!
//! Both keep the reservation's idempotency key and its no-replay rule: an
//! attempt that may have reached the native session is never sent again.
//! See docs/general-conversation-harness.md.
use super::*;

/// The Claude worker serving the general conversation, if it is selected.
pub(super) fn claude(
    shared: &AppShared,
    key: SessionKey,
) -> Option<&crate::interaction::ForegroundConfig> {
    shared.config.interaction.as_ref()?.general_claude(key)
}

/// Bounded native readiness of the general for model-free schedulers: the
/// same labels as Codex `bounded_idle_readiness`.
pub(super) async fn idle_readiness(
    app: &App,
    session: &crate::models::SessionRecord,
) -> Result<&'static str> {
    if claude(&app.shared, session.key).is_some() {
        let human = super::routing::profile(&app.shared)?.human_id;
        let busy = session.busy || app.shared.store.portable_turn_running(session.key, human)?;
        return Ok(if busy { "native_busy" } else { "idle" });
    }
    app.shared.codex.bounded_idle_readiness(session).await
}

/// A goal set command of a Claude-served general: the start of a native goal
/// loop, which keeps the general's native session busy until it ends. Status,
/// clear, pause and resume are short controls, not rounds.
pub(super) fn goal_set(text: &str) -> bool {
    crate::interaction::native_claude_goal(text)
        && !crate::interaction::native_claude_goal_control(text)
        && crate::interaction::ClaudeGoalClear::from_command(text).is_none()
        && !crate::interaction::claude_goal_resume(text)
}

/// The general's Claude route takes this conversation input as a native goal
/// command (as run_portable_turn decides): a paired text original, never a
/// transcript or an original with files.
fn native_goal_original(input: &crate::store::ConversationInput) -> bool {
    input.paired_actor && input.voice.is_none() && input.files.is_empty() && goal_set(&input.text)
}

/// Whether a queued turn is a goal round of the Claude-served general: a
/// human or session native goal set command. A goal round yields to every
/// integrator duty waiting behind it, so heartbeat and returns are served
/// between rounds instead of starving behind a long native goal.
pub(super) fn goal_round(shared: &AppShared, turn: &QueuedTurn) -> bool {
    let key = turn.request.session_key;
    if claude(shared, key).is_none() {
        return false;
    }
    if let Some(id) = turn.general_goal.as_deref() {
        return shared
            .store
            .general_delivery(id)
            .ok()
            .flatten()
            .is_some_and(|record| {
                record.kind == crate::store::GOAL_KIND && goal_set(&record.body)
            });
    }
    turn.conversation_input.as_deref().is_some_and(|id| {
        shared
            .store
            .conversation_input_read(turn.request.from_user_id, key, id)
            .is_ok_and(|input| input.portable.is_some() && native_goal_original(&input))
    })
}

/// An integrator duty queued for the general: a reserved return (heartbeat,
/// workflow, routed, Live), a Tribu original, a quota continuation or a
/// Gateway topic alert.
pub(super) fn duty(turn: &QueuedTurn) -> bool {
    turn.workflow_return.is_some()
        || turn.general_tribu.is_some()
        || turn.general_quota.is_some()
        || turn
            .general_goal
            .as_deref()
            .is_some_and(super::topic_failure_alerts::delivery)
}

/// Whether the Claude-served general is running a goal round now.
pub(super) fn goal_round_running(shared: &AppShared, key: SessionKey) -> bool {
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return false;
    };
    if claude(shared, key).is_none() {
        return false;
    }
    match shared.store.general_running_source(key, cfg.human_id) {
        Ok(Some(crate::store::GeneralRunningSource::Input(id))) => shared
            .store
            .conversation_input_read(cfg.human_id, key, &id)
            .is_ok_and(|input| native_goal_original(&input)),
        Ok(Some(crate::store::GeneralRunningSource::Delivery { kind, body })) => {
            kind == crate::store::GOAL_KIND && goal_set(&body)
        }
        _ => false,
    }
}

/// A paired human's Telegram `/goal` in a Claude-served general.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TelegramGoal {
    /// The exact native Claude goal command, taken as an ordinary original of
    /// the general's Claude route (set, status or clear).
    Forward(String),
    /// A form the general's Claude route cannot carry yet (pause, resume or an
    /// over-long condition). Nothing is submitted.
    Unsupported,
}

/// Classify a Telegram `/goal` command for a Claude-served general, as a
/// routed Claude topic does: the native command reaches Claude unchanged.
/// `None` leaves the text to the existing handlers: a Codex general keeps
/// the Codex goal RPC.
pub(super) fn telegram_goal(
    shared: &AppShared,
    key: SessionKey,
    text: &str,
) -> Option<TelegramGoal> {
    claude(shared, key)?;
    let (command, args) =
        crate::telegram::normalize_command(text, shared.bot_username().as_deref())?;
    if command != "/goal" {
        return None;
    }
    let native = if args.is_empty() {
        "/goal".to_owned()
    } else {
        format!("/goal {args}")
    };
    // Routed topics turn pause and resume into Gateway-held receipts around a
    // live clear; the general's route does not carry them, and Claude would
    // read either word as a new goal condition.
    let held = crate::interaction::ClaudeGoalClear::from_command(&native)
        == Some(crate::interaction::ClaudeGoalClear::Pause)
        || crate::interaction::claude_goal_resume(&native);
    Some(
        if held || !crate::interaction::native_claude_goal(&native) {
            TelegramGoal::Unsupported
        } else {
            TelegramGoal::Forward(native)
        },
    )
}

/// Take a paired human's direct Telegram text in a Claude-served general:
/// ordinary text and `/goal` go to its Claude route, once per update.
/// `false` leaves the message to the existing handlers.
pub(super) async fn take_telegram(
    app: &App,
    message: &crate::telegram::Message,
    human: i64,
    key: SessionKey,
    update: i64,
    text: &str,
) -> Result<bool> {
    match telegram_goal(&app.shared, key, text) {
        Some(TelegramGoal::Forward(goal)) => {
            // The human's own /goal overrides any goal a session set.
            if let Some(argument) = goal.strip_prefix("/goal ") {
                super::session_goal::record_human(
                    &app.shared,
                    key,
                    super::session_goal::human_action(argument),
                );
            }
            super::conversation_inputs::submit_general_telegram(app, human, update, &goal).await?;
        }
        Some(TelegramGoal::Unsupported) => {
            app.send_plain_status(
                message.chat.id,
                message.message_thread_id,
                TELEGRAM_GOAL_UNSUPPORTED,
            )
            .await?;
        }
        None if !text.trim_start().starts_with('/') => {
            super::conversation_inputs::submit_general_telegram(app, human, update, text).await?;
        }
        None => return Ok(false),
    }
    Ok(true)
}

pub(super) const TELEGRAM_GOAL_UNSUPPORTED: &str = "Pause and resume aren't available in this conversation yet, and a goal condition is limited to 4000 characters. Use /goal to see the goal, /goal <condition> to set it, or /goal clear to end it.";

/// Goal sets of the general per window before the repetition guard refuses a
/// further re-arm (the repetition guard's velocity defaults).
pub(super) const GOAL_SET_VELOCITY: i64 = 5;
pub(super) const GOAL_SET_WINDOW_SECONDS: i64 = 600;

/// A goal condition compared for re-arms: case and whitespace ignored.
pub(super) fn goal_condition_key(command: &str) -> String {
    command
        .strip_prefix("/goal")
        .unwrap_or(command)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The repetition guard of a session's goal set on the Claude-served
/// general, never a permission gate. `Some` answers the call without a new
/// round:
/// - dedupe: the same condition is the goal already active (the last goal
///   change was this session's set of it, or the running goal round carries
///   it) and returns that receipt;
/// - velocity: more than GOAL_SET_VELOCITY session sets in the window trip
///   the guard with a structured receipt and one visible notice per window.
///
/// This is the hook point the topic repetition breaker (open PR #1421) can
/// feed and consult; it adds no breaker of its own.
pub(super) async fn goal_rearm_guard(
    app: &App,
    human: i64,
    entry: SessionKey,
    command: &str,
) -> Result<Option<serde_json::Value>> {
    let store = &app.shared.store;
    let wanted = goal_condition_key(command);
    if let Ok(Some(crate::store::GeneralRunningSource::Input(id))) =
        store.general_running_source(entry, human)
        && let Ok(input) = store.conversation_input_read(human, entry, &id)
        && native_goal_original(&input)
        && goal_condition_key(&input.text) == wanted
    {
        return Ok(Some(
            serde_json::json!({"kind":"goal","harness":"claude","target":entry,
            "action":"set","admitted":true,"new_admission":false,"deduplicated":true,
            "active_round":id,"note":"This goal is already the running goal round; nothing was queued."}),
        ));
    }
    let last_session_set = super::session_goal::last_change(&app.shared, entry)
        .is_some_and(|value| value["by"] == "session" && value["action"] == "set");
    if last_session_set
        && let Some(record) = store.general_goal_latest(human, entry)?
        && goal_set(&record.body)
        && goal_condition_key(&record.body) == wanted
    {
        return Ok(Some(
            serde_json::json!({"kind":"goal","harness":"claude","target":entry,
            "action":"set","admitted":true,"new_admission":false,"deduplicated":true,
            "delivery":record.id,"phase":record.phase,
            "note":"This goal is already set; nothing was queued."}),
        ));
    }
    let since =
        (chrono::Utc::now() - chrono::Duration::seconds(GOAL_SET_WINDOW_SECONDS)).to_rfc3339();
    let recent = store.general_goal_sets_since(human, entry, &since)?;
    if recent < GOAL_SET_VELOCITY {
        return Ok(None);
    }
    let notice_key = format!("goal_rearm_guard:{}:{}", entry.chat_id, entry.thread_id);
    let last = store.bot_state_value(&notice_key)?;
    let noticed = (last.as_ref()).is_some_and(|at| at.as_str() >= since.as_str());
    if !noticed {
        let mark = || store.save_bot_state(&notice_key, &chrono::Utc::now().to_rfc3339());
        // In the app it is said first, and is one with the mark that it follows:
        // cut between both, it is said again as the same one.
        let in_app = !app.shared.config.telegram.enabled;
        if !in_app {
            mark()?;
        }
        let told = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            super::new_core::say_where_they_are(
                app,
                entry,
                &format!("goal-rearm-{}", last.as_deref().unwrap_or("first")),
                "I held back a goal re-arm: the goal was set again too many times in a few minutes with no change. Your messages get through as usual.",
            ),
        )
        .await;
        if in_app && matches!(told, Ok(Ok(()))) {
            mark()?;
        }
    }
    Ok(Some(
        serde_json::json!({"kind":"goal_rejected","admitted":false,"harness":"claude",
        "target":entry,"action":"set","guard":"repetition","rule":"velocity",
        "recent_sets":recent,"limit":GOAL_SET_VELOCITY,"window_seconds":GOAL_SET_WINDOW_SECONDS,
        "reason":"The goal was re-armed too many times in this window; nothing was queued. Clear it, or set it again later."}),
    ))
}

/// A native goal command of a Claude-served general from one of its own
/// sessions (session_goal): one attributed delivery of the general's native
/// session, keyed by its anchored request (the same request is the same
/// delivery, never a second turn). It runs at the general's next turn
/// boundary as Claude's native goal command, attributed to the session.
pub(super) async fn deliver_goal(
    app: &App,
    human: i64,
    entry: SessionKey,
    source: &str,
    command: &str,
) -> Result<(crate::store::GeneralDeliveryRecord, bool)> {
    anyhow::ensure!(
        claude(&app.shared, entry).is_some() && crate::interaction::native_claude_goal(command),
        "The general conversation's goal is not served by Claude"
    );
    let store = &app.shared.store;
    let (record, fresh) = store.general_delivery_capture(
        human,
        entry,
        crate::store::GOAL_KIND,
        source,
        1,
        crate::execution::Harness::Claude,
        command,
    )?;
    if fresh {
        let epoch = store.stop_admission_epoch(entry)?;
        enqueue(
            app,
            &record,
            entry,
            human,
            None,
            None,
            None,
            Some(record.id.clone()),
            epoch,
        )
        .await?;
    }
    Ok((record, fresh))
}

/// A session_request result returned to a Claude-served general: one
/// attributed next-turn input of the general's native session, carried by the
/// delivery journal and keyed by the return instruction (the same return is
/// the same delivery). The instruction's execution binding is the general's
/// retained Codex anchor, which never runs a turn for a Claude-served general.
/// A known-unsent delivery is queued again at most three times; one that may
/// have reached the native session is never resent.
pub(super) async fn deliver_session_return(
    app: &App,
    instruction: &crate::interaction::Instruction,
) -> Result<()> {
    anyhow::ensure!(
        claude(&app.shared, instruction.target).is_some(),
        "The general conversation is not served by Claude"
    );
    let store = &app.shared.store;
    let header = format!(
        "[Gateway session return · {}]\nAttribution: a session of this being answered a request this general conversation made. \
It is session-authored context returned to this conversation, not human speech.\n\n",
        instruction.id,
    );
    let limit = crate::store::MAX_GENERAL_DELIVERY_BYTES;
    let body = if header.len() + instruction.text.len() <= limit {
        format!("{header}{}", instruction.text)
    } else {
        // Cut on a character boundary; the canonical result stays readable.
        let note = "\n\n[Shortened to fit one delivery. Read the complete canonical result with session_receive for the local request named above.]";
        let room = limit.saturating_sub(header.len() + note.len());
        let end = instruction
            .text
            .char_indices()
            .map(|(index, ch)| index + ch.len_utf8())
            .take_while(|end| *end <= room)
            .last()
            .unwrap_or(0);
        format!("{header}{}{note}", &instruction.text[..end])
    };
    let (record, _) = store.general_delivery_capture(
        instruction.human_id,
        instruction.target,
        crate::store::SESSION_RETURN_KIND,
        &instruction.id,
        1,
        crate::execution::Harness::Claude,
        &body,
    )?;
    if !store.general_delivery_requeue_allowed(&record.id)? {
        return Ok(());
    }
    let epoch = match instruction.admission_epoch.clone() {
        Some(epoch) => epoch,
        None => store.stop_admission_epoch(instruction.target)?,
    };
    enqueue(
        app,
        &record,
        instruction.target,
        instruction.human_id,
        None,
        None,
        None,
        Some(record.id.clone()),
        epoch,
    )
    .await
}

/// Owner diagnostics: the selected harness and the general's retained
/// Claude deliveries (receipts only, no content).
pub(super) fn owner_status(app: &App, human: i64) -> Result<serde_json::Value> {
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "General conversation owner mismatch");
    Ok(serde_json::json!({
        "schema": "telecodex.general-deliveries/v1",
        "harness": cfg.general_harness().name(),
        "served_by_claude": claude(&app.shared, cfg.entry()).is_some(),
        "binding": match app.shared.store.get_session(cfg.entry())?.and_then(|s| s.codex_thread_id) {
            Some(native) if native.starts_with(crate::store::GENERAL_ANCHOR_PREFIX) => "fresh_anchor",
            Some(_) => "retained_codex_thread",
            None => "none",
        },
        "deliveries": app.shared.store.general_deliveries(human, cfg.entry(), 64)?,
    }))
}

/// Enter one retained return into the general's running Claude turn, as
/// Codex steers its general. False keeps the queued behavior (no running turn
/// offered steering, or the return could not be linked to it). The worker's
/// receipt accepts it; a proven unsent attempt keeps the reservation's bounded
/// retry; anything else is uncertain and never replayed.
fn steer_delivery(
    app: &App,
    selected: &crate::store::ReturnDispatch,
    record: &crate::store::GeneralDeliveryRecord,
) -> Result<bool> {
    let store = &app.shared.store;
    let Some(active) = app
        .shared
        .general_steer
        .lock()
        .expect("general steer mutex poisoned")
        .clone()
    else {
        return Ok(false);
    };
    let local = active.turn_id;
    if !store.general_delivery_steer_begin(&record.id, local)? {
        return Ok(false);
    }
    if store.workflow_native_link(&selected.id, local).is_err() {
        // Nothing was submitted: the delivery takes its own turn instead.
        store.general_delivery_steer_settle(&record.id, local, true)?;
        return Ok(false);
    }
    if let Err(error) = store.workflow_native_submitting(&selected.id) {
        store.general_delivery_steer_settle(&record.id, local, true)?;
        return Err(error);
    }
    let (send, receive) = oneshot::channel();
    let shared = app.shared.clone();
    let (delivery, source) = (record.id.clone(), selected.id.clone());
    let packet = crate::codex::CodexSteerRequest {
        tool_output: None,
        observation: None,
        images: vec![],
        text: record.body.clone(),
        client_message_id: Some(format!(
            "{}{}",
            super::foreground::GENERAL_RETURN_STEER,
            record.input_id
        )),
        goal: None,
        admission_check: Some(crate::codex::SteerInputAdmission::Sync(Arc::new(
            move || {
                shared.store.workflow_native_validate(&source)?;
                shared
                    .store
                    .general_delivery_steer_validate(&delivery, local)
            },
        ))),
        response: send,
    };
    let (id, attempt, delivery) = (selected.id.clone(), selected.attempts, record.id.clone());
    let entry = selected.entry;
    if active.sender.send(packet).is_err() {
        store.general_delivery_steer_settle(&delivery, local, true)?;
        store.workflow_native_outcome_attempt(&id, attempt, "retained_unsent", None)?;
        return Ok(true);
    }
    let shared = app.shared.clone();
    tokio::spawn(async move {
        let (phase, native) = delivery_steer_phase(receive.await);
        if phase != "accepted"
            && let Err(error) = shared.store.general_delivery_steer_settle(
                &delivery,
                local,
                phase == "retained_unsent",
            )
        {
            tracing::warn!(%error, "General delivery steer outcome unavailable");
        }
        if let Err(error) =
            shared
                .store
                .workflow_native_outcome_attempt(&id, attempt, phase, native.as_deref())
        {
            tracing::warn!(%error, "General delivery steer receipt unavailable");
        }
        super::topic_publications::wake(shared, entry);
    });
    Ok(true)
}

/// The journal phase of a delivery steer from the worker's answer. A refusal
/// the worker proves unsent (a rejection, or a turn that requires a fresh
/// execution) keeps the reservation's bounded retry, as a human steer is
/// requeued; anything else may have reached the session and is uncertain.
pub(super) fn delivery_steer_phase(
    answer: Result<crate::codex::CodexSteerResponse, oneshot::error::RecvError>,
) -> (&'static str, Option<String>) {
    match answer {
        Ok(Ok(Some(native))) => ("accepted", Some(native)),
        Ok(Err(error)) if super::conversation_inputs::steer_proven_unsent(&error) => {
            ("retained_unsent", None)
        }
        _ => ("uncertain", None),
    }
}

/// The attributed packet of one return. A heartbeat return also carries the
/// configured owner-action hints, compacted or left out when the bounded
/// delivery would not hold them.
fn heartbeat_packet(
    selected: &crate::store::ReturnDispatch,
    config: &crate::interaction::InteractionConfig,
) -> String {
    let mut body = super::foreground::attributed_packet(selected);
    if !selected.id.starts_with("heartbeat:") {
        return body;
    }
    let limit = crate::store::MAX_GENERAL_DELIVERY_BYTES;
    for hints in [
        super::private_projection::heartbeat_hints(config),
        super::private_projection::compact_heartbeat_hints(config),
    ] {
        if body.len() + hints.len() <= limit {
            body.push_str(&hints);
            break;
        }
    }
    body
}

/// Deliver one reserved return to a Claude-served general as an attributed
/// next-turn input. Errors leave the reservation known unsent for the caller.
pub(super) async fn deliver_claude(
    app: &App,
    selected: crate::store::ReturnDispatch,
    heartbeat_fence: Option<super::heartbeat::fence::Epoch>,
) -> Result<()> {
    let store = &app.shared.store;
    if selected.attention_generation.is_some() {
        // Heartbeat attention waits for an idle general; it never queues
        // behind or interrupts the human's work. A goal round is long native
        // work, so the heartbeat queues behind it and is served before the
        // next round (see goal_round).
        let session = store
            .get_session(selected.entry)?
            .context("General conversation session missing")?;
        anyhow::ensure!(
            idle_readiness(app, &session).await? == "idle"
                || goal_round_running(&app.shared, selected.entry),
            "Heartbeat waits for an idle general conversation"
        );
    }
    // A retained delivery keeps its exact content; a new one carries the same
    // fixed owner-action hints a Codex-served general gets for a heartbeat.
    let retained = store.general_delivery(&crate::store::general_delivery_id(
        selected.name,
        &selected.id,
        selected.attempts,
    ))?;
    let body = match retained {
        Some(record) => record.body,
        None => heartbeat_packet(&selected, &super::routing::profile(&app.shared)?),
    };
    let (record, _) = store.general_delivery_capture(
        selected.human,
        selected.entry,
        selected.name,
        &selected.id,
        selected.attempts,
        crate::execution::Harness::Claude,
        &body,
    )?;
    // A non-heartbeat return enters a running turn that offered steering.
    if selected.attention_generation.is_none() && steer_delivery(app, &selected, &record)? {
        return Ok(());
    }
    enqueue_fenced(
        app,
        &record,
        selected.entry,
        selected.human,
        Some(selected.id),
        selected.epoch,
        heartbeat_fence,
    )
    .await
}

/// [`enqueue`] of a native return, carrying a heartbeat pass's fence to the
/// worker (#1823 review).
async fn enqueue_fenced(
    app: &App,
    record: &crate::store::GeneralDeliveryRecord,
    entry: SessionKey,
    human: i64,
    workflow_return: Option<String>,
    epoch: String,
    heartbeat_fence: Option<super::heartbeat::fence::Epoch>,
) -> Result<()> {
    enqueue_inner(
        app,
        record,
        entry,
        human,
        (None, workflow_return, None, None),
        epoch,
        heartbeat_fence,
    )
    .await
}

/// Queue one retained delivery on the general's worker. A delivery that is
/// queued, being sent or settled is never queued again.
#[allow(clippy::too_many_arguments)]
async fn enqueue(
    app: &App,
    record: &crate::store::GeneralDeliveryRecord,
    entry: SessionKey,
    human: i64,
    general_tribu: Option<String>,
    workflow_return: Option<String>,
    general_quota: Option<i64>,
    general_goal: Option<String>,
    epoch: String,
) -> Result<()> {
    enqueue_inner(
        app,
        record,
        entry,
        human,
        (general_tribu, workflow_return, general_quota, general_goal),
        epoch,
        None,
    )
    .await
}

async fn enqueue_inner(
    app: &App,
    record: &crate::store::GeneralDeliveryRecord,
    entry: SessionKey,
    human: i64,
    (general_tribu, workflow_return, general_quota, general_goal): (
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
    ),
    epoch: String,
    heartbeat_fence: Option<super::heartbeat::fence::Epoch>,
) -> Result<()> {
    let store = &app.shared.store;
    anyhow::ensure!(
        !app.shared.engine_flag.old_engine_off(),
        "The old engine is switched off: the general's delivery stays retained"
    );
    anyhow::ensure!(
        store.general_delivery_queue(&record.id)?,
        "General delivery is not known unsent"
    );
    let worker = match app.worker_for(entry).await {
        Ok(worker) => worker,
        Err(error) => {
            store.general_delivery_unsent(&record.id)?;
            return Err(error);
        }
    };
    if worker
        .sender
        .send(QueuedTurn {
            flag_return: None,
            heartbeat_fence,
            request: TurnRequest {
                session_key: entry,
                from_user_id: human,
                prompt: record.body.clone(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            },
            chat_kind: "conversation".into(),
            update_id: None,
            conversation_input: None,
            workflow_return,
            tribu_admission: None,
            general_tribu,
            general_quota,
            general_goal,
            goal: None,
            nexus: None,
            merge: None,
            stop_resume: None,
            interaction: None,
            admission_epoch: epoch,
        })
        .is_err()
    {
        store.general_delivery_unsent(&record.id)?;
        anyhow::bail!("General conversation worker unavailable");
    }
    Ok(())
}

/// A Tribu original of a Claude-served general: one attributed delivery of
/// its public request (never a human original, without host access), keyed by
/// its conversation input and carried by the same journal as returns.
pub(super) async fn deliver_tribu(
    app: &App,
    input: &crate::store::ConversationInput,
) -> Result<()> {
    let source = input
        .tribu_source
        .as_ref()
        .context("Tribu source missing")?;
    let body = super::foreground::tribu_packet(&input.id, &source.record)?;
    let store = &app.shared.store;
    let (record, _) = store.general_tribu_capture(input.human, input.entry, &input.id, &body)?;
    if record.phase != "retained" {
        return Ok(());
    }
    let epoch = store.stop_admission_epoch(input.entry)?;
    enqueue(
        app,
        &record,
        input.entry,
        input.human,
        Some(input.id.clone()),
        None,
        None,
        None,
        epoch,
    )
    .await
}

/// Queue again the general's known-unsent Tribu deliveries (bounded; never
/// past an unsettled uncertain delivery). Nothing that may have been sent is
/// touched.
pub(super) async fn recover_tribu(app: &App) -> Result<()> {
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    if claude(&app.shared, cfg.entry()).is_none() || app.shared.shutdown.is_cancelled() {
        return Ok(());
    }
    let store = &app.shared.store;
    for id in store.general_tribu_recoverable(cfg.human_id, cfg.entry())? {
        let Some(record) = store.general_delivery(&id)? else {
            continue;
        };
        let epoch = store.stop_admission_epoch(cfg.entry())?;
        if enqueue(
            app,
            &record,
            cfg.entry(),
            cfg.human_id,
            Some(record.source.clone()),
            None,
            None,
            None,
            epoch,
        )
        .await
        .is_err()
        {
            tracing::warn!("A known-unsent Tribu delivery remains pending");
        }
    }
    // A session's goal command lost before it ran is requeued once.
    for id in store.general_goal_recoverable(cfg.human_id, cfg.entry())? {
        let Some(record) = store.general_delivery(&id)? else {
            continue;
        };
        let epoch = store.stop_admission_epoch(cfg.entry())?;
        if enqueue(
            app,
            &record,
            cfg.entry(),
            cfg.human_id,
            None,
            None,
            None,
            Some(record.id.clone()),
            epoch,
        )
        .await
        .is_err()
        {
            tracing::warn!("A known-unsent goal delivery remains pending");
        }
    }
    Ok(())
}

/// A Codex usage-limit refusal of the general, continued once on Claude
/// while Claude serves the general: one attributed delivery of the retained
/// original (never a human original), keyed by the refused local turn. A
/// known-unsent delivery is queued again (at most three times); one that may
/// have reached the native session is never resent.
pub(super) async fn deliver_quota(
    app: &App,
    refusal: &crate::store::GeneralQuotaRefusal,
    entry: SessionKey,
) -> Result<()> {
    let store = &app.shared.store;
    let body = super::foreground::quota_packet(refusal);
    let (record, _) = store.general_delivery_capture(
        refusal.human,
        entry,
        crate::store::QUOTA_KIND,
        &refusal.local_turn.to_string(),
        1,
        crate::execution::Harness::Claude,
        &body,
    )?;
    if !store.general_delivery_requeue_allowed(&record.id)? {
        return Ok(());
    }
    let epoch = store.stop_admission_epoch(entry)?;
    enqueue(
        app,
        &record,
        entry,
        refusal.human,
        None,
        None,
        Some(refusal.local_turn),
        None,
        epoch,
    )
    .await
}

/// A Gateway alert for the daimon (topic_failure_alerts): one attributed
/// delivery of the general's native session per (kind, source), queued behind
/// its running turn. A known-unsent delivery is queued again at most three
/// times; one that may have reached the native session is never resent.
/// Returns true once the delivery is settled and needs no further attempt.
pub(super) async fn deliver_alert(
    app: &App,
    human: i64,
    entry: SessionKey,
    kind: &str,
    source: &str,
    body: &str,
) -> Result<bool> {
    // Core M4: alert producers resolve the owning engine; a journaled alert
    // stays pending here and is retried.
    let route = app.shared.engine_flag.admit(
        entry,
        crate::engine_flag::EntryPoint::Alert,
        crate::engine_flag::IngressKind::Return,
        &format!("alert:{kind}:{source}"),
        || serde_json::json!({ "kind": kind, "source": source, "text": body }),
    )?;
    if route == crate::engine_flag::Route::Journaled {
        return Ok(false);
    }
    let _confirm = app.shared.engine_flag.confirm_on_drop(route);
    let store = &app.shared.store;
    let (record, _) = store.general_delivery_capture(
        human,
        entry,
        kind,
        source,
        1,
        crate::execution::Harness::Claude,
        body,
    )?;
    if store.general_delivery_requeue_allowed(&record.id)? {
        let epoch = store.stop_admission_epoch(entry)?;
        enqueue(
            app,
            &record,
            entry,
            human,
            None,
            None,
            None,
            Some(record.id.clone()),
            epoch,
        )
        .await?;
        return Ok(false);
    }
    let phase = store
        .general_delivery(&record.id)?
        .map(|record| record.phase)
        .unwrap_or_default();
    Ok(!matches!(
        phase.as_str(),
        "queued" | "sending" | "steering" | "accepted"
    ))
}

/// Owner control: settle an uncertain delivery with the evidence observed.
/// `general settle-uncertain DELIVERY_ID EVIDENCE`. Nothing is resent.
pub(super) fn settle(app: &App, human: i64, args: &str) -> Result<serde_json::Value> {
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "General conversation owner mismatch");
    let (id, evidence) = args
        .split_once(' ')
        .context("Expected general settle-uncertain DELIVERY_ID EVIDENCE")?;
    app.shared
        .store
        .general_delivery_settle(human, cfg.entry(), id, evidence)
}

#[cfg(all(test, target_os = "linux"))]
mod heartbeat_packet_tests {
    use super::*;
    use serde_json::json;

    fn config() -> crate::interaction::InteractionConfig {
        serde_json::from_value(json!({"human_id":100,"chat_id":100,"topic_id":1,
            "targets":[{"name":"Configured","topic_id":9}],
            "private_projection":{"task_id":"bitacora-intake","command":["/bin/true"],
                "working_directory":"/desk","snapshot":"/reports/source-snapshot.json",
                "reconciliation":"/reports/cursor.json",
                "reconciliation_return_pointer":"/latest_check/heartbeat_return",
                "reconciliation_partial_pointer":"/latest_check/partial","timeout_seconds":20}}))
        .unwrap()
    }

    fn dispatch(id: &str, output: String) -> crate::store::ReturnDispatch {
        crate::store::ReturnDispatch {
            name: "heartbeat_attention",
            id: id.into(),
            attempts: 1,
            human: 100,
            entry: SessionKey::new(100, Some(1)),
            native: "native".into(),
            epoch: "epoch".into(),
            output,
            attention_generation: Some(1),
        }
    }

    #[test]
    fn a_claude_heartbeat_carries_the_configured_projection_route_and_files() {
        let config = config();
        let packet = heartbeat_packet(&dispatch("heartbeat:100:1:batch", "{}".into()), &config);
        assert!(
            packet.starts_with(&super::super::foreground::attributed_packet(&dispatch(
                "heartbeat:100:1:batch",
                "{}".into()
            )))
        );
        assert!(packet.ends_with(&super::super::private_projection::heartbeat_hints(&config)));
        for expected in [
            "bitacora-intake",
            "interaction_controller/private_projection",
            "/reports/source-snapshot.json",
            "/reports/cursor.json",
        ] {
            assert!(packet.contains(expected), "{expected}");
        }

        // Other returns are unchanged.
        let routed = dispatch("workflow:100:1:step", "{}".into());
        assert_eq!(
            heartbeat_packet(&routed, &config),
            super::super::foreground::attributed_packet(&routed)
        );

        // A large batch keeps the bounded delivery valid: compact hints still
        // name the task and its files; with no room, none are added.
        let large = dispatch(
            "heartbeat:100:1:large",
            "x".repeat(crate::store::MAX_GENERAL_DELIVERY_BYTES - 1200),
        );
        let packet = heartbeat_packet(&large, &config);
        assert!(packet.len() <= crate::store::MAX_GENERAL_DELIVERY_BYTES);
        assert!(packet.contains("/reports/cursor.json"));
        let full = dispatch(
            "heartbeat:100:1:full",
            "x".repeat(crate::store::MAX_GENERAL_DELIVERY_BYTES - 400),
        );
        assert_eq!(
            heartbeat_packet(&full, &config),
            super::super::foreground::attributed_packet(&full)
        );
    }
}
