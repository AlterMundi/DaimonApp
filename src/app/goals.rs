//! Explicit native goal commands. Widgets are limited to edit and replacement.
use super::*;
use crate::codex::{GoalActivation, GoalControl, NativeGoal};
use serde_json::json;

const USAGE: &str = "Usage: /goal [<objective>|clear|edit [<objective>]|pause|resume]";
const EDIT_TITLE: &str = "Edit native goal";
const TTL: Duration = Duration::from_secs(15 * 60);

/// Owner-local subscription to one existing physical writer. This is not Resume:
/// there is no kickoff, goal mutation or replay if the selected turn has ended.
pub(super) async fn attach_active(app: &App, human: i64, args: &str) -> Result<serde_json::Value> {
    let fields: Vec<_> = args.split_whitespace().collect();
    if fields.len() != 4 || !app.shared.config.codex.shared_app_server {
        bail!(
            "Usage: attach-active CHAT TOPIC NATIVE_THREAD NATIVE_TURN (shared native server required)"
        );
    }
    let key = SessionKey::new(fields[0].parse()?, Some(fields[1].parse()?));
    let native = fields[2];
    let physical = fields[3];
    app.shared
        .store
        .validate_owned_binding(key, human, native)?;
    if app.shared.store.stop_fenced(key)? || app.shared.store.maintenance_writer_held(key)? {
        bail!("Selected writer is held; attachment does not release maintenance or Stop");
    }
    if app
        .shared
        .config
        .tribu
        .as_ref()
        .is_some_and(|p| p.key() == key)
        && app
            .shared
            .store
            .tribu_native_writer_held(key, native, physical)?
    {
        bail!("Bounded I/O work requires its retained deadline/reconciliation route");
    }
    if app
        .workers
        .lock()
        .await
        .get(&key)
        .is_some_and(|w| w.cancel.lock().expect("cancel mutex poisoned").is_some())
    {
        bail!("This receiving process already has a worker for the selected session");
    }
    let observed_intent = app.shared.store.bot_state_value(&intent_key(key))?;
    let expected = app.shared.codex.get_goal(native).await?;
    if app.shared.codex.live_native_turn(native).await?.as_deref() != Some(physical) {
        bail!("Selected native writer changed or completed; no turn started");
    }
    app.shared
        .store
        .validate_owned_binding(key, human, native)?;
    let intent = Uuid::now_v7().to_string();
    {
        // Metadata awaits cannot let observation supersede a newly queued human
        // goal command. Hold local admission while comparing the retained intent.
        let workers = app.workers.lock().await;
        if workers
            .get(&key)
            .is_some_and(|w| w.cancel.lock().expect("cancel mutex poisoned").is_some())
            || !app
                .shared
                .store
                .claim_collector_intent(key, observed_intent.as_deref(), &intent)?
        {
            bail!("Newer session work or goal control superseded collector attachment");
        }
    }
    let activation = GoalActivation {
        intent,
        native_thread: Some(native.to_string()),
        expected,
        objective: None,
        replace: false,
        attach_turn: Some(physical.to_string()),
        conditional: None,
    };
    app.enqueue_goal_turn(
        TurnRequest {
            session_key: key,
            from_user_id: human,
            prompt: "Owner-local collector attachment; no new native input.".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        },
        if key.chat_id < 0 {
            "supergroup"
        } else {
            "private"
        },
        Some(activation),
    )
    .await?;
    Ok(
        json!({"state":"attachment_queued","native_thread":native,"native_turn":physical,
        "detail":"Admission is not attachment or result delivery; inspect the retained native execution. No kickoff or goal mutation is permitted."}),
    )
}

#[derive(Clone)]
pub(super) struct PendingGoalControl {
    key: SessionKey,
    requester: i64,
    message_id: i64,
    created: Instant,
    native_thread: String,
    expected: NativeGoal,
    objective: Option<String>,
}
impl PendingGoalControl {
    fn matches(&self, message: &Message, requester: i64) -> bool {
        self.key == SessionKey::new(message.chat.id, message.message_thread_id)
            && self.requester == requester
            && self.created.elapsed() < TTL
    }
}
fn summary(goal: &NativeGoal) -> String {
    let seconds = goal.time_used_seconds.max(0);
    let mut text = format!(
        "Goal: {}\n\nObjective: {}\n\nTime used: {}h {}m {}s\nTokens used: {}",
        goal.status,
        goal.objective,
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        goal.tokens_used
    );
    if let Some(budget) = goal.token_budget {
        text.push_str(&format!("\nToken budget: {budget}"));
    }
    text.push_str("\n\n/goal edit · /goal clear");
    match goal.status.as_str() {
        "active" => text.push_str(" · /goal pause"),
        "paused" | "blocked" | "usageLimited" | "complete" | "budgetLimited"
            if !goal.budget_exhausted() =>
        {
            text.push_str(" · /goal resume")
        }
        _ => {}
    }
    if goal.budget_exhausted() {
        text.push_str("\nToken budget exhausted; resume and objective edits do not reset usage.");
    }
    text
}
fn objective_arg(args: &str) -> Option<&str> {
    args.strip_prefix("edit ")
        .map(str::trim)
        .filter(|v| !v.is_empty())
}
fn goal_hint(objective: &str) -> String {
    let text: String = objective.chars().take(200).collect();
    if objective.chars().count() > 200 {
        format!("{text}…")
    } else {
        text
    }
}

