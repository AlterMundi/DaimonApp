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
        let (phase, native) = match receive.await {
            Ok(Ok(Some(native))) => ("accepted", Some(native)),
            Ok(Err(crate::codex::CodexSteerError::Rejected(_))) => ("retained_unsent", None),
            _ => ("uncertain", None),
        };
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
    // A non-heartbeat return enters a running turn that offered steering.
    if selected.attention_generation.is_none() && steer_delivery(app, &selected, &record)? {
        return Ok(());
    }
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
