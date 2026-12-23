//! A finite, human-invoked Stop coordinator, independent of any model turn.
use super::*;
use crate::{
    codex::GoalControl,
    store::{StopOperation, StopTarget},
};
use serde_json::{Value, json};

pub(super) fn input_epoch(shared: &AppShared, key: SessionKey) -> Result<String> {
    match HUMAN_UPDATE_ID.try_with(|id| *id) {
        Ok(id) => shared
            .store
            .bot_state_value(&format!("stop_input_epoch:{id}"))?
            .context("Journaled input admission epoch missing"),
        Err(_) => shared.store.stop_admission_epoch(key),
    }
}
pub(super) async fn telegram_command(
    app: &App,
    human: i64,
    args: &str,
    nonce: Option<String>,
) -> Result<Value> {
    if args.starts_with("input submit-human ")
        || args.starts_with("input retry-human ")
        || args.starts_with("input handoff-recover ")
        || args.starts_with("input recover-retained-telegram ")
        || args.starts_with("input recover-legacy-forward ")
        || args.starts_with("input retain-codex-final ")
        || args.starts_with("input recover-claude-console ")
        || args.starts_with("input recover-closed-claude-resident ")
        || args.starts_with("input reconcile-claude-console ")
        || args.starts_with("input reconcile-claude-console-interrupt ")
        || args.starts_with("input reconcile-claude-console-draft ")
        || args.starts_with("input reconcile-general-original ")
        || args.starts_with("input reconcile-claude-aborted-collector ")
        || args.starts_with("input reconcile-claude-terminated-writer ")
        || args.starts_with("input delivery ")
        || args.starts_with("input late-originals ")
        || args.starts_with("input retire-unsent ")
        || args.starts_with("input circuit ")
        || args.starts_with("input reconcile-claude-sdk-abort ")
        || args.starts_with("input reconcile-claude-sdk-quota ")
        || args.starts_with("input reconcile-claude-console-quota ")
        || args.starts_with("input reconcile-claude-console-goal ")
        || args.starts_with("input recover-claude-console-correction ")
        || args.starts_with("input recover-unreleased-claude-console ")
        || args.starts_with("input topic-projects ")
        || args.starts_with("topics interrupt-turn ")
    {
        bail!("Paired Conversation input controls require the local owner socket");
    }
    if args.starts_with("quota ")
        || args.starts_with("general settle-uncertain ")
        || args.starts_with("coordination graph")
        || args.starts_with("hold ")
        || args.starts_with("rollout ")
        || args.starts_with("maintenance ")
    {
        bail!("This owner control requires the local owner socket");
    }
    if args.starts_with("creation empty ") {
        bail!("Empty topic controls require the local owner socket");
    }
    if args.starts_with("topics archive ")
        || args.starts_with("topics restore ")
        || args == "topics archived"
        || args.starts_with("topics archived ")
    {
        bail!("Session archive controls require the local owner socket");
    }
    if args.starts_with("topics workspace ")
        || args.starts_with("topics renew-claude ")
        || args.starts_with("topics continuity ")
    {
        bail!("Topic workspace controls require the local owner socket");
    }
    if let Some(selected) = args.strip_prefix("matrix ")
        && matrix::foreground_command(selected).is_some()
    {
        bail!("Private Matrix foreground controls require the local owner socket");
    }
    command(app, human, args, nonce).await
}

/// Parse `begin UUID [SECONDS]`, `status UUID` or `cancel UUID`.
fn rollout_args(selected: &str) -> Result<(&str, Uuid, Option<i64>)> {
    const USAGE: &str = "Use rollout begin UUID [SECONDS] | status UUID | cancel UUID";
    let parts = selected.split_whitespace().collect::<Vec<_>>();
    let (verb, id, window) = match parts.as_slice() {
        [verb, id] => (*verb, *id, None),
        ["begin", id, seconds] => ("begin", *id, Some(seconds.parse::<i64>().context(USAGE)?)),
        _ => bail!(USAGE),
    };
    Ok((verb, Uuid::parse_str(id)?, window))
}

/// Parse `acquire|release CHAT THREAD CUTOVER_ID`.
fn writer_hold_args(selected: &str) -> Result<(&str, SessionKey, &str)> {
    const USAGE: &str = "Use maintenance writer-hold acquire|release CHAT THREAD CUTOVER_ID";
    match selected.split_whitespace().collect::<Vec<_>>().as_slice() {
        [verb @ ("acquire" | "release"), chat, thread, id] => Ok((
            *verb,
            SessionKey {
                chat_id: chat.parse().context(USAGE)?,
                thread_id: thread.parse().context(USAGE)?,
            },
            *id,
        )),
        _ => bail!(USAGE),
    }
}

/// `maintenance writer-hold acquire|release CHAT THREAD CUTOVER_ID`, kept
/// out of `command`'s own frame (its debug stack is already near the limit).
#[inline(never)]
fn maintenance_writer_hold(app: &App, human: i64, selected: &str) -> Result<Value> {
    let cfg = routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Maintenance owner mismatch");
    let (verb, key, id) = writer_hold_args(selected)?;
    if verb == "acquire" {
        app.shared.store.maintenance_writer_hold_acquire(
            key,
            id,
            &format!("owner-socket:human:{human}"),
            chrono::Utc::now().timestamp_millis(),
        )
    } else {
        app.shared.store.maintenance_writer_hold_release(key, id)
    }
}

/// The conversation an owner-socket command names by `CHAT THREAD`.
fn owner_socket_conversation(args: &str) -> Option<SessionKey> {
    let rest = [
        "topics own-goal-allowed ",
        "topics own-goal-withdraw ",
        "topics console-output ",
        "input reconcile-general-original ",
        "attach-active ",
    ]
    .iter()
    .find_map(|prefix| args.strip_prefix(prefix))?;
    let mut parts = rest.split_whitespace();
    let chat_id = parts.next()?.parse().ok()?;
    let thread_id = parts.next()?.parse().ok()?;
    Some(SessionKey { chat_id, thread_id })
}

/// Its own function, so that the profile is not a local of `command`, whose
/// poll frame every owner command pays for.
fn delivery_status(app: &App, human: i64, id: &str) -> Result<Value> {
    let store = &app.shared.store;
    let cfg = match &app.shared.config.interaction {
        Some(base) => Some(store.interaction_profile(base)?),
        None => None,
    };
    store.original_delivery_status(id, human, cfg.as_ref())
}