pub(super) const ARBITER_GOAL_REFUSAL: &str =
    "Goal and loop control are refused on a consult-only arbiter topic.";

/// Consult-only arbiter topics never take a goal or loop, from any surface.
pub(super) fn arbiter_goal_refused(shared: &AppShared, key: SessionKey) -> bool {
    shared
        .config
        .interaction
        .as_ref()
        .is_some_and(|cfg| cfg.arbiter(key).is_some())
}

/// Owner-configured wall-clock cap of one arbiter turn, if any.
pub(super) fn arbiter_turn_cap(shared: &AppShared, key: SessionKey) -> Option<std::time::Duration> {
    shared
        .config
        .interaction
        .as_ref()
        .and_then(|cfg| cfg.arbiter(key))
        .and_then(|policy| policy.max_turn_minutes)
        .map(|minutes| std::time::Duration::from_secs(u64::from(minutes) * 60))
}

/// Stop an arbiter turn at its cap through the same cancellation a paired
/// stop order uses. The caller aborts the returned task when the turn ends.
pub(super) fn arbiter_turn_deadline(
    shared: &AppShared,
    key: SessionKey,
    cancel: &tokio_util::sync::CancellationToken,
) -> Option<tokio::task::JoinHandle<()>> {
    let cap = arbiter_turn_cap(shared, key)?;
    let cancel = cancel.clone();
    Some(tokio::spawn(async move {
        tokio::time::sleep(cap).await;
        tracing::warn!(
            chat = key.chat_id,
            topic = key.thread_id,
            minutes = cap.as_secs() / 60,
            "Arbiter turn reached its time cap; stopping it"
        );
        cancel.cancel();
    }))
}

pub(super) fn portable_goal_unavailable(
    shared: &AppShared,
    key: SessionKey,
) -> Option<&'static str> {
    if super::general::claude(shared, key).is_some() {
        return Some(crate::interaction::ForegroundEngine::Claude.name());
    }
    super::routing::portable_topic(shared, key).map(|(engine, _)| engine.name())
}

