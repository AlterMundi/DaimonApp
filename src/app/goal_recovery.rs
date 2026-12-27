//! Shared model-free recovery. Its lifecycle belongs to the backend, not a UI.
use super::*;
use serde_json::{Value, json};

pub(super) async fn run(app: App) {
    let settings = app.shared.config.goal_recovery.clone();
    let codex_enabled = settings.enabled && app.shared.config.codex.shared_app_server;
    let claude_enabled = app
        .shared
        .config
        .interaction
        .as_ref()
        .is_some_and(|cfg| cfg.claude_quota_resume_enabled());
    let muse_enabled = app.shared.config.interaction.as_ref().is_some_and(|cfg| {
        cfg.provider_quota_resume_enabled(crate::interaction::ForegroundEngine::Muse)
    });
    let agy_enabled = app.shared.config.interaction.as_ref().is_some_and(|cfg| {
        cfg.provider_quota_resume_enabled(crate::interaction::ForegroundEngine::Antigravity)
    });
    let session_holds = app
        .shared
        .config
        .interaction
        .as_ref()
        .map(|cfg| cfg.human_id);
    if !codex_enabled && !claude_enabled && !muse_enabled && !agy_enabled && session_holds.is_none()
    {
        return;
    }
    let mut unopened = None;
    let mut hold_capacity = super::session_requests::HoldCapacityCache::default();
    let mut muse_capacity = super::execution_status::WorkerCapacityCache::default();
    let mut agy_capacity = super::execution_status::WorkerCapacityCache::default();
    let mut interval = tokio::time::interval(Duration::from_secs(settings.interval_seconds));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let held_deadline = session_holds.and_then(|human| {
            super::session_requests::next_hold_deadline(&app.shared.store, human)
                .ok()
                .flatten()
        });
        let held_wakeup = async {
            if let Some(at) = held_deadline {
                let delay = (at - Utc::now()).to_std().unwrap_or_default();
                tokio::time::sleep(delay).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let identity_fault = async {
            match &app.shared.config.identity_prompt {
                Some(identity) => identity.fault_changed().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _=app.shared.shutdown.cancelled()=>return,
            _=app.shared.goal_recovery_wakeup.notified()=>{},
            _=identity_fault=>{},
            _=interval.tick()=>{},
            _=held_wakeup=>{},
        }
        if let Some(human) = session_holds
            && super::session_requests::run_due_holds(
                &app,
                human,
                settings.batch_size,
                &mut hold_capacity,
            )
            .await
            .is_err()
        {
            tracing::warn!("Local holds remain pending");
        }
        // Switched off, nothing here continues by itself: it stays pending.
        let off = app.shared.engine_flag.old_engine_off();
        if !off && super::goals::dispatch_gateway_goals(&app).await.is_err() {
            tracing::warn!("Gateway goal continuations remain pending");
        }
        if !off && super::rollout_continuation::run_due(&app).await.is_err() {
            tracing::warn!("Rollout continuations remain pending; no original replayed");
        }
        if !off && claude_enabled && recover_claude_quota(&app).await.is_err() {
            tracing::warn!("Claude quota continuation remains pending");
        }
        if !off
            && muse_enabled
            && recover_portable_quota(
                &app,
                crate::interaction::ForegroundEngine::Muse,
                &mut muse_capacity,
            )
            .await
            .is_err()
        {
            tracing::warn!("Muse quota continuation remains pending; no original replayed");
        }
        if !off
            && agy_enabled
            && recover_portable_quota(
                &app,
                crate::interaction::ForegroundEngine::Antigravity,
                &mut agy_capacity,
            )
            .await
            .is_err()
        {
            tracing::warn!("Antigravity quota continuation remains pending; no original replayed");
        }
        if !off && codex_enabled && tick(&app, settings.batch_size).await.is_err() {
            tracing::warn!(
                "Shared goal recovery observation remains pending; no uncertain work replayed"
            );
        }
        // Topics that keep repeating the same reply: stop their loops once.
        super::repetition_guard::run_pending(&app).await;
        if let Some(human) = session_holds {
            // An invalid standing identity is loud (#1602).
            if super::identity_alerts::run(&app, human, settings.alerts.as_ref())
                .await
                .is_err()
            {
                tracing::warn!("Standing identity alerts remain pending");
            }
            // Repeatedly failing topics raise one incident and tell the human once.
            tell_failing_topics(&app, human, settings.alerts.as_ref());
            // With the old engine off: nobody opens the topics that wait.
            if super::unopened::run(&app, human, settings.alerts.as_ref(), &mut unopened)
                .await
                .is_err()
            {
                tracing::warn!("What waits with nobody to open it is not told yet");
            }
            // The daimon itself is told in its general conversation.
            if super::topic_failure_alerts::run(&app, human).await.is_err() {
                tracing::warn!("Topic failure alerts to the general remain pending");
            }
        }
        let mailbox_alerts = app
            .shared
            .config
            .interaction
            .as_ref()
            .is_some_and(|cfg| cfg.mailbox_observation());
        if (codex_enabled || mailbox_alerts || session_holds.is_some())
            && let Some(settings) = &settings.alerts
            && publish_alerts(&app, settings, codex_enabled).await.is_err()
        {
            tracing::warn!(
                "Goal recovery Alerts acceptance unavailable; immutable projection retained"
            );
        }
    }
}

/// The failure notices and all-clears of the human's topics, in the configured
/// language, each in its own thread.
pub(super) fn tell_failing_topics(
    app: &App,
    human: i64,
    alerts: Option<&crate::config::GoalRecoveryAlerts>,
) {
    let shared = &app.shared;
    let voice = crate::store::NoticeVoice {
        spanish: matches!(
            shared.config.telegram.human_request_language,
            crate::config::HumanRequestLanguage::Es
        ),
        general: shared.config.interaction.as_ref().map(|cfg| cfg.entry()),
        general_quota_resumes: shared.config.interaction.as_ref().is_some_and(|cfg| {
            cfg.claude_quota_resume_enabled() && cfg.claude_quota_resume_topics.all
        }),
        general_projected: shared
            .config
            .interaction
            .as_ref()
            .is_some_and(|cfg| super::topic_publications::enabled(shared, cfg.entry(), human)),
    };
    let now = Utc::now().timestamp();
    match shared
        .store
        .turn_failure_guard_prepare(human, alerts, now, &voice)
    {
        Ok(noticed) => {
            for key in noticed {
                super::topic_publications::wake(shared.clone(), key);
            }
        }
        Err(_) => tracing::warn!("Topic turn-failure observation remains pending"),
    }
}

async fn publish_alerts(
    app: &App,
    settings: &crate::config::GoalRecoveryAlerts,
    goals: bool,
) -> Result<()> {
    if goals {
        app.shared.store.goal_recovery_alerts_prepare(settings)?;
    }
    // Mail that stays untaken shares the same Alerts adapter and outbox.
    if let Some(cfg) = app.shared.config.interaction.as_ref()
        && cfg.mailbox_observation()
        && cfg.human_id == settings.human_id
    {
        app.shared.store.mailbox_alerts_prepare(
            settings,
            cfg.human_id,
            cfg.entry(),
            Utc::now().timestamp_millis(),
        )?;
    }
    // A Messaging lane that reads a moved inbox or stops offering retained
    // mail raises one incident through the same outbox.
    if let Some(cfg) = app.shared.config.interaction.as_ref()
        && cfg.human_id == settings.human_id
    {
        app.shared.store.heartbeat_lane_alerts_prepare(
            settings,
            cfg.human_id,
            cfg.entry(),
            super::heartbeat::mailbox_source(cfg).as_ref(),
            Utc::now().timestamp_millis(),
        )?;
    }
    // One projection the service refuses does not hold the ones behind it.
    let until = tokio::time::Instant::now() + Duration::from_secs(32);
    let mut accepted = 0;
    let mut refused = Ok(());
    for payload in app.shared.store.goal_recovery_alerts_due(settings)? {
        if app.shared.shutdown.is_cancelled() {
            return Ok(());
        }
        if accepted == 4 || tokio::time::Instant::now() >= until {
            break;
        }
        match publish_alert(app, settings, &payload).await {
            Ok(()) => accepted += 1,
            Err(error) => {
                tracing::warn!(
                    incident = payload["incident_id"].as_str(),
                    problem_code = payload["problem_code"].as_str(),
                    "Alert not accepted: {error:#}"
                );
                refused = Err(error);
            }
        }
    }
    refused
}

async fn publish_alert(
    app: &App,
    settings: &crate::config::GoalRecoveryAlerts,
    payload: &serde_json::Value,
) -> Result<()> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let input = serde_json::to_vec(payload)?;
    anyhow::ensure!(input.len() <= 16384, "Safe alert projection exceeded bound");
    let mut child = tokio::process::Command::new(&settings.command[0])
        .args(&settings.command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .context("Alert adapter input unavailable")?;
    let stdout = child
        .stdout
        .take()
        .context("Alert adapter output unavailable")?;
    let observed: Result<serde_json::Value> = tokio::time::timeout(Duration::from_secs(8), async {
        stdin.write_all(&input).await?;
        drop(stdin);
        let mut raw = Vec::new();
        stdout.take(32769).read_to_end(&mut raw).await?;
        anyhow::ensure!(raw.len() <= 32768, "Alert adapter response exceeded bound");
        anyhow::ensure!(
            child.wait().await?.success(),
            "Alert adapter acceptance unavailable"
        );
        Ok(serde_json::from_slice(&raw)?)
    })
    .await
    .context("Alert adapter deadline exceeded")?;
    // One deadline includes stdin, response and process exit. Upserts may replay exact content;
    // native goal writes and Telegram delivery claims never use this path.
    app.shared
        .store
        .goal_recovery_alert_accepted(payload, &observed?)
}

async fn tick(app: &App, batch: usize) -> Result<()> {
    for job in app.shared.store.goal_retries_due(batch)? {
        if app.shared.shutdown.is_cancelled() {
            return Ok(());
        }
        if super::silence::automatic_held(&app.shared, job.target) {
            // Native goal boundary: no new automatic round while the topic's
            // circuit is open. The job keeps its no-replay fence.
            continue;
        }
        if let Err(_error) = recover(app, &job).await {
            // One target's unresolved control must not starve unrelated jobs.
            // Retain its existing no-replay fence and back off observation.
            app.shared.store.goal_retry_defer(
                &job.id,
                "waiting",
                "Admission or observation unavailable; retained native effects are not replayed",
            )?;
        }
    }
    Ok(())
}

pub(super) async fn owner_arm_claude_quota(
    app: &App,
    human: i64,
    args: &str,
) -> Result<serde_json::Value> {
    let mut fields = args.split_whitespace();
    let id = fields
        .next()
        .context("Retained quota instruction required")?;
    anyhow::ensure!(
        Uuid::parse_str(id)?.to_string() == id,
        "Expected exact quota instruction ID"
    );
    let authorization: i64 = fields
        .next()
        .context("Retained human authorization required")?
        .parse()?;
    let pinned_turn: i64 = fields
        .next()
        .context("Completed local turn required")?
        .parse()?;
    let returns: Vec<String> = fields
        .next()
        .context("Exact return IDs required")?
        .split(',')
        .map(str::to_owned)
        .collect();
    anyhow::ensure!(
        fields.next().is_none()
            && (1..=4).contains(&returns.len())
            && returns.iter().enumerate().all(|(index, id)| {
                Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == *id)
                    && !returns[..index].contains(id)
            }),
        "Expected quota arm INSTRUCTION AUTHORIZATION_UPDATE COMPLETED_LOCAL_TURN RETURN_IDS"
    );
    let arm = crate::store::ClaudeQuotaArm {
        instruction: id,
        authorization,
        pinned_turn,
        returns: &returns,
    };
    let base = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Interaction disabled")?;
    let cfg = app.shared.store.interaction_profile(base)?;
    anyhow::ensure!(human == cfg.human_id, "Quota owner changed");
    let (key, topic, window, reset, native) =
        app.shared.store.claude_quota_arm_candidate(&cfg, &arm)?;
    let (_, worker) = cfg
        .portable_route(key)
        .context("Claude worker unavailable")?;
    let profile = super::execution_status::claude_quota_profile(&worker.worker_command)
        .context("Selected subscription profile unavailable")?;
    anyhow::ensure!(
        super::execution_status::claude_quota_still_limited(
            &worker.worker_command,
            topic,
            Some(&native),
            &profile,
            &window,
            reset
        )
        .await,
        "Selected provider did not independently confirm this exhausted quota window"
    );
    anyhow::ensure!(
        !app.shared.shutdown.is_cancelled(),
        "Gateway maintenance started"
    );
    let receipt = app
        .shared
        .store
        .claude_quota_arm(&cfg, &arm, &profile, reset)?;
    app.shared.goal_recovery_wakeup.notify_one();
    Ok(receipt)
}

pub(super) async fn owner_continue_claude_arm(
    app: &App,
    human: i64,
    selected: &str,
) -> Result<Value> {
    use crate::interaction::ForegroundEngine;
    let mut parts = selected.split_whitespace();
    let id = parts.next().context("Armed Claude instruction required")?;
    anyhow::ensure!(
        Uuid::parse_str(id)?.to_string() == id,
        "Exact instruction ID required"
    );
    let authorization = parts
        .next()
        .context("Paired authorization update required")?
        .parse()?;
    anyhow::ensure!(
        parts.next().is_none(),
        "Expected quota continue-armed INSTRUCTION AUTHORIZATION_UPDATE"
    );
    let cfg = app.shared.store.interaction_profile(
        app.shared
            .config
            .interaction
            .as_ref()
            .context("Interaction disabled")?,
    )?;
    anyhow::ensure!(cfg.human_id == human, "Quota owner changed");
    let (key, window, reset, native) =
        app.shared
            .store
            .authorized_claude_arm(id, human, authorization)?;
    let (_, worker) = cfg
        .portable_route(key)
        .filter(|(engine, _)| *engine == ForegroundEngine::Claude)
        .context("Selected Claude worker unavailable")?;
    let profile = super::execution_status::claude_quota_profile(&worker.worker_command)
        .context("Selected subscription profile unavailable")?;
    anyhow::ensure!(
        super::execution_status::claude_reset_available(
            &worker.worker_command,
            key.thread_id,
            native.as_deref(),
            &profile,
            &window,
            reset
        )
        .await,
        "Selected Claude provider did not verify available allowance on the renewed window"
    );
    anyhow::ensure!(
        !app.shared.shutdown.is_cancelled(),
        "Gateway maintenance started"
    );
    let next = app
        .shared
        .store
        .claim_claude_quota_with_authorization(&cfg, key, id, &profile, reset, Some(authorization))?
        .context("Armed continuation is held, superseded, or its returns changed")?;
    super::routing::dispatch(app, &next.id, human).await?;
    Ok(json!({"instruction":next.id, "topic":key.thread_id, "admitted":true}))
}

/// The Claude-served general conversation (the integrator) gets the same
/// verified reset continuation as other Claude topics when every topic is
/// selected ("all"): its newest original refused before work is readmitted
/// once, on the same session, after the provider shows room again.
pub(super) async fn recover_general_claude_quota(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
) -> Result<()> {
    let entry = cfg.entry();
    let Some(worker) = cfg.general_claude(entry) else {
        return Ok(());
    };
    if !cfg.claude_quota_resume_topics.all
        || app
            .shared
            .routing_runs
            .lock()
            .expect("routing mutex poisoned")
            .contains_key(&entry)
        || app.shared.store.session_turn_running_besides(entry, None)?
    {
        return Ok(());
    }
    let store = &app.shared.store;
    let now = Utc::now().timestamp();
    let command = &worker.worker_command;
    let Some(profiles) = super::execution_status::claude_quota_profiles(command) else {
        return Ok(());
    };
    let Some((id, window, reset, native)) =
        store.due_general_claude_quota(entry, cfg.human_id, now)?
    else {
        // Before the reset, the pool broker may move the general's session to
        // another slot with room (claude-pool-decision/v1); the worker makes
        // and proves the move when it resumes the session.
        return recover_general_claude_failover(app, cfg, entry, command, &profiles, now).await;
    };
    if !store.note_general_quota_observation(&id, now)? {
        return Ok(());
    }
    // The worker names the general by its session (general_topic); the
    // pool's pin and workspace are read for that same topic.
    let Some(topic) = store.get_session(entry)?.map(|session| session.id) else {
        return Ok(());
    };
    let mut available = false;
    for profile in &profiles {
        available = tokio::select! {
            biased;
            _ = app.shared.shutdown.cancelled() => return Ok(()),
            available = super::execution_status::claude_reset_available(
                command, topic, native.as_deref(), profile, &window, reset) => available,
        };
        if available {
            break;
        }
    }
    if !available {
        return Ok(());
    }
    let Some(input) = store.requeue_general_claude_quota(&id, cfg.human_id, reset, now)? else {
        return Ok(());
    };
    tracing::info!(
        input = %input.id,
        window,
        "General conversation original continues after its Claude quota reset"
    );
    super::conversation_inputs::resume_portable(app, &input).await
}

/// The Claude-served general's newest original refused before work, whose
/// reset is still ahead, continues once now on the slot the pool broker's
/// versioned decision chose, when a model-free probe verifies its room.
async fn recover_general_claude_failover(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    entry: SessionKey,
    command: &[String],
    profiles: &[String],
    now: i64,
) -> Result<()> {
    let store = &app.shared.store;
    let Some((id, window, reset, Some(native))) =
        store.due_general_claude_quota_failover(entry, cfg.human_id, now)?
    else {
        return Ok(());
    };
    if !store.note_general_failover_probe(&id, now)? {
        return Ok(());
    }
    let Some(topic) = store.get_session(entry)?.map(|session| session.id) else {
        return Ok(());
    };
    let mut available = false;
    for profile in profiles {
        available = tokio::select! {
            biased;
            _ = app.shared.shutdown.cancelled() => return Ok(()),
            available = super::execution_status::claude_failover_available(
                command, topic, &native, profile, &window) => available,
        };
        if available {
            break;
        }
    }
    if !available
        || app
            .shared
            .routing_runs
            .lock()
            .expect("routing mutex poisoned")
            .contains_key(&entry)
    {
        return Ok(());
    }
    let Some(input) = store.requeue_general_claude_failover(&id, cfg.human_id, reset, now)? else {
        return Ok(());
    };
    tracing::info!(
        input = %input.id,
        window,
        "General conversation original continues on another Claude pool slot before its reset"
    );
    super::conversation_inputs::resume_portable(app, &input).await
}

async fn recover_claude_quota(app: &App) -> Result<()> {
    use crate::interaction::ForegroundEngine;
    let Some(base) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    if !base.claude_quota_resume_enabled() {
        return Ok(());
    }
    let cfg = app.shared.store.interaction_profile(base)?;
    if let Err(error) = recover_general_claude_quota(app, &cfg).await {
        tracing::warn!(%error, "General conversation quota continuation retained for the next pass");
    }
    for topic in cfg.claude_quota_resume_candidates() {
        if app.shared.shutdown.is_cancelled() {
            break;
        }
        let key = SessionKey::new(cfg.chat_id, Some(topic));
        if app
            .shared
            .routing_runs
            .lock()
            .expect("routing mutex poisoned")
            .contains_key(&key)
            || app.shared.store.native_writer_held(key)?
        {
            continue;
        }
        let Some((ForegroundEngine::Claude, worker)) = cfg.portable_route(key) else {
            continue;
        };
        let Some(profiles) = super::execution_status::claude_quota_profiles(&worker.worker_command)
        else {
            continue;
        };
        let mut due = None;
        for profile in &profiles {
            if let Some(candidate) =
                app.shared
                    .store
                    .due_claude_quota_original(key, cfg.human_id, profile)?
            {
                due = Some((profile, candidate, false));
                break;
            }
        }
        // Before the reset, a session whose pinned pool slot is limited can
        // continue on another slot when the owner enabled failover. The
        // worker offers and proves that move; this only verifies capacity.
        if due.is_none() {
            for profile in &profiles {
                if let Some(candidate) =
                    app.shared
                        .store
                        .due_claude_quota_failover(key, cfg.human_id, profile)?
                {
                    due = Some((profile, candidate, true));
                    break;
                }
            }
        }
        let Some((profile, (id, window, reset, session, native), failover)) = due else {
            continue;
        };
        let command = &worker.worker_command;
        let available = tokio::select! {
            biased;
            _=app.shared.shutdown.cancelled()=>return Ok(()),
            available=async {
                if failover {
                    super::execution_status::claude_failover_available(command,session,&native,profile,&window).await
                } else {
                    super::execution_status::claude_reset_available(command,session,Some(&native),profile,&window,reset).await
                }
            }=>available,
        };
        if available
            && !app
                .shared
                .routing_runs
                .lock()
                .expect("routing mutex poisoned")
                .contains_key(&key)
        {
            let next = if failover {
                app.shared
                    .store
                    .claim_claude_quota_failover(&cfg, key, &id, profile, reset)?
            } else {
                app.shared
                    .store
                    .claim_claude_quota_original(&cfg, key, &id, profile, reset)?
            };
            if let Some(next) = next {
                super::routing::dispatch(app, &next.id, cfg.human_id).await?;
            }
        }
        // One bounded account observation per existing backend tick.
        break;
    }
    Ok(())
}

/// Continue a bound quota refusal before work of a portable provider (Muse,
/// or Antigravity through the agy CLI) once, after its reset, when the
/// selected worker's model-free capacity read reports allowance again.
async fn recover_portable_quota(
    app: &App,
    engine: crate::interaction::ForegroundEngine,
    capacity: &mut super::execution_status::WorkerCapacityCache,
) -> Result<()> {
    let Some(base) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    let cfg = app.shared.store.interaction_profile(base)?;
    for topic in cfg.provider_quota_resume_candidates(engine) {
        if app.shared.shutdown.is_cancelled() {
            break;
        }
        let key = SessionKey::new(cfg.chat_id, Some(topic));
        if app
            .shared
            .routing_runs
            .lock()
            .expect("routing mutex poisoned")
            .contains_key(&key)
            || app.shared.store.native_writer_held(key)?
        {
            continue;
        }
        let Some((routed, worker)) = cfg.portable_route(key) else {
            continue;
        };
        if routed != engine {
            continue;
        }
        let Some(profile) =
            super::execution_status::portable_quota_profile(engine, &worker.worker_command)
        else {
            continue;
        };
        let Some((id, reset, _, _)) =
            app.shared
                .store
                .due_portable_quota(key, cfg.human_id, &profile, engine.harness())?
        else {
            continue;
        };
        let available = tokio::select! {
            biased;
            _=app.shared.shutdown.cancelled()=>return Ok(()),
            available=capacity.available(&worker.worker_command)=>available,
        };
        if available
            && !app
                .shared
                .routing_runs
                .lock()
                .expect("routing mutex poisoned")
                .contains_key(&key)
            && let Some(next) = app
                .shared
                .store
                .claim_portable_quota(&cfg, key, &id, &profile, reset, engine)?
        {
            super::routing::dispatch(app, &next.id, cfg.human_id).await?;
        }
        // One bounded subscription observation per existing backend tick.
        break;
    }
    Ok(())
}

async fn recover(app: &App, job: &crate::store::GoalRetry) -> Result<()> {
    if !app.shared.store.goal_retry_validate(&job.id)? {
        app.shared.store.goal_retry_defer(
            &job.id,
            "superseded",
            "Current ownership, direction, delegation, policy or writer fence changed",
        )?;
        return Ok(());
    }
    let observed = app.shared.codex.goal_recovery_head(&job.native).await;
    let (snapshot, latest) = match observed {
        Ok(value) => value,
        Err(_) => {
            app.shared.store.goal_retry_defer(
                &job.id,
                "waiting",
                "Native snapshot/latest terminal turn could not be verified; no mutation",
            )?;
            return Ok(());
        }
    };
    let Some(value) = app
        .shared
        .store
        .goal_retry_claim(&job.id, &snapshot, &latest)?
    else {
        return Ok(());
    };
    let control = value["id"]
        .as_str()
        .context("Recovery control identity missing")?;
    let attempt = value["intent"]["attempt"]
        .as_str()
        .context("Recovery attempt missing")?;
    let result: Result<serde_json::Value> = async {
        let target = app
            .shared
            .store
            .get_session(job.target)?
            .context("Recovery target no longer available")?;
        let plan: crate::store::GoalPlan = serde_json::from_value(value["intent"]["plan"].clone())?;
        super::goal_controls::activate_control(
            app, job.human, job.target, control, &value, &plan, &target,
        )
        .await
    }
    .await;
    if result.is_err() {
        // Only the exact retained write boundary determines unsent/uncertain.
        app.shared
            .store
            .goal_control_retire_execution(job.human, job.target, control, attempt)?;
    }
    Ok(())
}