pub(super) async fn command(
    app: &App,
    human: i64,
    args: &str,
    nonce: Option<String>,
) -> Result<Value> {
    // Global Stop is refused here, before every other branch, so no caller
    // (Telegram, owner socket, terminal client, dashboard or a daimon's tool
    // through any of them) can reach `stop_begin` while it is disabled.
    if is_global_stop(args) && !global_stop_enabled() {
        bail!("{GLOBAL_STOP_DISABLED}");
    }
    // Core M4: owner-socket commands that name one conversation are served
    // only by the engine that owns it, under a direct admission held until
    // the command returns (refused while a handover is in progress,
    // Begun..Verified): a handover cannot reach rest while one of them is
    // producing its effect. The guard releases it on every exit.
    let _direct = match owner_socket_conversation(args) {
        Some(key) => {
            let route = app.shared.engine_flag.try_direct(key)?;
            if route == crate::engine_flag::Route::Journaled {
                bail!("This conversation is served by the other engine or is being handed over");
            }
            Some(app.shared.engine_flag.confirm_on_drop(route))
        }
        None => None,
    };
    if let Some(selected) = args.strip_prefix("rollout ") {
        let cfg = routing::boxed_profile(&app.shared)?;
        anyhow::ensure!(cfg.human_id == human, "Rollout owner mismatch");
        let (verb, id, window) = rollout_args(selected)?;
        let result = app
            .shared
            .store
            .portable_rollout_control(verb, id, window)?;
        if verb == "cancel" {
            boxed(|| super::backend::recover_rollout_originals(app)).await;
        }
        return Ok(result);
    }
    // The attributed maintenance writer hold (#1829). Deliberately outside
    // the direct admission above: it only places or lifts this engine's own
    // fence row, and a cutover must be able to lift it while the
    // conversation's destination is elsewhere. A human Stop is never touched.
    if let Some(selected) = args.strip_prefix("maintenance writer-hold ") {
        return maintenance_writer_hold(app, human, selected);
    }
    if let Some(selected) = args.strip_prefix("hold ") {
        return boxed(|| super::session_requests::owner_hold(app, human, selected)).await;
    }
    if args == "arbiter usage" || args.starts_with("arbiter usage ") {
        let cfg = routing::boxed_profile(&app.shared)?;
        anyhow::ensure!(cfg.human_id == human, "Arbiter usage owner mismatch");
        let limit = match args.strip_prefix("arbiter usage ") {
            Some(raw) => raw.trim().parse::<usize>()?,
            None => 50,
        };
        return app.shared.store.arbiter_usage_log(human, limit);
    }
    if args == "coordination graph" || args.starts_with("coordination graph ") {
        let cfg = routing::boxed_profile(&app.shared)?;
        anyhow::ensure!(cfg.human_id == human, "Coordination graph owner mismatch");
        let raw = args.strip_prefix("coordination graph ").unwrap_or("{}");
        anyhow::ensure!(
            raw.len() <= 1024,
            "Coordination graph selection is too large"
        );
        let query = serde_json::from_str(raw)?;
        return Ok(serde_json::to_value(app.shared.store.coordination_graph(
            human,
            cfg.chat_id,
            None,
            query,
        )?)?);
    }
    if let Some(selected) = args.strip_prefix("quota arm ") {
        return boxed(|| goal_recovery::owner_arm_claude_quota(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("quota continue-armed ") {
        return boxed(|| goal_recovery::owner_continue_claude_arm(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("goal ") {
        return boxed(|| goal_controls::owner_command(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("controller ") {
        return boxed(|| controller::command(app, human, selected)).await;
    }
    // #1785: a conversation the new core owns reaches the general's duties
    // here, with no turn of this engine (new_core_controller.rs).
    if let Some(selected) = args.strip_prefix("new-core controller ") {
        return boxed(|| super::new_core_controller::command(app, human, selected)).await;
    }
    if let Some(selection) = args.strip_prefix("topics interrupt-turn ") {
        let cfg = routing::boxed_profile(&app.shared)?;
        anyhow::ensure!(
            cfg.human_id == human,
            "Topic interruption requires its owner"
        );
        let mut fields = selection.split_whitespace();
        let thread_id: i64 = fields.next().context("Missing topic thread ID")?.parse()?;
        let local_turn: i64 = fields.next().context("Missing local turn ID")?.parse()?;
        anyhow::ensure!(
            fields.next().is_none(),
            "Expected topic thread and local turn IDs"
        );
        let key = crate::models::SessionKey {
            chat_id: cfg.entry().chat_id,
            thread_id,
        };
        // Core M4: a thread-only stop of one conversation goes to the engine
        // flag first (it aborts a handover that has not flipped), then to the
        // owner; when the new engine owns it, the stop is journaled for it.
        let route = app.shared.engine_flag.stop_first(
            key,
            crate::engine_flag::EntryPoint::OwnerSocket,
            &format!("owner:interrupt-turn:{thread_id}:{local_turn}"),
            || serde_json::json!({ "op": "stop", "command": "topics interrupt-turn", "local_turn": local_turn }),
        )?;
        if route == crate::engine_flag::Route::Journaled {
            return Ok(serde_json::json!({ "requested": true, "journaled": true }));
        }
        // Released once this stop is applied (or refused): until then a
        // handover cannot reach rest.
        let _confirm = app.shared.engine_flag.confirm_on_drop(route);
        anyhow::ensure!(
            app.shared.store.session_creator(key)? == human,
            "Topic owner changed"
        );
        let worker = app.workers.lock().await.get(&key).cloned();
        let requested = if let Some(worker) = worker {
            let cancel = worker.cancel.lock().expect("cancel mutex poisoned");
            // The worker may already run a later turn than the named one.
            let stop = cancel
                .as_ref()
                .filter(|stop| !stop.is_cancelled() && stop.turn() == Some(local_turn));
            if let Some(stop) = stop
                && app
                    .shared
                    .store
                    .owned_topic_turn_running(key, human, local_turn)?
            {
                stop.order(|turn| app.shared.store.mark_person_stopped(turn));
                true
            } else {
                false
            }
        } else {
            false
        };
        return Ok(json!({"thread_id": thread_id, "local_turn": local_turn,
            "interruption_requested": requested}));
    }
    if args.starts_with("topics archive ")
        || args.starts_with("topics restore ")
        || args == "topics archived"
        || args.starts_with("topics archived ")
    {
        return boxed(|| {
            super::session_archive::owner_command(app, human, &args["topics ".len()..])
        })
        .await;
    }
    if let Some(days) = args.strip_prefix("topics list ") {
        return app.shared.store.topic_inventory(human, days.parse()?);
    }
    if let Some(selected) = args.strip_prefix("topics workspace settle ") {
        return boxed(|| super::workspace_migration::settle(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("topics workspace ") {
        return creation::workspace_owner_command(app, human, selected);
    }
    if let Some(selected) = args.strip_prefix("topics continuity ") {
        return creation::continuity_owner_command(app, human, selected);
    }
    if let Some(raw) = args.strip_prefix("topics renew-claude ") {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Renewal {
            topic: i64,
            predecessor: Uuid,
            original: Uuid,
            handoff: Uuid,
        }
        let request: Renewal = serde_json::from_str(raw)?;
        let cfg = routing::boxed_profile(&app.shared)?;
        let key = crate::models::SessionKey::new(cfg.chat_id, Some(request.topic));
        anyhow::ensure!(
            cfg.human_id == human
                && key != cfg.entry()
                && routing::portable_topic(&app.shared, key).is_some_and(
                    |(engine, _)| engine == crate::interaction::ForegroundEngine::Claude
                ),
            "Expected an owned Claude work topic"
        );
        let store = &app.shared.store;
        let id = request.original.to_string();
        let original = store
            .interaction_instruction(&id, human)?
            .context("Human original missing")?;
        anyhow::ensure!(
            original.phase == crate::interaction::TransportPhase::Accepted
                && store.interaction_author(&id, human)?.is_none()
                && store.interaction_session_parent_eligible(&id, human)?,
            "Expected an accepted human authorization"
        );
        let handoff = store.session_hold(human, &request.handoff.to_string())?;
        let target = store
            .interaction_instruction(&handoff.target_instruction, human)?
            .context("Held handoff input missing")?;
        anyhow::ensure!(
            handoff.phase == "requested"
                && handoff.hold.is_some_and(|hold| hold.phase
                    == crate::interaction::session_hold::HoldPhase::Held
                    && hold.spec.expires_at > chrono::Utc::now())
                && handoff.parent_instruction == id
                && target.target == key
                && target.phase == crate::interaction::TransportPhase::RetainedUnsent
                && target.local_turn.is_none()
                && !target.native_input_accepted,
            "Expected the exact held handoff to the selected topic"
        );
        let renewed =
            store.renew_claude_native(key, human, request.predecessor, request.original)?;
        return Ok(
            json!({"topic":request.topic,"predecessor":request.predecessor,"renewed":renewed}),
        );
    }
    if let Some(selected) = args.strip_prefix("topics own-goal-allowed ") {
        // A console types a session's own /goal outside Gateway turns only
        // when no Coordinated Stop holds the topic and it is no arbiter topic.
        let fields: Vec<&str> = selected.split_whitespace().collect();
        let [chat, thread] = fields.as_slice() else {
            bail!("Expected topics own-goal-allowed CHAT THREAD");
        };
        let cfg = routing::boxed_profile(&app.shared)?;
        let key = crate::models::SessionKey::new(chat.parse()?, Some(thread.parse()?));
        anyhow::ensure!(cfg.human_id == human, "Owner mismatch");
        let reason = if cfg.arbiter(key).is_some() {
            Some("arbiter_topic")
        } else if app.shared.store.stop_fenced(key)? {
            Some("coordinated_stop")
        } else {
            None
        };
        return Ok(json!({"allowed": reason.is_none(), "reason": reason}));
    }
    if let Some(selected) = args.strip_prefix("topics goal-rearm ") {
        return goal_rearm(app, human, selected);
    }
    if let Some(selected) = args.strip_prefix("topics own-goal-withdraw ") {
        // A session paused, cleared or completed its own goal in its console
        // without a Gateway turn: withdraw its goal sets still on their way.
        let fields: Vec<&str> = selected.split_whitespace().collect();
        let [chat, thread] = fields.as_slice() else {
            bail!("Expected topics own-goal-withdraw CHAT THREAD");
        };
        let cfg = routing::boxed_profile(&app.shared)?;
        anyhow::ensure!(cfg.human_id == human, "Owner mismatch");
        let key = crate::models::SessionKey::new(chat.parse()?, Some(thread.parse()?));
        let withdrawn = app
            .shared
            .store
            .cancel_pending_claude_goal_sets(key, human)?;
        return Ok(json!({"withdrawn": withdrawn.len()}));
    }
    if let Some(selected) = args.strip_prefix("topics console-output ") {
        use base64::Engine as _;
        let fields: Vec<&str> = selected.split_whitespace().collect();
        // An optional fifth field from newer forwarders describes the reply:
        // at=<UTC seconds it was produced>, first=<source of its first part>
        // (later parts of one long reply), prompt=1 (someone typed in the console),
        // steer=<correction>,session=<native session> (that correction's marked reply).
        let (chat, thread, source, text, meta) = match fields.as_slice() {
            [chat, thread, source, text] => (*chat, *thread, *source, *text, ""),
            [chat, thread, source, text, meta] => (*chat, *thread, *source, *text, *meta),
            _ => bail!("Expected topics console-output CHAT THREAD SOURCE BASE64_TEXT [META]"),
        };
        let meta = super::repetition_guard::ConsoleMeta::parse(meta)?;
        anyhow::ensure!(
            uuid::Uuid::parse_str(source).is_ok(),
            "Console output source must be a UUID"
        );
        let text = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(text)?)?;
        if let Some(steer) = meta.steer {
            let native = meta
                .session
                .context("A correction's reply needs its native session")?;
            anyhow::ensure!(text.len() <= 65536, "Correction reply is too long");
            let key = crate::models::SessionKey::new(chat.parse()?, Some(thread.parse()?));
            let (receipt, deliveries) = app.shared.store.recover_unsent_claude_correction(
                key,
                human,
                steer,
                native,
                source.parse()?,
                &text,
            )?;
            if receipt == crate::store::topic_publications::ConsoleReceipt::New {
                super::topic_publications::wake(app.shared.clone(), key);
                routing::publish_results(app, human, deliveries);
            }
            return Ok(
                serde_json::json!({"queued": receipt.retained(), "receipt": receipt.name()}),
            );
        }
        anyhow::ensure!(
            !text.trim().is_empty() && text.chars().count() <= 4000,
            "Console output must be 1-4000 characters"
        );
        let key = crate::models::SessionKey::new(chat.parse()?, Some(thread.parse()?));
        // A console looping outside any Gateway turn: the repeat is retained
        // but not published, and the console's forwarder is told to stop it.
        let guard =
            super::repetition_guard::observe_console(&app.shared, key, human, source, &text, &meta);
        let loop_stop = guard.open.map(|trip| serde_json::json!({"trip": trip}));
        if guard.suppress {
            return Ok(
                serde_json::json!({"queued": false, "suppressed": true, "receipt": "suppressed", "loop_stop": loop_stop}),
            );
        }
        let receipt = app
            .shared
            .store
            .topic_console_output(key, human, source, &text)?;
        if receipt.retained() {
            super::topic_publications::wake(app.shared.clone(), key);
        }
        let mut reply =
            serde_json::json!({"queued": receipt.retained(), "receipt": receipt.name()});
        if let Some(loop_stop) = loop_stop {
            reply["loop_stop"] = loop_stop;
        }
        return Ok(reply);
    }
    if let Some(selected) = args
        .strip_prefix("topics ")
        .filter(|rest| rest.starts_with("repetition") || rest.starts_with("loop-stop "))
    {
        return super::repetition_guard::owner_command(app, selected);
    }
    if args == "topics publications" {
        return app.shared.store.topic_publication_inventory(human);
    }
    if let Some(selected) = args.strip_prefix("topics notices ") {
        let mut fields = selected.split_whitespace();
        let native = fields.next().context("Native thread required")?;
        let after = fields.next().map(str::parse).transpose()?;
        if fields.next().is_some() {
            bail!("Expected topics notices NATIVE_THREAD [AFTER]");
        }
        return app
            .shared
            .store
            .thread_control_notices(human, native, after);
    }
    if let Some(selected) = args.strip_prefix("creation ") {
        return boxed(|| creation::owner_command(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("workflow ") {
        return boxed(|| workflows::owner_command(app, human, selected)).await;
    }
    if args == "general deliveries" {
        return general::owner_status(app, human);
    }
    if let Some(selected) = args.strip_prefix("general settle-uncertain ") {
        return general::settle(app, human, selected);
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input reconcile-general-original ") {
        let fields: Vec<_> = selected.split_whitespace().collect();
        let [chat, thread, input] = fields.as_slice() else {
            bail!("Expected input reconcile-general-original CHAT THREAD INPUT_UUID");
        };
        let cfg = routing::boxed_profile(&app.shared)?;
        let key = SessionKey::new(chat.parse()?, Some(thread.parse()?));
        anyhow::ensure!(
            cfg.human_id == human && key == cfg.entry(),
            "General owner mismatch"
        );
        anyhow::ensure!(
            Uuid::parse_str(input)?.to_string() == *input,
            "Expected exact input UUID"
        );
        let profile = cfg
            .general_claude(key)
            .context("General no longer uses Claude")?;
        let store = &app.shared.store;
        let target = store.general_unconfirmed_original(human, key, input)?;
        let proof = boxed(|| super::silence::console_control(
            profile,
            "--console-lifecycle",
            Some(json!({
                "action": "observe_original", "topicId": target.session.to_string(),
                "workspace": target.workspace, "sessionId": target.native,
                "inputId": input, "originalText": target.text, "attemptFinishedUnix": target.finished_unix
            })),
        ))
        .await?;
        if proof["state"] != "original_not_observed" {
            return Ok(
                json!({"state": "not_reconciled", "observation": proof["state"],
                "reason": proof["reason"], "replayed": false}),
            );
        }
        return store.reconcile_general_original_unsent(human, key, input, &target, &proof);
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("owner-action ") {
        return boxed(|| private_projection::owner(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("heartbeat ") {
        return boxed(|| heartbeat::owner(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("observer ") {
        return observer::owner_command(app, human, selected);
    }
    if let Some(selected) = args.strip_prefix("matrix ") {
        return boxed(|| matrix::owner(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("presentation ") {
        if selected.starts_with("part ") {
            let app = app.clone();
            let selected = selected.to_owned();
            return tokio::task::spawn_blocking(move || {
                presentation::owner_read(&app, human, &selected)
            })
            .await?;
        }
        return presentation::owner_read(app, human, selected);
    }
    if let Some(selected) = args.strip_prefix("requests ") {
        return boxed(|| conversation_requests::command(app, human, selected)).await;
    }
    if let Some(raw) = args.strip_prefix("input retain-codex-final ") {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Selection {
            local_turn: i64,
            native_thread: Uuid,
            native_turn: Uuid,
        }
        let selected: Selection = serde_json::from_str(raw)?;
        let native = selected.native_thread.to_string();
        let physical = selected.native_turn.to_string();
        app.shared.store.check_completed_codex_boundary(
            human,
            selected.local_turn,
            &native,
            &physical,
        )?;
        let observed = app
            .shared
            .codex
            .workflow_return_history(&native, &physical)
            .await?;
        let (inserted, settled) = app.shared.store.retain_completed_codex_final(
            human,
            selected.local_turn,
            &native,
            &physical,
            &observed,
        )?;
        return Ok(
            json!({"local_turn":selected.local_turn,"native_turn":physical,
            "new_canonical_finals":inserted,"settled_inputs":settled,"telegram_publication":false}),
        );
    }
    if let Some(raw) = args.strip_prefix("input recover-legacy-forward ") {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Recovery {
            chat_id: i64,
            thread_id: i64,
            message_id: i64,
            update_id: i64,
            native_session: Uuid,
        }
        let selected: Recovery = serde_json::from_str(raw)?;
        let key = SessionKey::new(selected.chat_id, Some(selected.thread_id));
        let (_, worker) = routing::portable_topic(&app.shared, key)
            .filter(|(engine, _)| *engine == crate::interaction::ForegroundEngine::Claude)
            .context("Selected topic has no current Claude route")?;
        let (instruction, fresh) = app.shared.store.recover_legacy_forward(
            human,
            key,
            selected.update_id,
            selected.message_id,
            selected.native_session,
            &worker.transport.source,
        )?;
        if fresh {
            boxed(|| routing::dispatch(app, &instruction.id, human)).await?;
        }
        let current = app
            .shared
            .store
            .interaction_instruction(&instruction.id, human)?
            .context("Recovery receipt unavailable")?;
        return Ok(
            json!({"instruction":current.id,"admitted":fresh,"phase":current.phase,
            "native_session":current.native_thread,"local_turn":current.local_turn}),
        );
    }
    if let Some(selected) = args.strip_prefix("input recover-retained-telegram ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        let (recovered, phase) =
            boxed(|| routing::recover_retained_telegram(app, human, &id)).await?;
        return Ok(json!({"instruction": id, "recovered": recovered, "phase": phase}));
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input recover-closed-claude-resident ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| {
            super::foreground::recover_claude_console(app, human, &id, "--closed-resident-outcome")
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input recover-claude-console ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| {
            super::foreground::recover_claude_console(app, human, &id, "--console-terminal-receipt")
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input recover-unreleased-claude-console ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| {
            super::foreground::recover_unreleased_claude_console(app, human, &id, false)
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input reconcile-claude-console-draft ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| {
            super::foreground::recover_unreleased_claude_console(app, human, &id, true)
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input recover-claude-console-correction ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained correction ID");
        return boxed(|| {
            super::foreground::recover_claude_console(
                app,
                human,
                &id,
                "--console-correction-receipt",
            )
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input reconcile-claude-console ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained correction ID");
        return boxed(|| {
            super::foreground::recover_claude_console(
                app,
                human,
                &id,
                "--console-unanswered-receipt",
            )
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input reconcile-claude-console-interrupt ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| {
            super::foreground::recover_claude_console(
                app,
                human,
                &id,
                "--console-interrupt-receipt",
            )
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input reconcile-claude-aborted-collector ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| {
            super::foreground::recover_claude_console(
                app,
                human,
                &id,
                "--aborted-collector-boundary",
            )
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input reconcile-claude-terminated-writer ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| {
            super::foreground::recover_claude_console(
                app,
                human,
                &id,
                "--terminated-writer-boundary",
            )
        })
        .await;
    }
    if let Some(selected) = args.strip_prefix("input late-originals ") {
        return boxed(|| super::late_originals::command(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("input circuit ") {
        if let Some(topic) = selected.strip_prefix("check ") {
            return boxed(|| super::silence::check_command(app, topic)).await;
        }
        return super::silence::command(app, selected);
    }
    if let Some(selected) = args.strip_prefix("input retire-unsent ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return app.shared.store.original_owner_retire_unsent(&id, human);
    }
    if let Some(selected) = args.strip_prefix("input delivery ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return delivery_status(app, human, &id);
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("input reconcile-claude-console-goal ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| {
            super::foreground::recover_claude_console(app, human, &id, "--console-goal-boundary")
        })
        .await;
    }
    #[cfg(target_os = "linux")]
    if let Some((selected, receipt)) = args
        .strip_prefix("input reconcile-claude-sdk-abort ")
        .map(|selected| (selected, "--sdk-topic-receipt"))
        .or_else(|| {
            args.strip_prefix("input reconcile-claude-sdk-quota ")
                .map(|selected| (selected, "--sdk-quota-receipt"))
        })
        .or_else(|| {
            args.strip_prefix("input reconcile-claude-console-quota ")
                .map(|selected| (selected, "--console-quota-receipt"))
        })
    {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return boxed(|| super::foreground::recover_claude_console(app, human, &id, receipt)).await;
    }
    if let Some(selected) = args.strip_prefix("input ") {
        // Boxed: the input command's future is large, and callers that await
        // this dispatcher inline (tests' block_on, owner routes) keep it off
        // their stack.
        return boxed(|| conversation_inputs::command(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("attach-active ") {
        return boxed(|| goals::attach_active(app, human, selected)).await;
    }
    if !app.shared.config.codex.shared_app_server {
        bail!(
            "Coordinated Stop requires the receiving shared native App Server; no replacement was started"
        );
    }
    if args == "all" {
        // A global Stop is a bounded transaction: it stops, holds for a
        // fixed window, resumes and verifies by itself, and reverts with an
        // alert when it cannot verify. It never waits for the human.
        let (op, _) = super::stop_transaction::start(
            app,
            human,
            &nonce.unwrap_or_else(|| Uuid::now_v7().to_string()),
            super::stop_transaction::PRODUCTION,
        )?;
        return Ok(public_status(app, &op));
    }
    if args == "restart" || args.starts_with("restart ") {
        let id = match args.strip_prefix("restart ") {
            Some(id) => id.trim().to_string(),
            None => app
                .shared
                .store
                .stop_latest(human)?
                .context("No Stop operation to restart")?,
        };
        let op = app.shared.store.stop_read(human, &id)?;
        if app.shared.store.stop_arm_restart(human, &id)? {
            boxed(|| maintenance_notice(app, &op, "before", "Restarting after coordinated Stop. Your active work will continue from retained history when the service returns.")).await;
        }
        let mut result = public_status(app, &op);
        result["restart"] = json!(
            app.shared
                .store
                .bot_state_value(&format!("stop_restart:{id}"))?
        );
        result["detail"] = json!(
            "One service-return continuation is authorized. This command does not restart the host or service."
        );
        return Ok(result);
    }
    if args == "release" || args.starts_with("release ") {
        let id = match args.strip_prefix("release ") {
            Some(id) => id.trim().to_string(),
            None => app
                .shared
                .store
                .stop_latest(human)?
                .context("No Stop operation to release")?,
        };
        let mut op = app.shared.store.stop_read(human, &id)?;
        let previous = op.phase.clone();
        if matches!(
            previous.as_str(),
            "resumed" | "resumed_with_failures" | "released" | "superseded"
        ) {
            return Ok(public_status(app, &op));
        }
        op.phase = "released".into();
        app.shared.store.stop_save(&op, &previous)?;
        wake_created_topic_inputs(app, &op);
        return Ok(public_status(app, &op));
    }
    if args == "status" {
        return match app.shared.store.stop_latest(human)? {
            Some(id) => Ok(public_status(app, &app.shared.store.stop_read(human, &id)?)),
            None => Ok(json!({"state":"no_operation"})),
        };
    }
    if args == "resume" {
        let id = app
            .shared
            .store
            .stop_latest(human)?
            .context("No Stop operation to resume")?;
        return boxed(|| resume(app, human, &id)).await;
    }
    if let Some(id) = args.strip_prefix("status ") {
        let op = app.shared.store.stop_read(human, id.trim())?;
        return Ok(public_status(app, &op));
    }
    if let Some(id) = args.strip_prefix("resume ") {
        return boxed(|| resume(app, human, id.trim())).await;
    }
    bail!(
        "Usage: /stop status ID | /stop resume ID | /stop restart ID | /stop release ID. Bare /stop stops this topic's turn; /stop all is disabled."
    )
}
/// The exact confirmation a socket client must carry for a global Stop.
pub(crate) use crate::control_client::{
    GLOBAL_STOP_CONFIRMATION, GLOBAL_STOP_DISABLED, GLOBAL_STOP_ENABLED,
};
/// Socket origins that attest a fresh human action (a terminal prompt or the
/// dashboard's confirmation dialog). Anything else is refused.
const GLOBAL_STOP_ORIGINS: [&str; 2] = ["human-terminal", "dashboard"];

/// A global Stop fences every owned conversation. On the owner socket, a bare
/// `all` once meant Stop to the receiver while callers read it as a listing;
/// on 2026-12-08 an agent probe sent it and held every conversation for 51
/// minutes. The socket therefore accepts a global Stop only with an explicit
/// confirmation, a client nonce and a human origin. Telegram `/stop all` is a
/// human message and does not use this path.
/// Every spelling of a global Stop request (`all`, `stop all`, any case or
/// surrounding whitespace).
/// `topics goal-rearm CHAT THREAD BASE64_CONDITION [GOAL_ID OFFSET]`: a console's native goal
/// needs a Gateway operation while no Gateway turn is open, so Gateway re-arms
/// the goal as a Gateway goal turn (its controller carries the goal's
/// authority) instead of pausing it.
fn goal_rearm(app: &App, human: i64, selected: &str) -> Result<Value> {
    // A console's native goal needs a Gateway operation while no Gateway
    // turn is open: re-arm the goal as a Gateway goal turn (its controller
    // carries the goal's authority) instead of pausing it.
    use base64::Engine as _;
    let fields: Vec<&str> = selected.split_whitespace().collect();
    let (chat, thread, condition, expected) = match fields.as_slice() {
        [chat, thread, condition] => (*chat, *thread, *condition, None),
        [chat, thread, condition, goal, offset] => (
            *chat,
            *thread,
            *condition,
            Some((Uuid::parse_str(goal)?, offset.parse::<u64>()?)),
        ),
        _ => bail!("Expected topics goal-rearm CHAT THREAD BASE64_CONDITION [GOAL_ID OFFSET]"),
    };
    let cfg = routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Owner mismatch");
    let key = crate::models::SessionKey::new(chat.parse()?, Some(thread.parse()?));
    anyhow::ensure!(key != cfg.entry(), "Expected an owned Claude work topic");
    let condition =
        String::from_utf8(base64::engine::general_purpose::STANDARD.decode(condition)?)?;
    let Some(next) = app
        .shared
        .store
        .claim_native_goal_rearm(&cfg, key, &condition, expected)?
    else {
        return Ok(json!({"rearmed": false, "reason": "held_or_pending"}));
    };
    tracing::info!(topic = key.thread_id, instruction = %next.id,
        "Native goal re-armed under a Gateway turn");
    // The shared recovery loop hands it to the writer, as Gateway goal rounds.
    app.shared.goal_recovery_wakeup.notify_one();
    Ok(json!({"rearmed": true, "instruction": next.id}))
}

/// Global Stop stays off on every route in production (`GLOBAL_STOP_ENABLED`)
/// until the bounded transaction has passed its fixture-Gateway journey and
/// the human turns it back on. Only a test on its own thread can open it.
fn global_stop_enabled() -> bool {
    #[cfg(test)]
    if GLOBAL_STOP_FIXTURE.with(|enabled| enabled.get()) {
        return true;
    }
    GLOBAL_STOP_ENABLED
}
#[cfg(test)]
thread_local! {
    /// Test-only: lets one fixture journey on this thread through the gate.
    pub(super) static GLOBAL_STOP_FIXTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn is_global_stop(args: &str) -> bool {
    let words = args.split_whitespace().collect::<Vec<_>>();
    matches!(words.as_slice(), [one] if one.eq_ignore_ascii_case("all"))
        || matches!(words.as_slice(), [stop, all] if stop.eq_ignore_ascii_case("stop") && all.eq_ignore_ascii_case("all"))
}
pub(crate) fn socket_global_stop_refusal(request: &Value) -> Option<String> {
    let command = request["command"].as_str().unwrap_or("").trim();
    if !is_global_stop(command) {
        return None;
    }
    if !global_stop_enabled() {
        return Some(GLOBAL_STOP_DISABLED.to_string());
    }
    let confirmed = request["confirm"].as_str() == Some(GLOBAL_STOP_CONFIRMATION);
    let origin = request["origin"]
        .as_str()
        .is_some_and(|origin| GLOBAL_STOP_ORIGINS.contains(&origin));
    let nonce = request["nonce"]
        .as_str()
        .is_some_and(|n| !n.trim().is_empty());
    (!(confirmed && origin && nonce)).then(|| {
        format!(
            "`{command}` is a coordinated global Stop of every owned conversation, not a listing. \
             Nothing was stopped. A global Stop requires a fresh explicit human request: Telegram \
             /stop all, the dashboard Stop dialog, or the terminal prompt of \
             `daimon-gateway --control CONFIG stop all`. Use `stop status` or `topics list DAYS` to read."
        )
    })
}

/// What a held conversation tells the human: which Stop holds it and how to
/// lift it. A hold is never silent.
pub(crate) fn held_notice(operation: Option<&str>) -> String {
    match operation {
        Some(id) => format!(
            "Coordinated Stop {id} holds this conversation. Your message is retained and was not sent to the model.\n\n\
             /stop release {id} lifts the hold now (nothing is resent; send your message again).\n\
             /stop resume {id} lifts it and continues the work that was active.\n\
             /stop status {id} shows the operation."
        ),
        None => "Coordinated Stop holds this conversation. Your message is retained and was not sent to the model. /stop status shows the operation; /stop release ID lifts the hold.".into(),
    }
}

fn public_status(app: &App, op: &StopOperation) -> Value {
    json!({"schema":"telecodex.session-control/v1","operation":op.id,"state":op.phase,"transaction":super::stop_transaction::status(app, &op.id),"scope":"this receiving provider's owned conversations","external_processes":"not certified by native turn status","subagents":"native descendants are enumerated and observed; recovery is delegated to the resumed parent, not claimed from queue admission","targets":op.targets.iter().map(|t|json!({"topic":t.key.thread_id,"state":t.phase,"detail":t.reason,"restart_notice":app.shared.store.bot_state_value(&notice_key(op,t,"before")).ok().flatten(),"return_notice":app.shared.store.bot_state_value(&notice_key(op,t,"after")).ok().flatten()})).collect::<Vec<_>>()})
}
fn notice_key(op: &StopOperation, t: &StopTarget, kind: &str) -> String {
    format!(
        "stop_notice:{}:{kind}:{}:{}",
        op.id, t.key.chat_id, t.key.thread_id
    )
}
async fn maintenance_notice(app: &App, op: &StopOperation, kind: &str, text: &str) {
    for t in op.targets.iter().filter(|t| t.was_busy || t.resume_goal) {
        if app.shared.store.stop_binding(op.human, t).is_err() {
            continue;
        }
        let key = notice_key(op, t, kind);
        if app
            .shared
            .store
            .bot_state_value(&key)
            .ok()
            .flatten()
            .is_some()
        {
            continue;
        }
        if app.shared.store.save_bot_state(&key, "attempted").is_err() {
            continue;
        }
        // No automatic resend after ambiguous Telegram delivery.
        let uncertain = tokio::time::timeout(
            Duration::from_secs(10),
            send_markdown_message(
                &app.shared.telegram,
                t.key.chat_id,
                Some(t.key.thread_id).filter(|id| *id != 0),
                text,
                None,
            ),
        )
        .await
        .map_or(true, |r| r.is_err());
        let _ = app.shared.store.save_bot_state(
            &key,
            if uncertain {
                "unconfirmed"
            } else {
                "delivered"
            },
        );
        if uncertain {
            tracing::warn!("Maintenance notice delivery unconfirmed; native history retained");
        }
    }
}
/// Consumes only an explicit, durable human maintenance request, once.
/// Ordinary startup does not install attention or resume arbitrary sessions.
pub(super) async fn recover_restart(app: App) -> Result<()> {
    let pending = app.shared.store.stop_claim_restarts()?;
    for (human, id) in pending {
        let op = app.shared.store.stop_read(human, &id)?;
        if op.phase != "stopped" {
            app.shared
                .store
                .save_bot_state(&format!("stop_restart:{id}"), "unconfirmed")?;
            continue;
        }
        maintenance_notice(&app,&op,"after","Service restarted after coordinated Stop. Resuming the work that was active; acceptance remains visible in /stop status.").await;
        let outcome = resume(&app, human, &id).await;
        app.shared.store.save_bot_state(
            &format!("stop_restart:{id}"),
            if outcome.is_ok() {
                "continuation_requested"
            } else {
                "unconfirmed"
            },
        )?;
        if outcome.is_err() {
            maintenance_notice(&app,&op,"failed","Service returned, but continuation could not be confirmed. Work remains retained; inspect /stop status before retrying.").await;
        }
    }
    Ok(())
}
pub(super) async fn run_stop(app: App, mut op: StopOperation) {
    // The caller receives the operation receipt before its own turn is stopped.
    sleep(Duration::from_millis(250)).await;
    for index in 0..op.targets.len() {
        let mut t = op.targets[index].clone();
        let result = stop_target(&app, &mut op, &mut t, index).await;
        if let Err(error) = result {
            t.phase = "unconfirmed".into();
            t.reason = error.to_string();
        }
        op.targets[index] = t;
        if app.shared.store.stop_save(&op, "stopping").is_err() {
            return;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let mut quiet = true;
        for index in 0..op.targets.len() {
            let mut t = op.targets[index].clone();
            if t.phase == "unconfirmed" {
                quiet = false;
                continue;
            }
            let observed = observe(&app, op.human, &t).await;
            match observed {
                Ok(true) => {
                    t.phase = "native_stopped".into();
                    t.reason="Selected native session and descendant inactivity observed; external processes remain uncertified.".into();
                }
                Ok(false) => {
                    quiet = false;
                    if t.physical.is_none()
                        && app
                            .shared
                            .store
                            .get_session(t.key)
                            .ok()
                            .flatten()
                            .is_some_and(|s| !s.busy)
                    {
                        if let Some(native) = &t.native {
                            if app
                                .shared
                                .codex
                                .native_activity(native)
                                .await
                                .ok()
                                .as_deref()
                                == Some("active")
                            {
                                match app.shared.codex.live_native_turn(native).await {
                                    Ok(Some(physical)) => {
                                        t.was_busy = true;
                                        t.physical = Some(physical.clone());
                                        op.targets[index] = t.clone();
                                        if app.shared.store.stop_save(&op, "stopping").is_err() {
                                            return;
                                        }
                                        if let Err(e) = app
                                            .shared
                                            .codex
                                            .interrupt_selected_turn(native, &physical)
                                            .await
                                        {
                                            t.phase = "unconfirmed".into();
                                            t.reason = e.to_string();
                                        }
                                    }
                                    _ => {
                                        t.phase = "unconfirmed".into();
                                        t.reason="Delayed physical execution could not be selected; fence retained".into();
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    quiet = false;
                    t.reason = e.to_string();
                }
            }
            op.targets[index] = t;
        }
        if quiet {
            op.phase = "stopped".into();
        } else if Instant::now() >= deadline {
            op.phase = "unconfirmed".into();
        }
        if app.shared.store.stop_save(&op, "stopping").is_err() {
            return;
        }
        if op.phase != "stopping" {
            return;
        }
        sleep(Duration::from_secs(1)).await;
    }
}
async fn stop_target(
    app: &App,
    op: &mut StopOperation,
    t: &mut StopTarget,
    index: usize,
) -> Result<()> {
    app.shared.store.stop_binding(op.human, t)?;
    // Portable work has its own local cancellation even when a retained Codex
    // thread is unreachable. The Codex goal still needs its own observation.
    let portable = app.shared.store.portable_turn_running(t.key, op.human)?;
    let portable_cancelled = portable && app.stop_session(t.key).await;
    t.was_busy |= portable_cancelled;
    let Some(native) = t.native.clone() else {
        if portable_cancelled || (!portable && app.stop_session(t.key).await) {
            t.was_busy = true;
            t.phase = "stop_requested".into();
            return Ok(());
        }
        if app.shared.store.get_session(t.key)?.is_some_and(|s| s.busy) {
            bail!("Native startup is still being resolved; fence retained");
        }
        t.phase = "native_stopped".into();
        return Ok(());
    };
    t.was_busy |= app.shared.codex.native_activity(&native).await? == "active";
    t.before = app.shared.codex.get_goal(&native).await?;
    t.phase = "stop_requested".into();
    op.targets[index] = t.clone();
    app.shared.store.stop_save(op, "stopping")?;
    let session = app
        .shared
        .store
        .get_session(t.key)?
        .context("Stop session disappeared")?;
    let captured = Arc::new(StdMutex::new(crate::codex::GoalStopSnapshot::default()));
    if goals::control_live(app, &session, GoalControl::Stop(captured.clone())).await? {
        let snapshot = captured
            .lock()
            .expect("goal stop snapshot mutex poisoned")
            .clone();
        t.before = snapshot.before;
        t.paused = snapshot.after;
        t.resume_goal =
            snapshot.was_staged || t.before.as_ref().is_some_and(|g| g.status == "active");
    } else {
        t.resume_goal = t.before.as_ref().is_some_and(|g| g.status == "active");
        t.paused = if t.resume_goal {
            Some(
                app.shared
                    .codex
                    .set_goal(&native, json!({"status":"paused"}))
                    .await?,
            )
        } else {
            t.before.clone()
        };
    }
    if t.resume_goal {
        let mut expected = t
            .before
            .clone()
            .context("Stopped goal definition missing")?;
        expected.status = t
            .paused
            .as_ref()
            .context("Goal pause missing")?
            .status
            .clone();
        if !t.paused.as_ref().is_some_and(|after| {
            expected.same_definition(after)
                && matches!(
                    after.status.as_str(),
                    "paused" | "complete" | "budgetLimited" | "usageLimited"
                )
        }) {
            bail!("Stopped goal changed; fence retained");
        }
    }
    op.targets[index] = t.clone();
    app.shared.store.stop_save(op, "stopping")?;
    app.shared.store.stop_binding(op.human, t)?;
    let local_codex_cancelled = !portable && app.stop_session(t.key).await;
    if !local_codex_cancelled && app.shared.codex.native_activity(&native).await? == "active" {
        let physical = app
            .shared
            .codex
            .live_native_turn(&native)
            .await?
            .context("Detached active turn could not be selected")?;
        t.physical = Some(physical.clone());
        op.targets[index] = t.clone();
        app.shared.store.stop_save(op, "stopping")?;
        app.shared.store.stop_binding(op.human, t)?;
        app.shared
            .codex
            .interrupt_selected_turn(&native, &physical)
            .await?;
    }
    t.children = app.shared.codex.native_descendants(&native).await?;
    op.targets[index] = t.clone();
    app.shared.store.stop_save(op, "stopping")?;
    for child in &t.children {
        if let Some(before) = app.shared.codex.get_goal(child).await? {
            t.child_goals.insert(child.clone(), before.clone());
            op.targets[index] = t.clone();
            app.shared.store.stop_save(op, "stopping")?;
            if before.status == "active" {
                t.was_busy = true;
                app.shared
                    .codex
                    .set_goal(child, json!({"status":"paused"}))
                    .await?;
                let after = app
                    .shared
                    .codex
                    .get_goal(child)
                    .await?
                    .context("Child goal pause unavailable")?;
                let mut expected = before;
                expected.status = "paused".into();
                if !after.same_definition(&expected) {
                    bail!("Child goal changed during Stop");
                }
            }
        }
        if app.shared.codex.native_activity(child).await? == "active" {
            t.was_busy = true;
            let physical = app
                .shared
                .codex
                .live_native_turn(child)
                .await?
                .context("Active child turn missing")?;
            app.shared
                .codex
                .interrupt_selected_turn(child, &physical)
                .await?;
        }
    }
    Ok(())
}
async fn observe(app: &App, human: i64, t: &StopTarget) -> Result<bool> {
    app.shared.store.stop_binding(human, t)?;
    if app.shared.store.get_session(t.key)?.is_some_and(|s| s.busy) {
        return Ok(false);
    }
    if let Some(native) = &t.native {
        let state = app.shared.codex.native_activity(native).await?;
        if !matches!(state.as_str(), "idle" | "notLoaded") {
            return Ok(false);
        }
        let children = app.shared.codex.native_descendants(native).await?;
        for child in children {
            if !matches!(
                app.shared.codex.native_activity(&child).await?.as_str(),
                "idle" | "notLoaded"
            ) || app
                .shared
                .codex
                .get_goal(&child)
                .await?
                .is_some_and(|g| g.status == "active")
            {
                return Ok(false);
            }
        }
        if app
            .shared
            .codex
            .get_goal(native)
            .await?
            .is_some_and(|g| g.status == "active")
        {
            return Ok(false);
        }
    }
    Ok(true)
}
pub(super) async fn resume(app: &App, human: i64, id: &str) -> Result<Value> {
    let mut op = app.shared.store.stop_read(human, id)?;
    if op.phase != "stopped" {
        bail!("Only an observed stopped operation can resume; inspect /stop status ID");
    }
    for t in &op.targets {
        if !observe(app, human, t).await? {
            bail!("Stop destination is no longer inactive");
        }
        if t.resume_goal && t.paused.as_ref().is_some_and(|g| g.status == "paused") {
            let now = app
                .shared
                .codex
                .get_goal(t.native.as_deref().context("Stop native binding missing")?)
                .await?;
            if !now
                .as_ref()
                .zip(t.paused.as_ref())
                .is_some_and(|(now, paused)| now.same_definition(paused))
                || app
                    .shared
                    .store
                    .bot_state_value(&goals::intent_key(t.key))?
                    .as_deref()
                    != Some(format!("stop:{}", op.id).as_str())
            {
                bail!("Paused goal changed; no continuation was submitted");
            }
        }
        if app
            .shared
            .store
            .bot_state_value(&format!(
                "native_writer_hold:{}:{}",
                t.key.chat_id, t.key.thread_id
            ))?
            .is_some()
        {
            bail!("Another maintenance operation still holds this destination");
        }
    }
    // Claim the finite resume before queuing anything. Restart does not retry it.
    op.phase = "resuming".into();
    for t in &mut op.targets {
        t.phase = "resume_intent".into();
    }
    app.shared.store.stop_save(&op, "stopped")?;
    for t in &op.targets {
        let result = resume_target(app, human, t, id).await;
        let phase = match result {
            Ok(true) => "resume_queued",
            Ok(false) => "resume_unchanged",
            Err(_) => "resume_unconfirmed",
        };
        record_resume_event(&app.shared, id, t.key, phase, None, None)?;
    }
    op = app.shared.store.stop_read(human, id)?;
    Ok(public_status(app, &op))
}

pub(super) fn record_resume_event(
    shared: &AppShared,
    operation: &str,
    target: SessionKey,
    phase: &str,
    local: Option<i64>,
    native: Option<&str>,
) -> Result<()> {
    let released = shared
        .store
        .stop_resume_event(operation, target, phase, local, native)?;
    telegram_ingress::wake_released_topics(shared, &released);
    Ok(())
}

pub(super) fn wake_created_topic_inputs(app: &App, operation: &StopOperation) {
    for target in &operation.targets {
        if let Err(error) = telegram_ingress::release_created_topic(app, target.key) {
            tracing::warn!(%error, "Created topic inputs remain retained after Stop release");
        }
    }
}
async fn resume_target(app: &App, human: i64, t: &StopTarget, id: &str) -> Result<bool> {
    app.shared.store.stop_binding(human, t)?;
    let session = app
        .shared
        .store
        .get_session(t.key)?
        .context("Resume session missing")?;
    if t.resume_goal {
        if t.paused.as_ref().is_none_or(|g| g.status != "paused") {
            return Ok(false);
        }
        let intent = Uuid::now_v7().to_string();
        app.shared
            .store
            .save_bot_state(&goals::intent_key(t.key), &intent)?;
        let activation = crate::codex::GoalActivation {
            intent,
            native_thread: session.codex_thread_id,
            expected: t.paused.clone(),
            objective: None,
            replace: false,
            attach_turn: None,
            conditional: None,
        };
        app.enqueue_stop_resume(TurnRequest {session_key:t.key,from_user_id:human,prompt:format!("Continue the native goal explicitly resumed by the human after coordinated Stop. Inspect retained history and completed effects before continuing. Recover unfinished subagent work through the native agent tools; the verified stopped descendants were {:?}; their prior goal states were {:?}. Use their native recovery surface to restore only formerly active, unchanged child goals. Do not claim a child resumed without its receipt.",t.children,t.child_goals.iter().map(|(id,g)|(id,&g.status)).collect::<Vec<_>>()),runtime_instructions:None,attachments:vec![],review_mode:None,override_search_mode:None},Some(activation),id).await?;
    } else if t.was_busy {
        app.enqueue_stop_resume(TurnRequest{session_key:t.key,from_user_id:human,prompt:format!("The human explicitly requested Resume after coordinated Stop. Continue the unfinished work from this native conversation's retained history. Inspect completed effects; do not replay prior input. Preserve previously paused or blocked goals. Recover unfinished subagent work using native agent tools; verified stopped descendants were {:?}; their prior goal states were {:?}. Restore only formerly active unchanged child goals through native recovery. Do not claim a child resumed without a receipt.",t.children,t.child_goals.iter().map(|(id,g)|(id,&g.status)).collect::<Vec<_>>()),runtime_instructions:None,attachments:vec![],review_mode:None,override_search_mode:None},None,id).await?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

#[cfg(unix)]
pub(super) async fn start_control_socket(
    app: App,
    inherited_owner: Option<tokio::net::UnixListener>,
) -> Result<()> {
    serve_control_socket(app, inherited_owner, super::control_places::Places::new()).await
}

#[cfg(unix)]
async fn serve_control_socket(
    app: App,
    inherited_owner: Option<tokio::net::UnixListener>,
    places: super::control_places::Places,
) -> Result<()> {
    use super::control_places::{self, TRANSFER};
    use tokio::io::AsyncWriteExt;
    let Some(config) = app.shared.config.session_control.clone() else {
        return Ok(());
    };
    let listener = match inherited_owner {
        Some(listener) => listener,
        None => crate::control_client::bind_owner(&config.socket_path).await?,
    };
    let uid = unsafe { libc::geteuid() };
    let telegram = app.shared.config.telegram.external_polling.then(|| {
        Arc::new(Mutex::new(super::telegram_ingress::TelegramGateway::new(
            app.clone(),
        )))
    });
    tokio::spawn(async move {
        while let Some(connection) = places.connection().await {
            let (mut stream, _) = match listener.accept().await {
                Ok(value) => value,
                Err(_) => break,
            };
            if !stream.peer_cred().is_ok_and(|cred| cred.uid() == uid) {
                continue;
            }
            let places = places.clone();
            let app = app.clone();
            let human = config.human_id;
            let telegram = telegram.clone();
            tokio::spawn(async move {
                let _connection = connection;
                let limit = if telegram.is_some() {
                    crate::tele_daimon::INGRESS_FRAME_LIMIT
                } else {
                    262144
                };
                let received = tokio::time::timeout(
                    TRANSFER,
                    control_places::receive(&stream, limit as usize),
                )
                .await;
                let request = match &received {
                    Ok(Ok(raw)) if !raw.is_empty() && (raw.len() as u64) < limit => {
                        Some(serde_json::from_slice::<Value>(raw))
                    }
                    _ => None,
                };
                let n = received.map_or(0, |raw| raw.map_or(0, |raw| raw.len() + 1));
                // Read, and only now a place: a client that sends nothing, or
                // does not take its answer, keeps none from the others, and
                // what cannot be served does not wait for one.
                let mut place = None;
                if let Some(Ok(request)) = &request {
                    place = if control_places::of_transport(request) {
                        places.transport().await
                    } else {
                        places.work().await
                    };
                    if place.is_none() && !control_places::reads_busy(request) {
                        // Its newline unread: reset, as it always was.
                        return;
                    }
                }
                control_places::settle(&stream);
                let reply = match request {
                    Some(Ok(_)) if place.is_none() => control_places::busy(),
                    Some(request) => {
                        match request {
                            Ok(v) if v.get("telegram_ingress").is_some() => {
                                let result = async {
                                    let gateway = telegram
                                        .as_ref()
                                        .context("External Telegram polling is disabled")?;
                                    anyhow::ensure!(
                                        v.as_object().is_some_and(|object| object.len() == 1),
                                        "Invalid ingress envelope"
                                    );
                                    let request =
                                        serde_json::from_value(v["telegram_ingress"].clone())
                                            .context(crate::tele_daimon::UNPARSED_INGRESS)?;
                                    gateway.lock().await.external(request).await
                                }
                                .await;
                                match result {
                                    Ok(value) => json!({"ok":true,"result":value}),
                                    Err(error) => json!({"ok":false,"error":error.to_string()}),
                                }
                            }
                            // The owner-socket binding of daimon.gateway-client/v1.
                            // Its answer is the bare v1 receipt or typed refusal.
                            Ok(v) if v.get("gateway_client").is_some() => {
                                let reply = match telegram.as_ref() {
                                    _ if v.as_object().is_none_or(|object| object.len() != 1) => {
                                        crate::tele_daimon::GatewayClientReply::refusal(
                                            "invalid_envelope",
                                            None,
                                        )
                                    }
                                    None => crate::tele_daimon::GatewayClientReply::refusal(
                                        "unavailable",
                                        None,
                                    ),
                                    Some(gateway) => {
                                        gateway
                                            .lock()
                                            .await
                                            .gateway_client(v["gateway_client"].clone())
                                            .await
                                    }
                                };
                                serde_json::to_value(reply).unwrap_or_else(
                                    |_| json!({"ok":false,"error":"Invalid client API reply"}),
                                )
                            }
                            Ok(v) if n <= 32768 && v.get("activity_telegram").is_some() => {
                                let result = async {
                                    anyhow::ensure!(
                                        v.as_object().is_some_and(|object| object.len() == 1),
                                        "Invalid Activity Telegram envelope"
                                    );
                                    let request =
                                        serde_json::from_value(v["activity_telegram"].clone())
                                            .context("Invalid Activity Telegram request")?;
                                    super::activity_telegram::project(&app, request).await
                                }
                                .await;
                                match result {
                                    Ok(value) => json!({"ok":true,"result":value}),
                                    Err(error) => json!({"ok":false,"error":error.to_string()}),
                                }
                            }
                            Ok(v) if n <= 262144 && v.get("sessions_telegram").is_some() => {
                                let result = async {
                                    let gateway = telegram
                                        .as_ref()
                                        .context("External Telegram polling is disabled")?;
                                    anyhow::ensure!(
                                        v.as_object().is_some_and(|object| object.len() == 1),
                                        "Invalid Sessions Telegram envelope"
                                    );
                                    let request =
                                        serde_json::from_value(v["sessions_telegram"].clone())
                                            .context("Invalid Sessions Telegram request")?;
                                    super::telegram_ingress::sessions_telegram(
                                        &app, human, gateway, request,
                                    )
                                    .await
                                }
                                .await;
                                match result {
                                    Ok(value) => json!({"ok":true,"result":value}),
                                    Err(error) => json!({"ok":false,"error":error.to_string()}),
                                }
                            }
                            Ok(v) if n <= 262144 => match socket_global_stop_refusal(&v) {
                                Some(refusal) => {
                                    tracing::warn!(
                                        "Refused an unconfirmed global Stop on the owner control socket"
                                    );
                                    json!({"ok":false,"error":refusal})
                                }
                                None => match command(
                                    &app,
                                    human,
                                    v["command"].as_str().unwrap_or(""),
                                    v["nonce"].as_str().map(str::to_string),
                                )
                                .await
                                {
                                    Ok(value) => json!({"ok":true,"result":value}),
                                    Err(error) => json!({"ok":false,"error":error.to_string()}),
                                },
                            },
                            _ => json!({"ok":false,"error":"Invalid control request"}),
                        }
                    }
                    _ => json!({"ok":false,"error":"Control request unavailable or oversized"}),
                };
                let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
                if bytes.len() > 262143 {
                    bytes = br#"{"ok":false,"error":"Control response exceeds receiving bound"}"#
                        .to_vec();
                }
                bytes.push(b'\n');
                drop(place);
                let _ = tokio::time::timeout(TRANSFER, stream.write_all(&bytes)).await;
            });
        }
    });
    Ok(())
}
#[cfg(not(unix))]
pub(super) async fn start_control_socket(app: App) -> Result<()> {
    if app.shared.config.session_control.is_some() {
        bail!("Owner-local session control requires Unix");
    }
    Ok(())
}

#[cfg(test)]
mod writer_hold_args_tests {
    use super::writer_hold_args;

    #[test]
    fn writer_hold_takes_exactly_a_verb_a_conversation_and_a_cutover() {
        let (verb, key, id) = writer_hold_args("acquire 160773344 352477 cutover-1829:x").unwrap();
        assert_eq!(
            (verb, key.chat_id, key.thread_id, id),
            ("acquire", 160773344, 352477, "cutover-1829:x")
        );
        assert_eq!(writer_hold_args("release -5 0 c").unwrap().0, "release");
        for refused in [
            "acquire 1 2",
            "drop 1 2 c",
            "acquire one 2 c",
            "release 1 2 c extra",
            "",
        ] {
            assert!(writer_hold_args(refused).is_err(), "{refused}");
        }
    }
}

#[cfg(test)]
mod rollout_args_tests {
    use super::rollout_args;

    #[test]
    fn rollout_begin_accepts_an_optional_window() {
        let id = "0190a5f2-8a4b-7c3d-9e1f-2a3b4c5d6e7f";
        let plain = format!("begin {id}");
        let (verb, parsed, window) = rollout_args(&plain).unwrap();
        assert_eq!(
            (verb, parsed.to_string().as_str(), window),
            ("begin", id, None)
        );
        let windowed = format!("begin {id} 600");
        let (verb, _, window) = rollout_args(&windowed).unwrap();
        assert_eq!((verb, window), ("begin", Some(600)));
        assert_eq!(rollout_args(&format!("status {id}")).unwrap().2, None);
        assert_eq!(rollout_args(&format!("cancel {id}")).unwrap().0, "cancel");
        for refused in [
            format!("status {id} 600"),
            format!("cancel {id} 600"),
            format!("begin {id} soon"),
            format!("begin {id} 60 extra"),
            "begin".to_owned(),
            "begin not-a-uuid".to_owned(),
        ] {
            assert!(rollout_args(&refused).is_err(), "{refused}");
        }
    }
}

#[cfg(test)]
mod global_stop_guard_tests {
    use super::*;

    #[test]
    fn bare_all_on_the_socket_is_refused_not_a_listing() {
        // The 2026-12-08 incident request, byte for byte.
        let probe = json!({"command":"all","nonce":null});
        let refusal = socket_global_stop_refusal(&probe).expect("must refuse");
        assert!(refusal.contains("Nothing was stopped"));
        for request in [
            json!({"command":"stop all","nonce":"n-1"}),
            json!({"command":"all","nonce":"n-1","confirm":GLOBAL_STOP_CONFIRMATION}),
            json!({"command":"all","nonce":"n-1","origin":"dashboard"}),
            json!({"command":"all","nonce":"","confirm":GLOBAL_STOP_CONFIRMATION,"origin":"dashboard"}),
            json!({"command":"all","confirm":GLOBAL_STOP_CONFIRMATION,"origin":"dashboard"}),
            json!({"command":"all","nonce":"n-1","confirm":GLOBAL_STOP_CONFIRMATION,"origin":"agent"}),
            json!({"command":"all","nonce":"n-1","confirm":"yes","origin":"dashboard"}),
        ] {
            assert!(socket_global_stop_refusal(&request).is_some(), "{request}");
        }
    }

    #[test]
    fn confirmed_human_origin_is_refused_while_disabled_and_other_commands_pass() {
        const { assert!(!GLOBAL_STOP_ENABLED) };
        for origin in ["dashboard", "human-terminal"] {
            for command in ["all", "stop all", " all ", "ALL", "Stop  All"] {
                let request = json!({"command":command,"nonce":"n-1","confirm":GLOBAL_STOP_CONFIRMATION,"origin":origin});
                let refusal = socket_global_stop_refusal(&request).expect("disabled");
                assert!(refusal.contains("Global Stop is disabled"), "{refusal}");
            }
        }
        for command in [
            "status",
            "release abc",
            "resume abc",
            "topics list 7",
            "input list 1 after",
        ] {
            assert!(socket_global_stop_refusal(&json!({"command":command,"nonce":null})).is_none());
        }
    }

    #[test]
    fn held_notice_names_the_stop_and_how_to_lift_it() {
        let text = held_notice(Some("01a253e9-dde6-7042-a62d-a4ce58e4d16c"));
        assert!(text.contains("/stop release 01a253e9-dde6-7042-a62d-a4ce58e4d16c"));
        assert!(text.contains("/stop resume 01a253e9-dde6-7042-a62d-a4ce58e4d16c"));
        assert!(held_notice(None).contains("/stop release"));
    }
}

#[cfg(all(test, unix))]
mod control_socket_tests {
    use super::super::control_places::Places;
    use super::*;
    use std::path::PathBuf;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;

    async fn served(places: Places) -> (tempfile::TempDir, tempfile::NamedTempFile, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = root.path().join("owner.sock");
        let (mut app, db) = super::super::tests::sample_app();
        Arc::get_mut(&mut app.shared)
            .unwrap()
            .config
            .session_control = Some(crate::config::SessionControlConfig {
            socket_path: socket.clone(),
            human_id: 100,
        });
        serve_control_socket(app, None, places).await.unwrap();
        (root, db, socket)
    }

    /// What a client that writes `request` reads, to the end.
    async fn asked(socket: &std::path::Path, request: &[u8]) -> std::io::Result<String> {
        let mut stream = UnixStream::connect(socket).await?;
        stream.write_all(request).await?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await?;
        Ok(answer)
    }

    /// Review of #1935: earlier clients take any `ok: false` for final and ask
    /// again on a reset. Busy is said only to one that says it reads it.
    #[tokio::test]
    async fn a_busy_socket_resets_the_clients_that_do_not_read_busy() {
        let places = Places::of(0, Duration::from_secs(4));
        let (_root, _db, socket) = served(places.clone()).await;
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(places.work().await.unwrap());
        }
        let command = json!({"command":"topics list 1","nonce":null});
        let mut long = command.clone();
        long["padding"] = json!("x".repeat(200_000));
        let envelope = json!({"sessions_telegram":{"operation":"status"}});
        for earlier in [&command, &long, &envelope] {
            let error = asked(&socket, format!("{earlier}\n").as_bytes())
                .await
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
        }
        let mut current = command.clone();
        current["accepts"] = json!(["busy"]);
        let answer = asked(&socket, format!("{current}\n").as_bytes()).await;
        let answer: Value = serde_json::from_str(&answer.unwrap()).unwrap();
        assert_eq!(
            (&answer["ok"], &answer["busy"]),
            (&json!(false), &json!(true))
        );
        // This release's client, in the words the callers of earlier ones know.
        let error = crate::control_client::request(&socket, command.clone())
            .await
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("Connection reset"),
            "{error:?}"
        );
        // What cannot be served is answered, and waits for no place.
        let answer = asked(&socket, b"not json\n").await.unwrap();
        assert!(answer.contains("Invalid control request"), "{answer}");
        held.clear();
        let answer = asked(&socket, format!("{command}\n").as_bytes()).await;
        assert!(answer.unwrap().contains("\"ok\":true"));
    }

    /// #1928: past four connections the socket dropped the rest unread. With
    /// eight clients that send nothing and eight that never read an answer,
    /// twenty more at once are all answered, before the silent ones time out.
    #[tokio::test]
    async fn more_than_four_clients_at_once_are_all_answered() {
        let (_root, _db, socket) = served(Places::new()).await;
        let request = b"{\"command\":\"topics list 1\"}\n";
        let started = std::time::Instant::now();
        let mut idle = Vec::new();
        for n in 0..16 {
            let mut stream = UnixStream::connect(&socket).await.unwrap();
            if n % 2 == 1 {
                stream.write_all(request).await.unwrap();
            }
            idle.push(stream);
        }
        let clients: Vec<_> = (0..20)
            .map(|_| {
                let socket = socket.clone();
                tokio::spawn(async move {
                    let mut stream = UnixStream::connect(&socket).await.unwrap();
                    stream.write_all(request).await.unwrap();
                    let mut answer = String::new();
                    BufReader::new(stream).read_line(&mut answer).await.unwrap();
                    serde_json::from_str::<Value>(&answer).unwrap()
                })
            })
            .collect();
        for client in clients {
            let answer = client.await.unwrap();
            assert_eq!(answer["ok"], true, "{answer}");
        }
        assert!(started.elapsed() < Duration::from_secs(4));
        // One that sends nothing is told so, not reset.
        let mut answer = String::new();
        BufReader::new(idle.remove(0))
            .read_line(&mut answer)
            .await
            .unwrap();
        assert!(answer.contains("Control request unavailable"), "{answer}");
    }
}
