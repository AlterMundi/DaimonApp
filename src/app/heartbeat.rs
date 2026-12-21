//! Human console and scoped integrator share one model-free attention control.
use super::*;
use crate::store::HeartbeatCommand;
use serde_json::Value;

pub(super) mod fence;
mod readiness;
mod transfer;

pub(super) async fn execute(
    app: &App,
    human: i64,
    entry: SessionKey,
    command: HeartbeatCommand,
) -> Result<Value> {
    let cfg = super::routing::profile(&app.shared)?;
    if cfg.human_id != human || cfg.entry() != entry {
        bail!("Heartbeat control belongs to the configured integrating entry");
    }
    if let HeartbeatCommand::ConfigureProducer { contract, .. } = &command {
        if let Some(purpose) = &contract.purpose {
            let purpose: &crate::store::HeartbeatPurpose = purpose;
            if matches!(
                purpose.input_ref,
                crate::interaction::InputReference::Telegram(_)
            ) {
                anyhow::ensure!(
                    purpose.channel == format!("telegram:{}", app.shared.bot_id),
                    "Human purpose must use this receiver's actual Telegram original identity"
                );
            }
        }
        if let Some(source) = &contract.matrix_inbox {
            super::matrix::inbox_matches(&cfg, source)?;
        }
    }
    let lane = match &command {
        HeartbeatCommand::PauseLane { lane }
        | HeartbeatCommand::SetLanePaused {
            lane, paused: true, ..
        } => Some(*lane),
        _ => None,
    };
    let pause = matches!(
        &command,
        HeartbeatCommand::Pause | HeartbeatCommand::SetPaused { paused: true, .. }
    ) || lane.is_some();
    // A resume also edits the inventory (re-arms attention, retires an
    // exhausted batch): it runs only while this engine produces (#1823
    // review). Pause and configuration stay available under a hold or
    // another engine's ownership.
    let resume = matches!(
        &command,
        HeartbeatCommand::Resume { .. }
            | HeartbeatCommand::ResumeLane { .. }
            | HeartbeatCommand::SetPaused { paused: false, .. }
            | HeartbeatCommand::SetLanePaused { paused: false, .. }
    );
    // Persist the fence before attempting cancellation or any native read.
    let mut value = if resume {
        let flag = &app.shared.engine_flag;
        let pass = fence::begin(flag, &app.shared.store, human, entry)?;
        fence::commit(flag, &app.shared.store, pass, || {
            app.shared.store.heartbeat_control(human, entry, command)
        })?
    } else {
        app.shared.store.heartbeat_control(human, entry, command)?
    };
    let records = app
        .shared
        .store
        .heartbeat_executions_scoped(human, entry, pause, lane)?;
    let mut observations = Vec::new();
    for r in records.iter().filter(|r| {
        r["phase"] == "stopping"
            && pause
            && lane
                .is_none_or(|lane| r["activation"]["lane"] == serde_json::to_value(lane).unwrap())
    }) {
        let Some(physical) = r["physical"].as_str() else {
            observations.push(serde_json::json!({"local":r["local"],"state":"unconfirmed","reason":"physical_identity_not_yet_observed"}));
            continue;
        };
        let native = r["native"]
            .as_str()
            .context("Heartbeat native identity missing")?;
        let acknowledged = app
            .shared
            .codex
            .interrupt_selected_turn(native, physical)
            .await
            .is_ok();
        let terminal = app
            .shared
            .codex
            .admitted_turn_status(native, Some(physical), "")
            .await
            .ok()
            .flatten()
            .filter(|(id, status)| {
                id == physical && matches!(status.as_str(), "completed" | "failed" | "interrupted")
            });
        if let Some((_, status)) = terminal {
            app.shared.store.heartbeat_native_terminal(
                r["local"]
                    .as_i64()
                    .context("Heartbeat local identity missing")?,
                physical,
                &status,
            )?;
            observations.push(serde_json::json!({"local":r["local"],"state":"terminal","status":status,"interrupt_acknowledged":acknowledged}));
        } else {
            observations.push(serde_json::json!({"local":r["local"],"state":"unconfirmed","interrupt_acknowledged":acknowledged}));
        }
    }
    value["owned_execution_control"] = serde_json::json!("exact_native_interrupt");
    value["executions"] =
        serde_json::to_value(app.shared.store.heartbeat_executions(human, entry, false)?)?;
    value["cancellation_observations"] = serde_json::to_value(observations)?;
    if let Some(configured) = mailbox_source(&cfg)
        && let Some(current) = value["producer"]["contract"].get("matrix_inbox")
        && !current.is_null()
    {
        // A moved mailbox must be visible, not an endlessly healthy empty read.
        let matches = serde_json::to_value(&configured)? == *current;
        value["producer"]["inbox_source_matches_configuration"] = serde_json::json!(matches);
        if !matches && let Some(messaging) = value["producer"]["lane_health"].get_mut("messaging") {
            messaging["invariant"] = serde_json::json!("broken");
            messaging["reason"] = serde_json::json!("inbox_source_mismatch");
        }
    }
    // One summary that a dead lane cannot hide behind a healthy mailbox read.
    let broken: Vec<String> = value["producer"]["lane_health"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, h)| h["invariant"] == "broken")
        .map(|(lane, _)| lane.clone())
        .collect();
    value["heartbeat_health"] = serde_json::json!({
        "state": if broken.is_empty() { "healthy" } else { "degraded" },
        "broken_lanes": broken,
    });
    if cfg.mailbox_observation() {
        value["mailbox"] = app.shared.store.mailbox_observation_status(
            human,
            entry,
            Utc::now().timestamp_millis(),
        )?;
    }
    // Which engine produces for this entry, its fence and the migration
    // hold (#1823): kept apart from the owner's pauses above.
    let fenced = fence::status(&app.shared.engine_flag, &app.shared.store, human, entry)?;
    for field in [
        "producer_engine",
        "conversation_owner",
        "fence",
        "migration_hold",
    ] {
        value[field] = fenced[field].clone();
    }
    if fenced["fence"]["producing"] != true
        && let Some(health) = value.get_mut("heartbeat_health")
    {
        health["state"] = serde_json::json!(if fenced["migration_hold"].is_null() {
            "handover_in_progress"
        } else if fenced["fence"]["stopped"] == true {
            "migration_hold"
        } else {
            // Held, with work admitted before the hold still in flight.
            "migration_hold_draining"
        });
    }
    value["transfer"] = app.shared.store.heartbeat_transfer_status(human, entry)?;
    readiness::annotate(app, human, entry, &mut value).await;
    Ok(value)
}
pub(super) async fn owner(app: &App, human: i64, args: &str) -> Result<Value> {
    if let Some(rest) = args.strip_prefix("production-defaults ") {
        let (generation, raw) = rest
            .split_once(' ')
            .context("Expected heartbeat production-defaults GENERATION SOURCE_JSON_STRING")?;
        let source: String = serde_json::from_str(raw)?;
        let cfg = super::routing::profile(&app.shared)?;
        anyhow::ensure!(
            cfg.human_id == human,
            "Heartbeat belongs to the configured paired human"
        );
        app.shared.store.heartbeat_production_defaults(
            human,
            cfg.entry(),
            generation.parse()?,
            &source,
        )?;
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if let Some(rest) = args.strip_prefix("replace-review-task ") {
        let (generation, rest) = rest
            .split_once(' ')
            .context("Expected generation revision task")?;
        let (expected, raw) = rest
            .split_once(' ')
            .context("Expected task revision and JSON")?;
        let cfg = super::routing::profile(&app.shared)?;
        app.shared.store.heartbeat_replace_review_task(
            human,
            cfg.entry(),
            generation.parse()?,
            expected,
            serde_json::from_str(raw)?,
        )?;
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if let Some(rest) = args.strip_prefix("select-review-task ") {
        let (generation, raw) = rest
            .split_once(' ')
            .context("Expected select-review-task GENERATION TASK_JSON")?;
        let task: crate::store::HeartbeatReviewTask = serde_json::from_str(raw)?;
        let cfg = super::routing::profile(&app.shared)?;
        app.shared.store.heartbeat_select_review_task(
            human,
            cfg.entry(),
            generation.parse()?,
            task,
        )?;
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if let Some(rest) = args.strip_prefix("select-review ") {
        let (generation, raw) = rest
            .split_once(' ')
            .context("Expected heartbeat select-review GENERATION CONTRACT_JSON")?;
        let contract: crate::store::HeartbeatReviewContract = serde_json::from_str(raw)?;
        if matches!(
            contract.purpose.input_ref,
            crate::interaction::InputReference::Telegram(_)
        ) {
            anyhow::ensure!(
                contract.purpose.channel == format!("telegram:{}", app.shared.bot_id),
                "Select this receiving bot's actual original channel"
            );
        }
        let cfg = super::routing::profile(&app.shared)?;
        app.shared.store.heartbeat_select_review(
            human,
            cfg.entry(),
            generation.parse()?,
            contract,
        )?;
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if let Some(rest) = args.strip_prefix("continuous ") {
        let fields: Vec<_> = rest.split_whitespace().collect();
        anyhow::ensure!(
            fields.len() == 2,
            "Expected heartbeat continuous GENERATION ATTEMPTS_PER_HOUR"
        );
        let cfg = super::routing::profile(&app.shared)?;
        anyhow::ensure!(
            cfg.human_id == human,
            "Heartbeat belongs to the configured paired human"
        );
        app.shared.store.heartbeat_enable_continuous(
            human,
            cfg.entry(),
            fields[0].parse()?,
            fields[1].parse()?,
        )?;
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if let Some((action, rest)) = args
        .split_once(' ')
        .filter(|(action, _)| matches!(*action, "renew-window" | "renew-observation"))
    {
        let fields: Vec<_> = rest.split_whitespace().collect();
        let cfg = super::routing::profile(&app.shared)?;
        anyhow::ensure!(
            cfg.human_id == human,
            "Heartbeat belongs to the configured paired human"
        );
        match fields.as_slice() {
            [generation, previous_expiry, expiry] => {
                let renew = if action == "renew-window" {
                    crate::store::Store::heartbeat_renew_window
                } else {
                    crate::store::Store::heartbeat_renew_observation
                };
                renew(
                    &app.shared.store,
                    human,
                    cfg.entry(),
                    generation.parse()?,
                    previous_expiry.parse()?,
                    expiry.parse()?,
                )?;
            }
            [generation, previous_expiry, expiry, max_checks] if action == "renew-observation" => {
                app.shared.store.heartbeat_renew_observation_capacity(
                    human,
                    cfg.entry(),
                    generation.parse()?,
                    previous_expiry.parse()?,
                    expiry.parse()?,
                    max_checks.parse()?,
                )?;
            }
            _ => bail!(
                "Expected heartbeat {action} GENERATION PREVIOUS_EXPIRY_MS NEW_EXPIRY_MS (renew-observation also accepts an explicit cumulative MAX_CHECKS)"
            ),
        }
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if let Some(reason) = args.strip_prefix("migration-hold ") {
        // A migration holds every heartbeat pass, apart from the owner's
        // pauses, which it never changes (#1823, design §9.4).
        let cfg = super::routing::profile(&app.shared)?;
        anyhow::ensure!(
            cfg.human_id == human,
            "Heartbeat belongs to the configured paired human"
        );
        fence::set_hold(
            &app.shared.store,
            human,
            cfg.entry(),
            Some(reason.trim()),
            Utc::now().timestamp_millis(),
        )?;
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if args.trim() == "migration-release" {
        let cfg = super::routing::profile(&app.shared)?;
        anyhow::ensure!(
            cfg.human_id == human,
            "Heartbeat belongs to the configured paired human"
        );
        // After a transfer the producer resumes only with a verified
        // reverse inventory (or none needed); the flag hold is released
        // with it (#1823 P6b, design §9.4 step 6).
        transfer::release(
            &app.shared.engine_flag,
            &app.shared.store,
            human,
            cfg.entry(),
            Utc::now().timestamp_millis(),
        )?;
        fence::set_hold(
            &app.shared.store,
            human,
            cfg.entry(),
            None,
            Utc::now().timestamp_millis(),
        )?;
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if let Some(rest) = args.strip_prefix("transfer ") {
        // The obligation transfer (#1823 P6b): owner only, while held.
        let cfg = super::routing::profile(&app.shared)?;
        anyhow::ensure!(
            cfg.human_id == human,
            "Heartbeat belongs to the configured paired human"
        );
        return transfer::command(
            &app.shared.engine_flag,
            &app.shared.store,
            human,
            cfg.entry(),
            rest,
        );
    }
    if let Some(rest) = args.strip_prefix("rebind-inbox ") {
        // The being's mailbox moved to another body: read the configured owner
        // from an exact native sequence, excluding originals already handled.
        let fields: Vec<_> = rest.split_whitespace().collect();
        let (generation, after, excluded) = match fields.as_slice() {
            [generation, after] => (generation, after, vec![]),
            [generation, after, excluded] => (
                generation,
                after,
                excluded.split(',').map(str::to_owned).collect::<Vec<_>>(),
            ),
            _ => bail!("Expected heartbeat rebind-inbox GENERATION AFTER [MESSAGE_ID,...]"),
        };
        let cfg = super::routing::profile(&app.shared)?;
        anyhow::ensure!(
            cfg.human_id == human,
            "Heartbeat belongs to the configured paired human"
        );
        let source = mailbox_source(&cfg)
            .context("Configure interaction.matrix_transport and matrix_inbox_channel first")?;
        let flag = &app.shared.engine_flag;
        let epoch = fence::begin(flag, &app.shared.store, human, cfg.entry())?;
        fence::commit(flag, &app.shared.store, epoch, || {
            app.shared.store.heartbeat_rebind_inbox(
                human,
                cfg.entry(),
                generation.parse()?,
                source,
                after.parse()?,
                excluded,
            )
        })?;
        return execute(app, human, cfg.entry(), HeartbeatCommand::Status).await;
    }
    if let Some(rest) = args.strip_prefix("configure-producer ") {
        let (generation, raw) = rest
            .split_once(' ')
            .context("Expected heartbeat configure-producer GENERATION CONTRACT_JSON")?;
        return execute(
            app,
            human,
            super::routing::profile(&app.shared)?.entry(),
            HeartbeatCommand::ConfigureProducer {
                generation: generation.parse()?,
                contract: serde_json::from_str::<crate::store::HeartbeatProducerContract>(raw)?,
            },
        )
        .await;
    }
    if let Some(rest) = args.strip_prefix("configure-resources ") {
        let (generation, raw) = rest
            .split_once(' ')
            .context("Expected heartbeat configure-resources GENERATION CONTRACT_JSON")?;
        return execute(
            app,
            human,
            super::routing::profile(&app.shared)?.entry(),
            HeartbeatCommand::ConfigureResources {
                generation: generation.parse()?,
                contract: serde_json::from_str::<crate::store::HeartbeatResources>(raw)?,
            },
        )
        .await;
    }
    let fields = args.split_whitespace().collect::<Vec<_>>();
    let command = match fields.as_slice() {
        ["status"] => HeartbeatCommand::Status,
        ["pause"] => HeartbeatCommand::Pause,
        ["pause", generation] => HeartbeatCommand::SetPaused {
            paused: true,
            generation: generation.parse()?,
        },
        ["pause-lane", lane] => HeartbeatCommand::PauseLane {
            lane: serde_json::from_value(serde_json::json!(lane))?,
        },
        ["resume-lane", lane, generation] => HeartbeatCommand::ResumeLane {
            lane: serde_json::from_value(serde_json::json!(lane))?,
            generation: generation.parse()?,
        },
        [
            action @ ("pause-lane" | "resume-lane"),
            lane,
            global,
            generation,
        ] => HeartbeatCommand::SetLanePaused {
            lane: serde_json::from_value(serde_json::json!(lane))?,
            paused: *action == "pause-lane",
            global_generation: global.parse()?,
            generation: generation.parse()?,
        },
        ["resume", generation] => HeartbeatCommand::Resume {
            generation: generation.parse()?,
        },
        _ => bail!(
            "Expected heartbeat status|pause [GENERATION]|resume GENERATION|migration-hold REASON|migration-release|transfer (status|publish-hold|export PATH|import PATH|verify PATH|settle ID)|select-review GENERATION CONTRACT_JSON|renew-window GENERATION PREVIOUS_EXPIRY_MS NEW_EXPIRY_MS|renew-observation GENERATION PREVIOUS_EXPIRY_MS NEW_EXPIRY_MS [MAX_CHECKS]|pause-lane LANE [GLOBAL_GENERATION LANE_GENERATION]|resume-lane LANE [GLOBAL_GENERATION] LANE_GENERATION|configure-resources GENERATION CONTRACT_JSON|configure-producer GENERATION CONTRACT_JSON"
        ),
    };
    execute(
        app,
        human,
        super::routing::profile(&app.shared)?.entry(),
        command,
    )
    .await
}

/// Existing maintenance calls this; unconfigured/paused/no-news never starts a model.
pub(super) async fn tick(app: &App) -> Result<()> {
    if app.shared.shutdown.is_cancelled() {
        return Ok(());
    }
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    // Single writer (#1823, P6a): only while this engine owns the entry and
    // no migration hold is set; each write below is checked against the
    // ownership epoch the pass began with, at commit.
    let flag = &app.shared.engine_flag;
    let epoch = match fence::begin(flag, &app.shared.store, cfg.human_id, cfg.entry()) {
        Ok(epoch) => epoch,
        Err(e) if fence::is_fenced(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    match tick_fenced(app, cfg, epoch).await {
        Err(e) if fence::is_fenced(&e) => {
            tracing::info!("Heartbeat pass fenced: {e:#}");
            Ok(())
        }
        other => other,
    }
}

async fn tick_fenced(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    epoch: fence::Epoch,
) -> Result<()> {
    let flag = &app.shared.engine_flag;
    let entry = cfg.entry();
    let mailbox = if cfg.mailbox_observation() {
        if let Err(e) = observe_mailbox(app, cfg, epoch).await {
            if fence::is_fenced(&e) {
                return Err(e);
            }
            tracing::warn!("Mailbox observation remains unconfirmed");
        }
        // Admission also takes jobs retained before a restart. It is local,
        // model-free and keyed by the job id, so repeating it never duplicates.
        match fence::commit(flag, &app.shared.store, epoch, || {
            app.shared
                .store
                .mailbox_admit(cfg.human_id, entry, Utc::now().timestamp_millis())
        }) {
            Err(e) if fence::is_fenced(&e) => return Err(e),
            Err(_) => tracing::warn!("Mailbox admission remains pending"),
            Ok(_) => {}
        }
        mailbox_source(cfg)
    } else {
        None
    };
    let Some(session) = app.shared.store.get_session(cfg.entry())? else {
        return Ok(());
    };
    // #1785: a conversation the new core owns needs no native thread here
    // (a fresh topic never had one, SabioAstra r4 #1797-6): its batches go to
    // the flag journal.
    let new_owned = super::new_core::owned_by_new(app, cfg.entry());
    if session.codex_thread_id.is_none() && !new_owned {
        return Ok(());
    }
    // Self-healing before the check: renew an expiring observation contract
    // and retry recovery of lanes broken past their bound, with back-off.
    match fence::commit(flag, &app.shared.store, epoch, || {
        app.shared.store.heartbeat_lane_recover(
            cfg.human_id,
            entry,
            mailbox_source(cfg).as_ref(),
            Utc::now().timestamp_millis(),
        )
    }) {
        Err(e) if fence::is_fenced(&e) => return Err(e),
        Err(_) => tracing::warn!("Heartbeat lane recovery remains pending"),
        Ok(_) => {}
    }
    // #1785: the new core owns the heartbeat's conversation. Batches it
    // applied are recorded as reviewed; no native session of this engine is
    // asked whether it is idle (the new core queues the batch itself).
    if new_owned
        && let Err(error) = fence::commit(flag, &app.shared.store, epoch, || {
            super::new_core::settle_heartbeat(app, cfg.human_id, entry)
        })
    {
        if fence::is_fenced(&error) {
            return Err(error);
        }
        // Nothing new is produced while what the flag holds is unknown: a
        // batch journaled before a crash could be offered again under
        // another id (SabioAstra r4 #1797-5).
        tracing::warn!("Journaled heartbeat batches not settled yet; no new batch: {error:#}");
        return Ok(());
    }
    let Some(check): Option<crate::store::HeartbeatCheck> =
        fence::commit(flag, &app.shared.store, epoch, || {
            app.shared.store.heartbeat_begin_check(cfg.human_id, entry)
        })?
    else {
        return Ok(());
    };
    let read = if let Some(source) = &check.matrix_inbox {
        if !app.shared.store.heartbeat_check_current(&check)? {
            return Ok(());
        }
        if mailbox
            .as_ref()
            .is_some_and(|owned| same_source(owned, source))
        {
            // The mailbox observation owns this cursor: reuse what it retained
            // and admitted instead of reading (and taking) the mailbox twice.
            Some(
                app.shared
                    .store
                    .mailbox_retained_read(cfg.human_id, cfg.entry(), source),
            )
        } else {
            Some(tokio::select! {
                biased;
                _=app.shared.shutdown.cancelled()=>return Ok(()),
                result=super::matrix::read_inbox(app,cfg.human_id,cfg.entry(),source)=>result,
            })
        }
    } else {
        None
    };
    let receipt_source = read
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|(selection, _)| selection.clone());
    let current = app.shared.store.get_session(cfg.entry())?;
    let mut continuing_goal = None;
    let allow_attention = if new_owned {
        true
    } else if super::general::goal_round_running(&app.shared, cfg.entry()) {
        // A goal round of the Claude-served general runs long: its batch
        // queues behind the round and is served before the next one.
        true
    } else if let Some(session) = current.filter(|s| !s.busy) {
        let readiness = super::general::idle_readiness(app, &session).await;
        if matches!(readiness, Ok("native_busy"))
            && super::general::claude(&app.shared, session.key).is_none()
        {
            continuing_goal = session.codex_thread_id.clone();
        }
        native_preflight_allows_dispatch(readiness)
    } else {
        false
    };
    // Bounded fairness: retained mail that has waited MESSAGING_BUSY_BOUND_MS
    // behind a busy Claude-served general takes this Messaging turn. Its batch
    // is queued behind the running turn, never steered into it.
    let allow_attention = allow_attention
        || (check.matrix_inbox.is_some()
            && super::general::claude(&app.shared, cfg.entry()).is_some()
            && app
                .shared
                .store
                .heartbeat_messaging_waiting_since(cfg.human_id, cfg.entry())?
                .is_some_and(|since| {
                    Utc::now().timestamp_millis().saturating_sub(since)
                        >= crate::store::MESSAGING_BUSY_BOUND_MS
                }));
    // The source read may have taken long: its result is kept only under
    // the ownership the pass began with (at commit), never across a flip.
    // The pass holds a direct admission from the reservation through the
    // hand-off to the worker (#1823 review): no handover reaches rest, and
    // so no export, in between.
    let _pass = fence::admit(flag, &app.shared.store, epoch)?;
    let selected = fence::commit(flag, &app.shared.store, epoch, || {
        app.shared
            .store
            .heartbeat_finish_observation(&check, read, allow_attention)
    })?;
    // Surface new authenticated delivery evidence without delaying offer admission
    // or confusing receipt availability with inbox health. Both operations remain
    // inside the same scheduled check and use their existing independent owners.
    let receipts = async {
        if let Some(selection) = &receipt_source
            && super::matrix::refresh_heartbeat_response_receipt(app, cfg, &check, selection, epoch)
                .await
                .is_err()
        {
            tracing::warn!("Heartbeat response receipt projection remains unconfirmed");
        }
    };
    let deliver = async {
        if let Some(selected) = selected {
            let id = selected.id.clone();
            let attempt = selected.attempts;
            let sent = if app.shared.shutdown.is_cancelled() {
                Err(anyhow!("shutdown"))
            } else {
                super::workflows::deliver_fenced(app, selected, Some(epoch)).await
            };
            if let Err(error) = sent {
                correct_unsent(app, &id, attempt, &error)?;
            }
        }
        Ok::<(), anyhow::Error>(())
    };
    let ((), delivery) = tokio::join!(biased; receipts, deliver);
    delivery?;
    // The previous bounded collector may have closed before the ordinary
    // native goal's idle checkpoint elapsed. Reuse this selected source tick
    // and exact owner attachment for its already-running successor; no new
    // input, goal activation, inference reservation or parallel observer.
    if let Some(native) = continuing_goal
        && app.shared.store.heartbeat_check_current(&check)?
        && app
            .shared
            .codex
            .get_goal(&native)
            .await?
            .is_some_and(|g| g.status == "active")
        && let Some(physical) = app.shared.codex.live_native_turn(&native).await?
        && app.shared.store.heartbeat_check_current(&check)?
        && let Ok(_admitted) = fence::admit(flag, &app.shared.store, epoch)
    {
        // The admission is held through the collector claim (#1823 review):
        // no handover reaches rest before it is recorded.
        let args = format!(
            "{} {} {} {}",
            cfg.entry().chat_id,
            cfg.entry().thread_id,
            native,
            physical
        );
        super::goals::attach_active(app, cfg.human_id, &args).await?;
    }
    Ok(())
}

/// The configured owner inbox the mailbox observation reads.
pub(super) fn mailbox_source(
    cfg: &crate::interaction::InteractionConfig,
) -> Option<crate::store::HeartbeatInboxSource> {
    let (Some(channel_id), Some(transport)) = (&cfg.matrix_inbox_channel, &cfg.matrix_transport)
    else {
        return None;
    };
    let crate::interaction::MatrixDestination::Body {
        being_ref,
        embodiment_id,
    } = &transport.source
    else {
        return None;
    };
    Some(crate::store::HeartbeatInboxSource {
        channel_id: channel_id.clone(),
        source: crate::store::MatrixAuthor {
            being_ref: being_ref.clone(),
            embodiment_id: embodiment_id.clone(),
        },
    })
}

fn same_source(
    a: &crate::store::HeartbeatInboxSource,
    b: &crate::store::HeartbeatInboxSource,
) -> bool {
    a.channel_id == b.channel_id && a.source == b.source
}

/// One model-free mailbox read per minute: retain originals, distribution
/// jobs and the cursor together. It never starts a model turn or replies.
async fn observe_mailbox(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    epoch: fence::Epoch,
) -> Result<()> {
    let Some(source) = mailbox_source(cfg) else {
        return Ok(());
    };
    let store = &app.shared.store;
    let flag = &app.shared.engine_flag;
    let Some(scan) = fence::commit(flag, &app.shared.store, epoch, || {
        store.mailbox_observation_begin(cfg.human_id, cfg.entry(), Utc::now().timestamp_millis())
    })?
    else {
        return Ok(());
    };
    let read = tokio::select! {
        biased;
        _ = app.shared.shutdown.cancelled() => return Ok(()),
        result = super::matrix::read_inbox(app, cfg.human_id, cfg.entry(), &source) => result,
    };
    // Retained (and its cursor moved) only under the ownership the read
    // began with.
    fence::commit(flag, &app.shared.store, epoch, || {
        store.mailbox_observation_finish(scan, read, Utc::now().timestamp_millis())
    })
}

/// Recover only lifecycle metadata for already admitted exact physical turns.
/// Boundary-only collections deliberately do not import output; losing their
/// terminal event must not leave their cancellation ownership busy forever.
pub(super) async fn recover_terminals(app: &App) -> Result<()> {
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    if app.shared.shutdown.is_cancelled() || !app.shared.config.codex.shared_app_server {
        return Ok(());
    }
    let flag = &app.shared.engine_flag;
    let epoch = match fence::begin(flag, &app.shared.store, cfg.human_id, cfg.entry()) {
        Ok(epoch) => epoch,
        Err(e) if fence::is_fenced(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    let records = app
        .shared
        .store
        .heartbeat_executions(cfg.human_id, cfg.entry(), false)?;
    for record in records
        .iter()
        .filter(|r| {
            matches!(
                r["phase"].as_str(),
                Some("owned" | "stopping" | "transferred")
            ) && r["terminal_status"].is_null()
                // A Claude delivery settles its own terminal; Codex cannot observe it.
                && r["physical"]
                    .as_str()
                    .is_some_and(|physical| !physical.starts_with("claude-delivery:"))
        })
        .take(1)
    {
        let native = record["native"]
            .as_str()
            .context("Heartbeat native identity missing")?;
        let physical = record["physical"]
            .as_str()
            .context("Heartbeat physical identity missing")?;
        let observed = app
            .shared
            .codex
            .terminal_observation(native, physical)
            .await?;
        if app.shared.shutdown.is_cancelled() {
            return Ok(());
        }
        if let Some(observed) = observed {
            fence::commit(flag, &app.shared.store, epoch, || {
                app.shared.store.heartbeat_observed_terminal(
                    cfg.human_id,
                    cfg.entry(),
                    record,
                    &observed.turn_id,
                    &observed.status,
                )
            })?;
        }
    }
    Ok(())
}

pub(super) async fn recover_unsent(app: &App) -> Result<()> {
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return Ok(());
    };
    if app.shared.shutdown.is_cancelled() {
        return Ok(());
    }
    let Some(session) = app.shared.store.get_session(cfg.entry())? else {
        return Ok(());
    };
    // #1785: a batch of a conversation the new core owns is journaled for it;
    // no native session of this engine is involved, nor needed.
    let new_owned = super::new_core::owned_by_new(app, cfg.entry());
    if session.codex_thread_id.is_none() && !new_owned {
        return Ok(());
    }
    if !new_owned && session.busy {
        return Ok(());
    }
    // The epoch is taken before the slow readiness read (#1823 review): a
    // flip or a hold during it fences the reservation below.
    let flag = &app.shared.engine_flag;
    let epoch = match fence::begin(flag, &app.shared.store, cfg.human_id, cfg.entry()) {
        Ok(epoch) => epoch,
        Err(e) if fence::is_fenced(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    // A local slot can be free while the native goal has a physical writer.
    // Observe that contention before spending a retry or execution envelope;
    // the atomic native admission remains mandatory for races after this read.
    if !new_owned
        && !native_preflight_allows_dispatch(super::general::idle_readiness(app, &session).await)
    {
        return Ok(());
    }
    // The reservation spends an attempt: it is fenced itself, and the pass
    // holds a direct admission from it through the hand-off to the worker.
    let _pass = match fence::admit(flag, &app.shared.store, epoch) {
        Ok(pass) => pass,
        Err(e) if fence::is_fenced(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    let reserved = match fence::commit(flag, &app.shared.store, epoch, || {
        app.shared
            .store
            .heartbeat_returns_recover_unsent(cfg.human_id, cfg.entry())
    }) {
        Ok(reserved) => reserved,
        Err(e) if fence::is_fenced(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    for selected in reserved {
        let id = selected.id.clone();
        let attempt = selected.attempts;
        let sent = if app.shared.shutdown.is_cancelled() {
            Err(anyhow!("shutdown"))
        } else {
            super::workflows::deliver_fenced(app, selected, Some(epoch)).await
        };
        if let Err(error) = sent {
            correct_unsent(app, &id, attempt, &error)?;
        }
    }
    Ok(())
}

/// A reserved heartbeat return that was not handed to the worker is
/// retained unsent again, by the pass that reserved it while it still holds
/// its direct admission (no export can have taken the reservation). When
/// the entry is becoming another engine's, nothing is written: it was never
/// submitted, and the row is transferred as it is.
fn correct_unsent(app: &App, id: &str, attempt: u8, error: &anyhow::Error) -> Result<()> {
    if error
        .downcast_ref::<fence::Fenced>()
        .is_some_and(fence::Fenced::ownership_moved)
    {
        return Ok(());
    }
    app.shared
        .store
        .workflow_native_outcome_attempt(id, attempt, "retained_unsent", None)?;
    Ok(())
}

// Yield only the finished ordinary collector. The existing parent then performs
// its usual exact idle admission; this neither starts work nor touches a goal.
// Only observed contention postpones dispatch. An unloaded cache may need
// the existing model-free resume before mandatory atomic native admission;
// missing metadata is not another permanent activation gate.
fn native_preflight_allows_dispatch(observation: Result<&'static str>) -> bool {
    !matches!(observation, Ok("native_busy"))
}
fn pending_attention_can_take_idle(value: &Value) -> bool {
    value["admission_paused"] == false
        && (value["producer"]["pending"] == true
            || (value["producer"]["unoffered_inbox"] == true
                && value["lanes"]["messaging"]["paused"] == false))
        && value["producer"]["state"] == "configured"
        && value["resources"]["state"] == "available"
        && value["lanes"].as_object().is_some_and(|lanes| {
            lanes
                .values()
                .any(|lane| lane["paused"] == false && lane["supported"] == true)
        })
}
pub(super) fn yield_collector_for_attention(app: &App, human: i64, entry: SessionKey) -> bool {
    app.shared
        .config
        .interaction
        .as_ref()
        .is_some_and(|cfg| cfg.human_id == human && cfg.entry() == entry)
        && app
            .shared
            .store
            .heartbeat_control(human, entry, HeartbeatCommand::Status)
            .is_ok_and(|value| pending_attention_can_take_idle(&value))
}
#[cfg(test)]
mod idle_handoff_tests {
    use super::*;
    #[test]
    fn contention_is_not_an_unloaded_cache_gate() {
        assert!(!native_preflight_allows_dispatch(Ok("native_busy")));
        assert!(native_preflight_allows_dispatch(Ok("ready")));
        assert!(native_preflight_allows_dispatch(Ok(
            "native_binding_unavailable"
        )));
        assert!(native_preflight_allows_dispatch(Err(anyhow::anyhow!(
            "metadata unavailable"
        ))));
    }
    #[test]
    fn pending_attention_yields_only_with_current_controls_and_capacity() {
        let value = serde_json::json!({"admission_paused":false,"producer":{"pending":true,"state":"configured"},"resources":{"state":"available"},"lanes":{"messaging":{"paused":false,"supported":true}}});
        assert!(pending_attention_can_take_idle(&value));
        let mut retained = value.clone();
        retained["producer"]["pending"] = serde_json::json!(false);
        retained["producer"]["unoffered_inbox"] = serde_json::json!(true);
        assert!(pending_attention_can_take_idle(&retained));
        retained["lanes"]["messaging"]["paused"] = serde_json::json!(true);
        retained["lanes"]["reports"] = serde_json::json!({"paused":false,"supported":true});
        assert!(!pending_attention_can_take_idle(&retained));
        for (pointer, v) in [
            ("/admission_paused", serde_json::json!(true)),
            ("/producer/pending", serde_json::json!(false)),
            ("/resources/state", serde_json::json!("rate_limited")),
            ("/lanes/messaging/paused", serde_json::json!(true)),
        ] {
            let mut blocked = value.clone();
            *blocked.pointer_mut(pointer).unwrap() = v;
            assert!(!pending_attention_can_take_idle(&blocked));
        }
    }
}
