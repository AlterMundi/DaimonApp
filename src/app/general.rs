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
/// `None` leaves the text to the existing handlers (a Codex general keeps its
/// Codex goal RPC).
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
/// ordinary text and `/goal` go to its Claude route. `false` leaves the
/// message to the existing handlers.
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

/// Deliver one reserved return to a Claude-served general as an attributed
/// next-turn input. Errors leave the reservation known unsent for the caller.
pub(super) async fn deliver_claude(
    app: &App,
    selected: crate::store::ReturnDispatch,
) -> Result<()> {
    let store = &app.shared.store;
    if selected.attention_generation.is_some() {
        // Heartbeat attention waits for an idle general; it never queues
        // behind or interrupts the human's work.
        let session = store
            .get_session(selected.entry)?
            .context("General conversation session missing")?;
        anyhow::ensure!(
            idle_readiness(app, &session).await? == "idle",
            "Heartbeat waits for an idle general conversation"
        );
    }
    let body = super::foreground::attributed_packet(&selected);
    let (record, _) = store.general_delivery_capture(
        selected.human,
        selected.entry,
        selected.name,
        &selected.id,
        selected.attempts,
        crate::execution::Harness::Claude,
        &body,
    )?;
    // A delivery that is queued, being sent or settled is never queued again.
    anyhow::ensure!(
        store.general_delivery_queue(&record.id)?,
        "General delivery is not known unsent"
    );
    let worker = match app.worker_for(selected.entry).await {
        Ok(worker) => worker,
        Err(error) => {
            store.general_delivery_unsent(&record.id)?;
            return Err(error);
        }
    };
    if worker
        .sender
        .send(QueuedTurn {
            request: TurnRequest {
                session_key: selected.entry,
                from_user_id: selected.human,
                prompt: record.body.clone(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            },
            chat_kind: "conversation".into(),
            update_id: None,
            conversation_input: None,
            workflow_return: Some(selected.id),
            tribu_admission: None,
            goal: None,
            nexus: None,
            merge: None,
            stop_resume: None,
            interaction: None,
            admission_epoch: selected.epoch,
        })
        .is_err()
    {
        store.general_delivery_unsent(&record.id)?;
        anyhow::bail!("General conversation worker unavailable");
    }
    Ok(())
}