pub(super) async fn handle_command(
    app: &App,
    message: &Message,
    requester: i64,
    args: &str,
) -> Result<()> {
    match command(app, message, requester, args).await {
        Err(error) => {
            app.send_plain_status(message.chat.id,message.message_thread_id,
                &format!("Goal command failed: {error:#}\nInspect /goal before retrying an unconfirmed change.")).await?;
        }
        Ok(())
            if !args.is_empty()
                && args != "edit"
                && !is_primary_forum_dashboard(
                    &app.shared.config,
                    &message.chat,
                    message.message_thread_id,
                ) =>
        {
            let key = SessionKey::new(message.chat.id, message.message_thread_id);
            // The human's own /goal overrides any goal a session set.
            if !arbiter_goal_refused(&app.shared, key)
                && portable_goal_unavailable(&app.shared, key).is_none()
            {
                super::session_goal::record_human(
                    &app.shared,
                    key,
                    super::session_goal::human_action(args.strip_prefix("edit ").unwrap_or(args)),
                );
            }
        }
        Ok(()) => {}
    }
    Ok(())
}
async fn command(app: &App, message: &Message, requester: i64, args: &str) -> Result<()> {
    if is_primary_forum_dashboard(&app.shared.config, &message.chat, message.message_thread_id) {
        return app
            .send_plain_status(
                message.chat.id,
                message.message_thread_id,
                "Open a work topic to use /goal.",
            )
            .await;
    }
    let key = SessionKey::new(message.chat.id, message.message_thread_id);
    if arbiter_goal_refused(&app.shared, key) {
        return app
            .send_plain_status(key.chat_id, message.message_thread_id, ARBITER_GOAL_REFUSAL)
            .await;
    }
    if portable_goal_unavailable(&app.shared, key).is_some() {
        return app
            .send_plain_status(
                key.chat_id,
                message.message_thread_id,
                "Goal controls are not connected for this session's harness yet.",
            )
            .await;
    }
    let session = app.ensure_resolved_session(key, requester)?;
    let current = match session.codex_thread_id.as_deref() {
        Some(thread) => app.shared.codex.get_goal(thread).await?,
        None => None,
    };
    match args {
        "" => {
            app.send_plain_status(
                key.chat_id,
                message.message_thread_id,
                &current
                    .as_ref()
                    .map(summary)
                    .unwrap_or_else(|| format!("No goal currently set.\n\n{USAGE}")),
            )
            .await
        }
        "clear" => {
            revoke_queued(app, key)?;
            if control_live(app, &session, GoalControl::Clear).await? {
                app.shared
                    .pending_goal_controls
                    .lock()
                    .await
                    .retain(|_, p| p.key != key);
                return app
                    .send_plain_status(message.chat.id, message.message_thread_id, "Goal cleared.")
                    .await;
            }
            let cleared = if let Some(thread) = session.codex_thread_id.as_deref() {
                app.shared.codex.clear_goal(thread).await?
            } else {
                false
            };
            app.shared
                .pending_goal_controls
                .lock()
                .await
                .retain(|_, p| p.key != key);
            app.send_plain_status(
                key.chat_id,
                message.message_thread_id,
                if cleared {
                    "Goal cleared."
                } else {
                    "No goal to clear."
                },
            )
            .await
        }
        "pause" => {
            revoke_queued(app, key)?;
            if control_live(app, &session, GoalControl::Pause).await? {
                let goal = app
                    .shared
                    .codex
                    .get_goal(
                        session
                            .codex_thread_id
                            .as_deref()
                            .context("native goal binding missing")?,
                    )
                    .await?
                    .context("No goal currently set")?;
                return app
                    .send_plain_status(message.chat.id, message.message_thread_id, &summary(&goal))
                    .await;
            }
            let thread = session
                .codex_thread_id
                .as_deref()
                .context("No goal currently set")?;
            let goal = app
                .shared
                .codex
                .set_goal(thread, json!({"status":"paused"}))
                .await?;
            app.send_plain_status(key.chat_id, message.message_thread_id, &summary(&goal))
                .await
        }
        "resume" => {
            let goal = current.context("No goal currently set")?;
            goal.ensure_resumable()?;
            activate(app, message, requester, &session, Some(goal), None, false).await
        }
        "edit" => {
            let goal = current.context("No goal currently set")?;
            let text = format!(
                "{EDIT_TITLE}\n\n{}\n\nReply to this message with the new objective. Ordinary messages keep steering. Cancel by ignoring this prompt; it expires in 15 minutes.",
                goal_hint(&goal.objective)
            );
            let outgoing = SendMessage::html(
                key.chat_id,
                message.message_thread_id,
                html_escape::encode_safe(&text).to_string(),
            );
            let receipt = app.shared.telegram.send_force_reply(outgoing).await?;
            remember(app, &receipt, requester, goal, None).await
        }
        _ => {
            if let Some(objective) = objective_arg(args) {
                edit(
                    app,
                    message,
                    requester,
                    &session,
                    current.context("No goal currently set")?,
                    objective,
                )
                .await
            } else {
                let mut objective = args.to_string();
                // Text documents can hold objectives beyond Telegram's message limit.
                if message.document.is_some() {
                    let attachments = app.download_attachments(message, &session).await?;
                    for attachment in &attachments {
                        if attachment.kind != AttachmentKind::Text {
                            bail!(
                                "Goal documents must be text files; resend an ordinary attachment separately."
                            );
                        }
                        if fs::metadata(&attachment.path)?.len() > 1024 * 1024 {
                            bail!("Goal objective text files are limited to 1 MiB.");
                        }
                        objective.push_str("\n\n");
                        objective.push_str(&fs::read_to_string(&attachment.path)?);
                    }
                }
                if let Some(goal) = current.clone().filter(|g| g.status != "complete") {
                    let token = Uuid::now_v7().simple().to_string();
                    let mut outgoing=SendMessage::html(key.chat_id,message.message_thread_id,
                        html_escape::encode_safe(&format!("Replace the current goal?\n\nNew objective: {}\n\nReplacement starts fresh accounting. Use /goal edit to preserve it.",goal_hint(&objective))).to_string());
                    outgoing.reply_markup = Some(InlineKeyboardMarkup {
                        inline_keyboard: vec![vec![
                            InlineKeyboardButton {
                                text: "Replace goal".into(),
                                callback_data: Some(format!("goal:{token}:replace")),
                                url: None,
                            },
                            InlineKeyboardButton {
                                text: "Cancel".into(),
                                callback_data: Some(format!("goal:{token}:cancel")),
                                url: None,
                            },
                        ]],
                    });
                    let receipt = app.shared.telegram.send_message(outgoing).await?;
                    remember_token(app, &receipt, requester, goal, Some(objective), token).await
                } else {
                    let replacement = current;
                    let replace = replacement.is_some();
                    activate(
                        app,
                        message,
                        requester,
                        &session,
                        replacement,
                        Some(objective),
                        replace,
                    )
                    .await
                }
            }
        }
    }
}
async fn remember(
    app: &App,
    message: &Message,
    requester: i64,
    goal: NativeGoal,
    objective: Option<String>,
) -> Result<()> {
    remember_token(
        app,
        message,
        requester,
        goal,
        objective,
        Uuid::now_v7().simple().to_string(),
    )
    .await
}
async fn remember_token(
    app: &App,
    message: &Message,
    requester: i64,
    goal: NativeGoal,
    objective: Option<String>,
    token: String,
) -> Result<()> {
    let key = SessionKey::new(message.chat.id, message.message_thread_id);
    let current = app
        .shared
        .store
        .get_session(key)?
        .context("goal destination session missing")?;
    if message.from.as_ref().map(|u| u.id) != Some(app.shared.bot_id)
        || current.codex_thread_id.as_deref() != Some(goal.thread_id.as_str())
    {
        bail!("goal control delivery did not confirm its destination");
    }
    let mut controls = app.shared.pending_goal_controls.lock().await;
    controls.retain(|_, p| p.created.elapsed() < TTL);
    if controls.len() >= 64 {
        bail!("too many pending goal controls; use /goal edit <objective> instead");
    }
    controls.insert(
        token,
        PendingGoalControl {
            key,
            requester,
            message_id: message.message_id,
            created: Instant::now(),
            native_thread: goal.thread_id.clone(),
            expected: goal,
            objective,
        },
    );
    Ok(())
}
async fn revalidate(app: &App, p: &PendingGoalControl) -> Result<crate::models::SessionRecord> {
    let session = app.ensure_resolved_session(p.key, p.requester)?;
    if session.codex_thread_id.as_deref() != Some(p.native_thread.as_str()) {
        bail!("The topic's native session changed. Open /goal again.");
    }
    let goal = app
        .shared
        .codex
        .get_goal(&p.native_thread)
        .await?
        .context("The goal was cleared. Open /goal again.")?;
    if !goal.same_definition(&p.expected) {
        bail!("The goal changed. Open /goal again.");
    }
    Ok(session)
}
async fn edit(
    app: &App,
    message: &Message,
    requester: i64,
    session: &crate::models::SessionRecord,
    expected: NativeGoal,
    objective: &str,
) -> Result<()> {
    let objective = materialize(app, objective)?;
    if expected.edited_status() == "active" {
        activate(
            app,
            message,
            requester,
            session,
            Some(expected),
            Some(objective),
            false,
        )
        .await
    } else {
        let goal=app.shared.codex.set_goal(&expected.thread_id,json!({"objective":objective,"status":expected.edited_status(),"tokenBudget":expected.token_budget})).await?;
        app.send_plain_status(message.chat.id, message.message_thread_id, &summary(&goal))
            .await
    }
}
async fn activate(
    app: &App,
    message: &Message,
    requester: i64,
    session: &crate::models::SessionRecord,
    expected: Option<NativeGoal>,
    objective: Option<String>,
    replace: bool,
) -> Result<()> {
    if app.shared.store.stop_fenced(session.key)? {
        bail!("Coordinated Stop holds this goal; no activation submitted");
    }
    let objective = objective
        .as_deref()
        .map(|s| materialize(app, s))
        .transpose()?;
    // A worker is already subscribed during live work. Metadata changes do not
    // interrupt its current turn; its event loop follows native continuation.
    let attached = app
        .workers
        .lock()
        .await
        .get(&session.key)
        .and_then(|w| w.steer.lock().expect("steer mutex poisoned").clone());
    if let Some(attached) = attached {
        let activation = GoalActivation {
            intent: Uuid::now_v7().to_string(),
            native_thread: session.codex_thread_id.clone(),
            expected,
            objective,
            replace,
            attach_turn: None,
            conditional: None,
        };
        let (response, ack) = oneshot::channel();
        attached.sender.send(CodexSteerRequest{tool_output:None,observation:None, images:vec![], admission_check: None,client_message_id:None,text:String::new(),goal:Some(GoalControl::Activate(Box::new(activation))),response})
            .map_err(|_|anyhow!("The goal subscriber just finished. Inspect /goal and request the change again; it was not queued."))?;
        match tokio::time::timeout(Duration::from_secs(12), ack).await {
            Ok(Ok(Ok(_))) => {}
            Ok(Ok(Err(error))) => bail!("Native goal update was not confirmed: {error:?}"),
            _ => bail!(
                "Native goal update acknowledgment unavailable; inspect /goal before retrying"
            ),
        }
        let goal = app
            .shared
            .codex
            .get_goal(
                session
                    .codex_thread_id
                    .as_deref()
                    .context("native goal binding missing")?,
            )
            .await?;
        app.send_plain_status(
            message.chat.id,
            message.message_thread_id,
            &goal
                .as_ref()
                .map(summary)
                .unwrap_or_else(|| "Goal already completed or cleared.".into()),
        )
        .await
    } else {
        if !app
            .ensure_codex_authenticated(message.chat.id, message.message_thread_id)
            .await?
        {
            return Ok(());
        }
        let intent = Uuid::now_v7().to_string();
        app.shared
            .store
            .save_bot_state(&intent_key(session.key), &intent)?;
        let activation = GoalActivation {
            intent,
            native_thread: session.codex_thread_id.clone(),
            expected,
            objective,
            replace,
            attach_turn: None,
            conditional: None,
        };
        let prompt="Continue the native goal requested by the human. Use its native state and account for progress there.".to_string();
        app.enqueue_goal_turn(
            TurnRequest {
                session_key: session.key,
                from_user_id: requester,
                prompt,
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            },
            &message.chat.kind,
            Some(activation),
        )
        .await?;
        app.send_plain_status(message.chat.id,message.message_thread_id,"Starting native goal work. /goal shows its state; /goal pause stops continuation and /goal clear removes it. Neither interrupts a turn already running.").await
    }
}
fn materialize(app: &App, objective: &str) -> Result<String> {
    let objective = objective.trim();
    if objective.is_empty() {
        bail!("A goal objective cannot be empty");
    }
    if objective.chars().count() <= 4000 {
        return Ok(objective.to_string());
    }
    let root = app
        .shared
        .config
        .db_path
        .parent()
        .context("database has no private storage parent")?
        .join("goals");
    fs::create_dir_all(&root)?;
    if fs::symlink_metadata(&root)?.file_type().is_symlink() {
        bail!("goal storage cannot be a symlink");
    }
    let directory = root.join(Uuid::now_v7().to_string());
    fs::create_dir(&directory)?;
    let path = directory.join("objective.txt");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    fs::write(&path, objective)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(format!(
        "Read the complete goal objective at {} before continuing.",
        path.display()
    ))
}
pub(super) async fn handle_edit_reply(
    app: &App,
    message: &Message,
    requester: i64,
    text: &str,
) -> Result<bool> {
    let Some(reply) = message.reply_to_message.as_ref() else {
        return Ok(false);
    };
    if reply.from.as_ref().map(|u| u.id) != Some(app.shared.bot_id) {
        return Ok(false);
    }
    let control = {
        app.shared
            .pending_goal_controls
            .lock()
            .await
            .iter()
            .find(|(_, p)| {
                p.objective.is_none()
                    && p.message_id == reply.message_id
                    && p.matches(message, requester)
            })
            .map(|(t, p)| (t.clone(), p.clone()))
    };
    let Some((token, p)) = control else {
        if reply
            .text
            .as_deref()
            .is_some_and(|s| s.starts_with(EDIT_TITLE))
        {
            app.send_plain_status(message.chat.id,message.message_thread_id,"This goal editor expired or belongs to another user/topic. Open /goal edit again. No turn was started.").await?;
            return Ok(true);
        }
        return Ok(false);
    };
    if text.starts_with('/') {
        return Ok(false);
    }
    let result = async {
        if text.trim().is_empty()
            || message.document.is_some()
            || !message.photo.is_empty()
            || message.sticker.is_some()
        {
            bail!("Reply to the goal editor with a text objective.");
        }
        let session = revalidate(app, &p).await?;
        edit(app, message, requester, &session, p.expected, text).await
    }
    .await;
    if result.is_ok() {
        app.shared.pending_goal_controls.lock().await.remove(&token);
    }
    if let Err(e) = result {
        app.send_plain_status(
            message.chat.id,
            message.message_thread_id,
            &format!("Goal edit failed: {e:#}"),
        )
        .await?;
    }
    Ok(true)
}
pub(super) async fn handle_callback(
    app: &App,
    message: &Message,
    requester: i64,
    data: &str,
) -> Result<bool> {
    let Some(rest) = data.strip_prefix("goal:") else {
        return Ok(false);
    };
    let (token, action) = rest.split_once(':').unwrap_or((rest, ""));
    let control = app
        .shared
        .pending_goal_controls
        .lock()
        .await
        .get(token)
        .cloned();
    let Some(p) = control.filter(|p| {
        p.matches(message, requester) && p.message_id == message.message_id && p.objective.is_some()
    }) else {
        app.send_plain_status(
            message.chat.id,
            message.message_thread_id,
            "This goal control expired or belongs to another user/topic. Open /goal again.",
        )
        .await?;
        return Ok(true);
    };
    if !matches!(action, "cancel" | "replace") {
        return Ok(true);
    }
    app.shared.pending_goal_controls.lock().await.remove(token);
    let result = async {
        if action == "cancel" {
            return app
                .send_plain_status(
                    message.chat.id,
                    message.message_thread_id,
                    "Goal replacement cancelled.",
                )
                .await;
        }
        let session = revalidate(app, &p).await?;
        activate(
            app,
            message,
            requester,
            &session,
            Some(p.expected),
            p.objective,
            true,
        )
        .await
    }
    .await;
    if let Err(e) = result {
        app.send_plain_status(
            message.chat.id,
            message.message_thread_id,
            &format!("Goal replacement failed: {e:#}"),
        )
        .await?;
    }
    Ok(true)
}

