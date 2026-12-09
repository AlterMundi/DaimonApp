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
    enqueue(
        app,
        &record,
        selected.entry,
        selected.human,
        None,
        Some(selected.id),
        None,
        selected.epoch,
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
    epoch: String,
) -> Result<()> {
    let store = &app.shared.store;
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
            epoch,
        )
        .await
        .is_err()
        {
            tracing::warn!("A known-unsent Tribu delivery remains pending");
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
        epoch,
    )
    .await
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