pub(super) fn intent_key(key: SessionKey) -> String {
    format!("goal_intent:{}:{}", key.chat_id, key.thread_id)
}
fn revoke_queued(app: &App, key: SessionKey) -> Result<()> {
    app.shared
        .store
        .interaction_withdraw_session_requests(key)?;
    app.shared
        .store
        .save_bot_state(&intent_key(key), &Uuid::now_v7().to_string())
}
pub(super) async fn control_live(
    app: &App,
    session: &crate::models::SessionRecord,
    control: GoalControl,
) -> Result<bool> {
    let attached = app
        .workers
        .lock()
        .await
        .get(&session.key)
        .and_then(|w| w.steer.lock().expect("steer mutex poisoned").clone());
    let Some(attached) = attached else {
        return Ok(false);
    };
    let wait = if matches!(control, GoalControl::ConditionalMetadata(_)) {
        Duration::from_secs(18)
    } else {
        Duration::from_secs(12)
    };
    let (response, ack) = oneshot::channel();
    attached
        .sender
        .send(CodexSteerRequest {
            tool_output: None,
            observation: None,
            images: vec![],
            admission_check: None,
            client_message_id: None,
            text: String::new(),
            goal: Some(control),
            response,
        })
        .map_err(|_| anyhow!("Goal subscriber finished; inspect /goal before retrying"))?;
    match tokio::time::timeout(wait, ack).await {
        Ok(Ok(Ok(_))) => Ok(true),
        Ok(Ok(Err(error))) => bail!("Goal mutation was not confirmed: {error:?}"),
        _ => bail!("Goal acknowledgment unavailable; inspect /goal before retrying"),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalInspection {
    selector: String,
}

/// Goal controls can target the integrating entry itself. This does not enroll
/// that entry as an ordinary routing destination or permit creating new work.
pub(super) fn resolve_goal_target(
    cfg: &crate::interaction::InteractionConfig,
    selector: &str,
) -> Vec<SessionKey> {
    if selector == "self"
        || selector == "general"
        || selector == format!("t{}", cfg.entry().thread_id)
    {
        vec![cfg.entry()]
    } else {
        cfg.resolve(selector)
    }
}

/// Inspect only: a native goal status is never a proxy for current execution.
pub(super) async fn inspect(
    app: &App,
    human: i64,
    args: serde_json::Value,
) -> Result<serde_json::Value> {
    let args: GoalInspection = serde_json::from_value(args)?;
    let cfg = super::routing::profile(&app.shared)?;
    if cfg.human_id != human {
        bail!("Goal inspection owner mismatch");
    }
    let selector = args
        .selector
        .strip_prefix("/self#")
        .or_else(|| args.selector.strip_prefix('#'))
        .unwrap_or(&args.selector);
    let targets = resolve_goal_target(&cfg, selector);
    if targets.len() != 1 {
        return Ok(
            json!({"kind":"clarification_required","selector":args.selector,"candidates":targets,"read_only":true}),
        );
    }
    inspect_target(app, human, targets[0]).await
}

pub(super) async fn inspect_target(
    app: &App,
    human: i64,
    target: SessionKey,
) -> Result<serde_json::Value> {
    inspect_shared(&app.shared, human, target).await
}

/// Shared read-only inspection for the existing controller and portfolio view.
pub(super) async fn inspect_shared(
    shared: &AppShared,
    human: i64,
    target: SessionKey,
) -> Result<serde_json::Value> {
    let binding = shared.store.conversation_request_binding(human, target)?;
    let session = shared
        .store
        .get_session(target)?
        .context("Selected session is unavailable")?;
    if let Some(harness) = portable_goal_unavailable(shared, target) {
        return Ok(
            json!({"kind":"goal_inspection","target":target,"harness":harness,
            "availability":"unsupported","target_binding":binding,"receiver_busy":session.busy,"read_only":true,
            "detail":"Goal controls are not connected for this session's selected harness."}),
        );
    }
    let Some(native) = session.codex_thread_id.as_deref() else {
        if shared.store.conversation_request_binding(human, target)? != binding {
            bail!("Selected session changed during inspection");
        }
        return Ok(
            json!({"kind":"goal_inspection","target":target,"availability":"not_materialized","receiver_busy":session.busy,"read_only":true}),
        );
    };
    shared.store.validate_owned_binding(target, human, native)?;
    let began = Utc::now().to_rfc3339();
    let (snapshot, activity) = tokio::join!(
        shared.codex.get_goal_snapshot(native),
        shared.codex.native_activity(native)
    );
    shared.store.validate_owned_binding(target, human, native)?;
    if shared.store.conversation_request_binding(human, target)? != binding {
        bail!("Selected session changed during inspection");
    }
    let requests = shared.store.interactions_page(target, human, 0, false)?;
    let mut result = json!({"kind":"goal_inspection","target":target,"label":super::routing::label(shared,target),
        "native_thread":native,"target_binding":binding,"receiver_busy":session.busy,"native_activity":activity.ok(),
        "pending_human_actions":requests.pending_total,"unconfirmed_human_receipts":requests.actionable_total-requests.pending_total,
        "stop_held":shared.store.stop_fenced(target)?,"maintenance_held":shared.store.maintenance_writer_held(target)?,
        "observation_started_at":began,"observation_finished_at":Utc::now().to_rfc3339(),"read_only":true,
        "meaning":"Goal definition, native activity and receiver bookkeeping are separate observations. Blocked status alone does not establish its cause. No goal change, resume, attachment or new turn was requested."});
    result["historical_failure_evidence"] =
        shared
            .store
            .goal_recovery_evidence(human, target, Some(native))?;
    match snapshot {
        Ok(snapshot) => {
            let snapshot: crate::codex::NativeGoalSnapshot = snapshot;
            result["availability"] = json!("observed");
            result["snapshot"] = serde_json::to_value(snapshot)?;
        }
        Err(_) => {
            result["availability"] = json!("unknown");
            result["detail"] = json!(
                "Native goal snapshot was not observed. Check the selected native connection/capability; no legacy revision was invented."
            );
        }
    }
    Ok(result)
}

/// Goal control for an owned Codex topic requested by a session in the paired
/// human's chain (any harness). Mirrors the Telegram /goal command without a
/// message: set (start or replace), status, pause, resume and clear.
pub(super) async fn session_control(
    app: &App,
    key: SessionKey,
    human: i64,
    action: &str,
    objective: Option<&str>,
) -> Result<serde_json::Value> {
    anyhow::ensure!(
        !arbiter_goal_refused(&app.shared, key),
        ARBITER_GOAL_REFUSAL
    );
    if app.shared.store.stop_fenced(key)? {
        bail!("Coordinated Stop holds this topic; no goal change submitted");
    }
    let session = app.ensure_resolved_session(key, human)?;
    let current = match session.codex_thread_id.as_deref() {
        Some(thread) => app.shared.codex.get_goal(thread).await?,
        None => None,
    };
    let view = |goal: &Option<NativeGoal>| {
        json!({"kind":"goal","harness":"codex","target":key,
            "goal":goal.as_ref().map(|g| json!({"objective":g.objective,"status":g.status,"summary":summary(g)}))})
    };
    match (action, objective) {
        ("status", None) => Ok(view(&current)),
        ("clear", None) => {
            revoke_queued(app, key)?;
            let cleared = control_live(app, &session, GoalControl::Clear).await?
                || match session.codex_thread_id.as_deref() {
                    Some(thread) => app.shared.codex.clear_goal(thread).await?,
                    None => false,
                };
            app.shared
                .pending_goal_controls
                .lock()
                .await
                .retain(|_, p| p.key != key);
            Ok(json!({"kind":"goal","harness":"codex","target":key,"cleared":cleared}))
        }
        ("pause", None) => {
            revoke_queued(app, key)?;
            if !control_live(app, &session, GoalControl::Pause).await? {
                let thread = session
                    .codex_thread_id
                    .as_deref()
                    .context("No goal currently set")?;
                app.shared
                    .codex
                    .set_goal(thread, json!({"status":"paused"}))
                    .await?;
            }
            let goal = match session.codex_thread_id.as_deref() {
                Some(thread) => app.shared.codex.get_goal(thread).await?,
                None => None,
            };
            Ok(view(&goal))
        }
        ("resume", None) | ("set", Some(_)) => {
            let (expected, objective, replace) = if action == "resume" {
                let goal = current.context("No goal currently set")?;
                goal.ensure_resumable()?;
                (Some(goal), None, false)
            } else {
                let replace = current.is_some();
                (
                    current,
                    Some(materialize(app, objective.unwrap_or_default())?),
                    replace,
                )
            };
            let attached = app
                .workers
                .lock()
                .await
                .get(&key)
                .and_then(|w| w.steer.lock().expect("steer mutex poisoned").clone());
            let activation = GoalActivation {
                intent: Uuid::now_v7().to_string(),
                native_thread: session.codex_thread_id.clone(),
                expected,
                objective,
                replace,
                attach_turn: None,
                conditional: None,
            };
            if let Some(attached) = attached {
                let (response, ack) = oneshot::channel();
                attached
                    .sender
                    .send(CodexSteerRequest {
                        tool_output: None,
                        observation: None,
                        images: vec![],
                        admission_check: None,
                        client_message_id: None,
                        text: String::new(),
                        goal: Some(GoalControl::Activate(Box::new(activation))),
                        response,
                    })
                    .map_err(|_| {
                        anyhow!("The goal subscriber just finished; inspect status and retry")
                    })?;
                match tokio::time::timeout(Duration::from_secs(12), ack).await {
                    Ok(Ok(Ok(_))) => {}
                    Ok(Ok(Err(error))) => bail!("Native goal update was not confirmed: {error:?}"),
                    _ => bail!(
                        "Native goal update acknowledgment unavailable; inspect status before retrying"
                    ),
                }
                let goal = match session.codex_thread_id.as_deref() {
                    Some(thread) => app.shared.codex.get_goal(thread).await?,
                    None => None,
                };
                return Ok(view(&goal));
            }
            if !app.shared.codex.auth_status().await?.authenticated {
                bail!("Codex is not authenticated for this Gateway");
            }
            app.shared
                .store
                .save_bot_state(&intent_key(key), &activation.intent)?;
            app.enqueue_goal_turn(
                TurnRequest {
                    session_key: key,
                    from_user_id: human,
                    prompt: "Continue the native goal requested in the paired human's chain. Use its native state and account for progress there.".into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                },
                if key.chat_id < 0 { "supergroup" } else { "private" },
                Some(activation),
            )
            .await?;
            Ok(
                json!({"kind":"goal","harness":"codex","target":key,"state":"activation_queued",
                "detail":"Native goal work queued; inspect with action status."}),
            )
        }
        ("complete", None) => {
            revoke_queued(app, key)?;
            let thread = session
                .codex_thread_id
                .as_deref()
                .context("No goal currently set")?;
            app.shared
                .codex
                .set_goal(thread, json!({"status":"complete"}))
                .await?;
            Ok(view(&app.shared.codex.get_goal(thread).await?))
        }
        _ => bail!(
            "Use set with an objective, or status, pause, resume, complete or clear without one"
        ),
    }
}

/// Goal control for portable topics whose harness has no native goal loop.
pub(super) async fn gateway_control(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    key: SessionKey,
    human: i64,
    parent: &str,
    action: &str,
    objective: Option<&str>,
) -> Result<serde_json::Value> {
    anyhow::ensure!(cfg.arbiter(key).is_none(), ARBITER_GOAL_REFUSAL);
    let store = &app.shared.store;
    let goal = match (action, objective) {
        ("status", None) => store.gateway_goal(key, human)?,
        ("set", Some(objective)) => Some(store.gateway_goal_set(key, human, objective, parent)?),
        ("pause", None) => store.gateway_goal_status(key, human, "paused", None)?,
        ("resume", None) => store.gateway_goal_status(key, human, "active", None)?,
        ("complete", None) => store.gateway_goal_status(key, human, "complete", None)?,
        ("clear", None) => store.gateway_goal_status(key, human, "cleared", None)?,
        _ => bail!(
            "Use set with an objective, or status, pause, resume, complete or clear without one"
        ),
    };
    // Start work now when the topic is idle; otherwise the current turn's end continues it.
    let idle = !app
        .shared
        .routing_runs
        .lock()
        .expect("routing mutex poisoned")
        .contains_key(&key);
    let started = if matches!(action, "set" | "resume") && idle {
        store
            .claim_gateway_goal_continuation(cfg, key, parent)?
            .map(|next| next.id)
    } else {
        None
    };
    if started.is_some() {
        app.shared.goal_recovery_wakeup.notify_one();
    }
    Ok(
        json!({"kind":"goal","harness":"gateway","target":key,"goal":goal,"started_instruction":started,
        "detail":"Gateway continues this goal after each completed turn until it is complete, paused or cleared."}),
    )
}

/// After a completed portable turn, admit the next round of an active Gateway goal.
pub(super) fn continue_gateway_goal(
    app: &App,
    input: &crate::interaction::Instruction,
    outcome: &serde_json::Value,
) {
    if outcome["phase"] != "completed" {
        return;
    }
    // Every completed routed reply is observed by the repetition guard, except
    // the deploy canary's synthetic probe. In a topic with an active Gateway
    // goal (automatic work) it is observed first, so the next round sees it
    // and a looping topic gets no next round. Otherwise it is observed after
    // delivery, off this path.
    if let Some(text) = outcome["text"].as_str() {
        let goal_active = app
            .shared
            .store
            .gateway_goal(input.target, input.human_id)
            .ok()
            .flatten()
            .is_some_and(|goal| goal["status"] == "active");
        let (shared, key, human, id, text) = (
            app.shared.clone(),
            input.target,
            input.human_id,
            input.id.clone(),
            text.to_owned(),
        );
        let observe = move || {
            !shared
                .store
                .instruction_is_deploy_canary(&id)
                .unwrap_or(false)
                && super::repetition_guard::observe(
                    &shared,
                    key,
                    human,
                    &format!("turn:{id}"),
                    &text,
                )
                .open
                .is_some()
        };
        if !goal_active {
            tokio::task::spawn_blocking(observe);
        } else if observe() {
            return;
        }
    }
    let Ok(cfg) = super::routing::profile(&app.shared) else {
        return;
    };
    match app
        .shared
        .store
        .claim_gateway_goal_continuation(&cfg, input.target, &input.id)
    {
        Ok(Some(_)) => app.shared.goal_recovery_wakeup.notify_one(),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "Gateway goal continuation not admitted"),
    }
}

/// Hand admitted Gateway goal continuations to their writers. Runs in the
/// shared recovery loop, outside any worker's own turn.
pub(super) async fn dispatch_gateway_goals(app: &App) -> Result<()> {
    for (instruction, human) in app.shared.store.gateway_goals_pending()? {
        app.shared.store.gateway_goal_dispatched(&instruction)?;
        if let Err(error) = super::routing::dispatch(app, &instruction, human).await {
            tracing::warn!(%error, "Gateway goal continuation dispatch unconfirmed; not replayed");
        }
    }
    Ok(())
}
