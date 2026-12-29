use super::support::is_message_thread_not_found;
use super::*;
use crate::{codex::CodexApprovalRequest, codex_history::read_thread_runtime};
use html_escape::encode_safe;
use serde_json::json;
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CompanionHint {
    gesture: String,
    rest: String,
    pack: Option<String>,
    revision: Option<String>,
    catalog: Option<String>,
}

pub(super) fn companion_capability(app: &App) -> Result<serde_json::Value> {
    if let Some(pack) = app
        .shared
        .config
        .interaction
        .as_ref()
        .and_then(|c| c.expression_pack.as_ref())
    {
        return Ok(
            json!({"arguments":{"catalog":pack.fingerprint()?,"gesture":"play or none","rest":pack.expressions.keys().collect::<Vec<_>>(),"pack":pack.id,"revision":pack.revision},"description":"Optional one immutable cosmetic expression from this receiver-selected per-being pack for the current actual native turn. Use exact pack/revision. Local finite playback only; no extra inference, operational claims, text or authority."}),
        );
    }
    Ok(
        json!({"arguments":{"gesture":"wave, nod or none","rest":"calm, curious, focused, listening, speaking, delighted or uncertain"},
        "description":"Optional cosmetic choice for this actual native turn, at most one immutable registration before its final reply. Finite local gesture and resting portrait only; never controls operational state, message text or authority. Missing hints use local defaults. No extra model call or animation loop."}),
    )
}

pub(super) async fn companion_hint(
    app: &App,
    key: SessionKey,
    human: i64,
    request: &crate::execution::ToolInvocation,
    args: serde_json::Value,
    closed: &CancellationToken,
) -> Result<serde_json::Value> {
    let hint: CompanionHint = serde_json::from_value(args)?;
    let pack = app
        .shared
        .config
        .interaction
        .as_ref()
        .and_then(|c| c.expression_pack.as_ref());
    if pack.map(|p| (p.id.as_str(), p.revision.as_str()))
        != hint.pack.as_deref().zip(hint.revision.as_deref())
        || hint.pack.is_some() != hint.revision.is_some()
        || pack.map(|p| p.fingerprint()).transpose()? != hint.catalog
    {
        bail!("Companion pack selection changed; inspect capabilities");
    }
    let local = app
        .workers
        .lock()
        .await
        .get(&key)
        .and_then(|w| {
            w.steer
                .lock()
                .expect("steer mutex poisoned")
                .as_ref()
                .map(|s| s.turn_id)
        })
        .context("Companion hint has no current receiving execution")?;
    let fresh = app.shared.store.interaction_companion_hint(
        key,
        human,
        local,
        &request.native_session,
        &request.native_turn,
        &hint.gesture,
        &hint.rest,
        pack,
        closed,
    )?;
    Ok(
        json!({"kind":"companion_hint","scope":"native_turn","registered":true,"new_registration":fresh}),
    )
}

/// Scope all automatic native presentation, including cooldown/fallback paths.
pub(super) fn turn_telegram(shared: &Arc<AppShared>, local: Option<i64>) -> TelegramClient {
    let Some(local) = local else {
        return shared.telegram.clone();
    };
    let owner = shared.clone();
    shared.telegram.clone().with_publication_guard(move || {
        Ok(owner.config.telegram.enabled && !owner.store.conversation_turn_return(local)?)
    })
}

/// For whom [`owner_view`] reads.
pub(super) enum Reader<'a> {
    /// The person at their own socket: no turn, so no place to lose.
    Person,
    /// The call of a turn.
    Turn {
        key: SessionKey,
        request: &'a crate::execution::ToolInvocation,
        closed: &'a CancellationToken,
    },
}

/// [`owner_read`] off the async threads: it waits for the store and reads it.
/// A turn can lose its place meanwhile, and the entry is read as it is then:
/// the outer error says so, and what was read is dropped. The inner result is
/// the one of the read.
pub(super) async fn owner_view(
    app: &App,
    human: i64,
    reader: Reader<'_>,
    args: &str,
) -> Result<Result<serde_json::Value>> {
    let (of, args) = (app.clone(), args.to_owned());
    let read = tokio::task::spawn_blocking(move || owner_read(&of, human, &args)).await;
    if let Reader::Turn {
        key,
        request,
        closed,
    } = reader
    {
        super::dialogue::validate_turn(&app.shared, key, human, request, closed)?;
    }
    Ok(read.unwrap_or_else(|failed| Err(failed.into())))
}

/// Read-only receiver presentation; no native/model/Telegram operation.
fn owner_read(app: &App, human: i64, args: &str) -> Result<serde_json::Value> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Interaction is not configured")?;
    if cfg.human_id != human {
        bail!("Interaction presentation owner mismatch");
    }
    let fields: Vec<_> = args.split_whitespace().collect();
    if let ["artifacts", rest @ ..] = fields.as_slice() {
        let mut result = match rest {
            ["list"] => app.shared.store.artifact_list(human, cfg.entry())?,
            ["detail", id] => {
                let mut value =
                    serde_json::to_value(app.shared.store.artifact_get(human, cfg.entry(), id)?)?;
                value["schema"] = json!("telecodex.artifact/v1");
                value
            }
            _ => bail!("Expected artifacts list or detail ID"),
        };
        result["entry_binding"] = app
            .shared
            .store
            .artifact_entry_binding(human, cfg.entry())?;
        return Ok(result);
    }
    let mut result = match fields.as_slice() {
        ["goals", "list", before] => {
            app.shared
                .store
                .goal_control_views(human, cfg.entry(), before.parse()?)
        }
        ["goals", "detail", id] if Uuid::parse_str(id).is_ok() => {
            app.shared.store.goal_control_view(human, cfg.entry(), id)
        }
        [
            operation,
            delivery,
            native,
            matrix,
            inbox,
            responses,
            publications,
        ] if matches!(*operation, "list" | "before") => {
            app.shared.store.interaction_presentation_page_publications(
                human,
                cfg.entry(),
                delivery.parse()?,
                native.parse()?,
                Some(matrix.parse()?),
                Some(inbox.parse()?),
                Some(responses.parse()?),
                Some(publications.parse()?),
                *operation == "before",
            )
        }
        [operation, delivery, native, matrix, inbox, responses]
            if matches!(*operation, "list" | "before") =>
        {
            app.shared.store.interaction_presentation_page_messages(
                human,
                cfg.entry(),
                delivery.parse()?,
                native.parse()?,
                Some(matrix.parse()?),
                Some(inbox.parse()?),
                Some(responses.parse()?),
                *operation == "before",
            )
        }
        [operation, delivery, native, matrix] if matches!(*operation, "list" | "before") => {
            app.shared.store.interaction_presentation_page_matrix(
                human,
                cfg.entry(),
                delivery.parse()?,
                native.parse()?,
                Some(matrix.parse()?),
                *operation == "before",
            )
        }
        ["list", delivery, native] => app.shared.store.interaction_presentation_list(
            human,
            cfg.entry(),
            delivery.parse()?,
            native.parse()?,
        ),
        ["before", delivery, native] => app.shared.store.interaction_presentation_page(
            human,
            cfg.entry(),
            delivery.parse()?,
            native.parse()?,
            true,
        ),
        ["speech", id, revision, offset] if id.len() <= 448 && revision.len() == 64 => app
            .shared
            .store
            .interaction_live_speech_part(human, cfg.entry(), id, revision, offset.parse()?),
        ["part", id, revision, offset] if id.len() <= 64 && revision.len() == 64 => app
            .shared
            .store
            .interaction_presentation_part(human, cfg.entry(), id, revision, offset.parse()?),
        _ => bail!(
            "Expected presentation list|before DELIVERY_CURSOR NATIVE_CURSOR or part SOURCE REVISION OFFSET"
        ),
    }?;
    if result["schema"] == "telecodex.presentation-list/v1" {
        result["can_select_claude"] = json!(
            cfg.claude_foreground
                .as_ref()
                .is_some_and(|foreground| foreground.interaction_origin.is_some()
                    || foreground.interaction_direct)
        );
        result["claude_requires_paired_actor"] = json!(
            cfg.claude_foreground
                .as_ref()
                .is_some_and(|foreground| foreground.interaction_direct)
        );
        let targets = cfg
            .targets
            .iter()
            .map(|target| {
                (
                    SessionKey::new(cfg.chat_id, Some(target.topic_id)),
                    target.name.clone(),
                )
            })
            .collect::<Vec<_>>();
        result["expression_pack_sha256"] = serde_json::to_value(
            cfg.expression_pack
                .as_ref()
                .map(|p| p.fingerprint())
                .transpose()?,
        )?;
        result["expression_pack"] = serde_json::to_value(&cfg.expression_pack)?;
        result["activity"] = app
            .shared
            .store
            .interaction_activity(human, cfg.entry(), &targets)?;
        result["workflow_attention"] = super::workflows::view(app, human, cfg.entry())?;
        result["goal_controls"] = app.shared.store.goal_control_views(human, cfg.entry(), 0)?;
        result["goal_failure_evidence"] = serde_json::Value::Array(
            std::iter::once(cfg.entry()).chain(targets.iter().map(|(key,_)|*key)).map(|target| {
                match app.shared.store.goal_recovery_summary(human,target) {
                    Ok(evidence)=>json!({"target":target,"availability":"observed","evidence":evidence}),
                    Err(_)=>json!({"target":target,"availability":"unknown","execution_enabled":false}),
                }
            }).collect()
        );
    }
    if result["schema"]
        .as_str()
        .is_some_and(|s| s.starts_with("telecodex.goal-control-"))
    {
        return Ok(result);
    }
    if let Some(items) = result["items"].as_array_mut() {
        for item in items {
            source_label(&app.shared, item)?;
        }
    } else {
        source_label(&app.shared, &mut result)?;
    }
    Ok(result)
}

fn source_label(shared: &AppShared, source: &mut serde_json::Value) -> Result<()> {
    if matches!(
        source["kind"].as_str(),
        Some("matrix_inbox" | "matrix_response")
    ) {
        let cfg = super::routing::profile(shared)?;
        let author = source["source_author"].clone();
        let own = cfg
            .matrix_transport
            .as_ref()
            .map(|t| serde_json::to_value(&t.source))
            .transpose()?
            .is_some_and(|v| {
                v["being_ref"] == author["being_ref"]
                    && v["embodiment_id"] == author["embodiment_id"]
            });
        let own = own || source["kind"] == "matrix_response";
        source["direction"] = json!(if own { "outgoing" } else { "incoming" });
        // Labels come from a verified membership answer, possibly from before
        // a later removal (presentation only); otherwise the signed being
        // reference itself, never a configured name.
        let being = author["being_ref"].as_str();
        let name = cfg
            .matrix_transport
            .as_ref()
            .zip(being)
            .and_then(|(transport, being)| super::matrix::historical_name(transport, being))
            .unwrap_or_else(|| being.unwrap_or("Unknown sender").to_owned());
        source["label"] = json!(format!(
            "Matrix · {} · {name}",
            if own { "outgoing" } else { "incoming" }
        ));
        return Ok(());
    }
    if source["kind"] == "matrix_result" {
        return Ok(());
    }
    source["label"] = if matches!(
        source["kind"].as_str(),
        Some("worker_result" | "worker_progress")
    ) {
        let target: SessionKey = serde_json::from_value(source["target"].clone())?;
        serde_json::json!(format!("#{}", super::routing::label(shared, target)))
    } else {
        serde_json::json!("Integrator")
    };
    Ok(())
}

pub(super) fn approval_waiting_text(kind: CodexApprovalKind) -> String {
    match kind {
        CodexApprovalKind::CommandExecution => {
            "Waiting for command approval in Telegram.".to_string()
        }
        CodexApprovalKind::FileChange => {
            "Waiting for file-change approval in Telegram.".to_string()
        }
    }
}

pub(super) fn approval_decision_status(decision: CodexApprovalDecision) -> &'static str {
    match decision {
        CodexApprovalDecision::Accept => "accepted",
        CodexApprovalDecision::AcceptForSession => "accepted for this session",
        CodexApprovalDecision::Decline => "declined",
        CodexApprovalDecision::Cancel => "cancelled",
    }
}

pub(super) fn approval_button_text(decision: CodexApprovalDecision) -> &'static str {
    match decision {
        CodexApprovalDecision::Accept => "Allow once",
        CodexApprovalDecision::AcceptForSession => "Allow session",
        CodexApprovalDecision::Decline => "Decline",
        CodexApprovalDecision::Cancel => "Cancel turn",
    }
}

pub(super) fn approval_button_code(decision: CodexApprovalDecision) -> &'static str {
    match decision {
        CodexApprovalDecision::Accept => "a",
        CodexApprovalDecision::AcceptForSession => "s",
        CodexApprovalDecision::Decline => "d",
        CodexApprovalDecision::Cancel => "c",
    }
}

pub(super) fn parse_approval_callback_data(data: &str) -> Option<(String, CodexApprovalDecision)> {
    let mut parts = data.split(':');
    if parts.next()? != "apr" {
        return None;
    }
    let token = parts.next()?.to_string();
    let decision = match parts.next()? {
        "a" => CodexApprovalDecision::Accept,
        "s" => CodexApprovalDecision::AcceptForSession,
        "d" => CodexApprovalDecision::Decline,
        "c" => CodexApprovalDecision::Cancel,
        _ => return None,
    };
    Some((token, decision))
}

pub(super) fn parse_history_callback_data(data: &str) -> Option<(String, usize)> {
    let mut parts = data.split(':');
    if parts.next()? != "his" {
        return None;
    }
    let thread_id = parts.next()?.to_string();
    let index = parts.next()?.parse::<usize>().ok()?;
    Some((thread_id, index))
}

pub(super) fn approval_keyboard(
    token: &str,
    options: &[CodexApprovalDecision],
) -> Option<InlineKeyboardMarkup> {
    let buttons = options
        .iter()
        .copied()
        .map(|decision| InlineKeyboardButton {
            text: approval_button_text(decision).to_string(),
            callback_data: Some(format!("apr:{token}:{}", approval_button_code(decision))),
            url: None,
        })
        .collect::<Vec<_>>();
    if buttons.is_empty() {
        return None;
    }
    let inline_keyboard = buttons
        .chunks(2)
        .map(|chunk| chunk.to_vec())
        .collect::<Vec<_>>();
    Some(InlineKeyboardMarkup { inline_keyboard })
}

pub(super) fn history_keyboard(
    thread_id: &str,
    index: usize,
    total: usize,
) -> Option<InlineKeyboardMarkup> {
    if total == 0 {
        return None;
    }
    let current = index % total;
    let previous = if current == 0 { total - 1 } else { current - 1 };
    let next = (current + 1) % total;
    let mut row = vec![InlineKeyboardButton {
        text: "Prev".to_string(),
        callback_data: Some(format!("his:{thread_id}:{previous}")),
        url: None,
    }];
    row.push(InlineKeyboardButton {
        text: "Next".to_string(),
        callback_data: Some(format!("his:{thread_id}:{next}")),
        url: None,
    });
    Some(InlineKeyboardMarkup {
        inline_keyboard: vec![row],
    })
}

pub(super) async fn send_markdown_message(
    telegram: &TelegramClient,
    chat_id: i64,
    thread_id: Option<i64>,
    markdown: &str,
    reply_markup: Option<InlineKeyboardMarkup>,
) -> Result<Message> {
    let html = render_markdown_to_html(markdown);
    let mut request = SendMessage::html(chat_id, thread_id, html);
    request.reply_markup = reply_markup.clone();
    match telegram.send_message(request).await {
        Ok(message) => Ok(message),
        Err(error) => {
            if is_message_thread_not_found(&error) && thread_id.unwrap_or_default() != 0 {
                let fallback = html_escape::encode_safe(markdown).to_string();
                let mut fallback_request = SendMessage::html(chat_id, None, fallback);
                fallback_request.reply_markup = reply_markup.clone();
                return telegram.send_message(fallback_request).await;
            }
            let fallback = html_escape::encode_safe(markdown).to_string();
            let mut fallback_request = SendMessage::html(chat_id, thread_id, fallback);
            fallback_request.reply_markup = reply_markup;
            telegram
                .send_message(fallback_request)
                .await
                .with_context(|| format!("failed to send message after html fallback: {error:#}"))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn request_telegram_approval(
    shared: Arc<AppShared>,
    chat_id: i64,
    thread_id: Option<i64>,
    requester_user_id: i64,
    request: CodexApprovalRequest,
    cancel: CancellationToken,
    local_turn: Option<i64>,
) -> Result<CodexApprovalDecision> {
    if cancel.is_cancelled() {
        return Ok(CodexApprovalDecision::Cancel);
    }
    let token = Uuid::now_v7().simple().to_string();
    let header = match request.kind {
        CodexApprovalKind::CommandExecution => "Approval required: command execution",
        CodexApprovalKind::FileChange => "Approval required: file change",
    };
    if let Some(local) = local_turn {
        let (source, native) = shared
            .store
            .native_interaction_source(local, requester_user_id)?;
        shared.store.save_interaction(source,&crate::store::HumanInteraction{
            id:token.clone(),kind:"native".into(),state:"pending".into(),requester:requester_user_id,
            native_thread:native,local_turn:local,title:header.into(),action:request.prompt.clone(),blocking:true,
            source:serde_json::json!({"kind":"approval","options":request.options.iter().map(|choice|serde_json::json!({"code":approval_button_code(*choice),"label":approval_button_text(*choice)})).collect::<Vec<_>>()}),
        },None)?;
    }
    let keyboard = approval_keyboard(&token, &request.options);
    let (sender, receiver) = oneshot::channel();
    shared.pending_approvals.lock().await.insert(
        token.clone(),
        PendingApproval {
            local_turn,
            request: request.clone(),
            requester_user_id,
            responder: sender,
        },
    );

    let telegram = turn_telegram(&shared, local_turn);
    let message_text = format!("{header}\n\n{}", request.prompt);
    let canonical = local_turn
        .map(|local| shared.store.conversation_turn_return(local))
        .transpose()?
        .unwrap_or(false);
    let publication = if canonical {
        Ok(())
    } else {
        tokio::select! {
            result = send_markdown_message(&telegram, chat_id, thread_id, &message_text, keyboard) => result.map(|_|()),
            _ = cancel.cancelled() => {
                shared.pending_approvals.lock().await.remove(&token);
                if let Some(local)=local_turn {shared.store.settle_native_projection(&token,local,"expired")?;}
                return Ok(CodexApprovalDecision::Cancel);
            }
        }
    };
    if let Err(error) = publication
        && !error.is::<crate::telegram::PublicationRetired>()
    {
        shared.pending_approvals.lock().await.remove(&token);
        if let Some(local) = local_turn {
            shared
                .store
                .settle_native_projection(&token, local, "expired")?;
        }
        return Err(error);
    }

    let timeout = sleep(Duration::from_secs(15 * 60));
    tokio::pin!(timeout);

    let (decision, send_status) = tokio::select! {
        result = receiver => (match result {
            Ok(decision) => decision,
            Err(_) => CodexApprovalDecision::Decline,
        }, false),
        _ = cancel.cancelled() => (CodexApprovalDecision::Cancel, true),
        _ = &mut timeout => (CodexApprovalDecision::Decline, true),
    };

    shared.pending_approvals.lock().await.remove(&token);
    if let Some(local) = local_turn {
        shared.store.settle_native_projection(
            &token,
            local,
            if send_status { "expired" } else { "answering" },
        )?;
    }

    if send_status
        && !local_turn
            .map(|local| shared.store.conversation_turn_return(local))
            .transpose()?
            .unwrap_or(false)
    {
        let status = format!("Approval {}", approval_decision_status(decision));
        tokio::spawn(async move {
            if let Err(error) =
                send_markdown_message(&telegram, chat_id, thread_id, &status, None).await
            {
                tracing::debug!("failed to send approval status: {error:#}");
            }
        });
    }

    Ok(decision)
}

pub(super) fn quick_reply_keyboard(commands: &[Vec<String>]) -> Option<InlineKeyboardMarkup> {
    let inline_keyboard = commands
        .iter()
        .filter_map(|row| {
            let buttons = row
                .iter()
                .filter(|text| !text.trim().is_empty())
                .map(|text| InlineKeyboardButton {
                    text: text.clone(),
                    callback_data: Some(format!("cmd:{text}")),
                    url: None,
                })
                .collect::<Vec<_>>();
            if buttons.is_empty() {
                None
            } else {
                Some(buttons)
            }
        })
        .collect::<Vec<_>>();
    if inline_keyboard.is_empty() {
        None
    } else {
        Some(InlineKeyboardMarkup { inline_keyboard })
    }
}

pub(super) fn model_quick_commands(
    available_models: &[AvailableModel],
    session_model: Option<&str>,
    default_model: Option<&str>,
) -> Vec<Vec<String>> {
    let mut choices = Vec::<String>::new();
    for model in prioritized_model_ids(available_models, session_model, default_model) {
        let command = format!("/model {model}");
        if !choices.contains(&command) {
            choices.push(command);
        }
    }
    choices.push("/model default".to_string());
    choices
        .chunks(2)
        .map(|chunk| chunk.to_vec())
        .collect::<Vec<_>>()
}

pub(super) fn format_model_help_text(
    current_label: &str,
    available_models: &[AvailableModel],
) -> String {
    let _ = available_models;
    format!("Current model: `{current_label}`")
}

fn prioritized_model_ids(
    available_models: &[AvailableModel],
    session_model: Option<&str>,
    default_model: Option<&str>,
) -> Vec<String> {
    let mut ordered = Vec::<String>::new();
    let mut push_model = |model: &str| {
        let model = model.trim();
        if model.is_empty() {
            return;
        }
        if !ordered.iter().any(|existing| existing == model) {
            ordered.push(model.to_string());
        }
    };

    if let Some(model) = session_model {
        push_model(model);
    }
    if let Some(model) = default_model {
        push_model(model);
    }
    for model in available_models
        .iter()
        .filter(|candidate| candidate.is_default)
    {
        push_model(&model.id);
    }
    for model in available_models {
        push_model(&model.id);
    }

    ordered
}

pub(super) fn format_sessions_overview(
    sessions: &[crate::models::SessionRecord],
    current: SessionKey,
    chat: &crate::telegram::Chat,
) -> String {
    let Some(current_session) = sessions.iter().find(|session| session.key == current) else {
        return "\u{2063}".to_string();
    };
    if chat_sessions_keyboard(current_session, chat, sessions).is_some() {
        return "\u{2063}".to_string();
    }
    let mut blocks = Vec::with_capacity(sessions.len() + 1);
    blocks.push(format!(
        "**Sessions**\n`{}` active in this chat",
        sessions.len()
    ));
    for session in sessions {
        blocks.push(format_session_card(session, current, chat));
    }
    blocks.join("\n\n")
}

pub(super) fn format_environment_dashboard(environments: &[CodexEnvironmentSummary]) -> String {
    if environments.is_empty() {
        return "No Codex environments found.".to_string();
    }
    "\u{2063}".to_string()
}

fn format_session_card(
    session: &crate::models::SessionRecord,
    current: SessionKey,
    chat: &crate::telegram::Chat,
) -> String {
    let pointer = if session.key == current {
        "👉"
    } else {
        "•"
    };
    let status = if session.busy { "busy" } else { "idle" };
    let title = session_title_label(session, chat);
    let title = match session_topic_url(chat, session.key.thread_id) {
        Some(url) => format!("[{}]({url})", escape_markdown_label(&title)),
        None => format!("**{}**", escape_markdown_label(&title)),
    };
    let current_badge = if session.key == current {
        " · current"
    } else {
        ""
    };
    let codex = session
        .codex_thread_id
        .as_deref()
        .map(short_codex_thread_id)
        .unwrap_or_else(|| "new".to_string());
    format!(
        "{pointer} {title}{current_badge}\n`#{}` · {} · codex `{}`\n`{}`",
        session.key.thread_id,
        status,
        codex,
        session.cwd.display()
    )
}

pub(super) fn format_codex_sessions_overview(sessions: &[CodexThreadSummary]) -> String {
    if sessions.is_empty() {
        return "No Codex sessions found for this cwd yet.".to_string();
    }
    "\u{2063}".to_string()
}

pub(super) fn format_codex_history_preview_plain(entries: &[CodexHistoryEntry]) -> String {
    let merged = merge_history_preview_entries(entries);
    let mut blocks = vec!["**Recent Codex History**".to_string()];
    for entry in merged {
        let label = if entry.role == "assistant" {
            "Codex"
        } else {
            "You"
        };
        let preview = truncate_history_preview(&entry.text);
        if preview.is_empty() {
            continue;
        }
        blocks.push(format!(
            "**{label}**\n{}",
            format_history_preview_plain_block(&preview)
        ));
    }
    blocks.join("\n")
}

pub(super) fn format_codex_history_preview_html(entries: &[CodexHistoryEntry]) -> String {
    let merged = merge_history_preview_entries(entries);
    let mut blocks = vec!["<b>Recent Codex History</b>".to_string()];
    for entry in merged {
        let label = if entry.role == "assistant" {
            "Codex"
        } else {
            "You"
        };
        let preview = truncate_history_preview(&entry.text);
        if preview.is_empty() {
            continue;
        }
        blocks.push(format!(
            "<b>{}</b>\n<blockquote>{}</blockquote>",
            encode_safe(label),
            format_history_preview_html_block(&preview)
        ));
    }
    blocks.join("\n")
}

fn format_history_preview_plain_block(text: &str) -> String {
    text.lines()
        .map(|line| format!("│ {}", sanitize_history_preview_line(line)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_history_preview_html_block(text: &str) -> String {
    render_markdown_to_html(&normalize_history_quote_lines(text))
}

fn normalize_history_quote_lines(text: &str) -> String {
    if text.lines().any(|line| line.trim_start().starts_with('│')) {
        return text
            .lines()
            .map(normalize_history_quote_line)
            .collect::<Vec<_>>()
            .join("\n");
    }
    text.to_string()
}

fn normalize_history_quote_line(line: &str) -> String {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix('│') {
        rest.trim_start().to_string()
    } else {
        line.to_string()
    }
}

fn sanitize_history_preview_line(line: &str) -> String {
    line.chars()
        .map(|ch| match ch {
            '`' => '\'',
            '*' => '∗',
            '_' => 'ˍ',
            '[' => '⟦',
            ']' => '⟧',
            _ => ch,
        })
        .collect()
}

fn merge_history_preview_entries(entries: &[CodexHistoryEntry]) -> Vec<CodexHistoryEntry> {
    let mut merged: Vec<CodexHistoryEntry> = Vec::new();
    for entry in entries {
        let text = entry.text.trim();
        if text.is_empty() {
            continue;
        }
        if merged
            .last()
            .is_some_and(|last| last.role == entry.role && last.text.trim() == text)
        {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if last.role == entry.role {
                if !last.text.is_empty() {
                    last.text.push('\n');
                }
                last.text.push_str(text);
                last.timestamp = entry.timestamp.clone();
                continue;
            }
        }
        merged.push(CodexHistoryEntry {
            role: entry.role.clone(),
            text: text.to_string(),
            timestamp: entry.timestamp.clone(),
        });
    }
    merged
}

fn truncate_history_preview(text: &str) -> String {
    const MAX_CHARS: usize = 650;
    const MAX_LINES: usize = 10;

    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();

    if lines.is_empty() {
        return String::new();
    }

    let mut truncated = false;
    if lines.len() > MAX_LINES {
        lines.truncate(MAX_LINES);
        truncated = true;
    }

    let mut preview = lines.join("\n");
    if preview.chars().count() > MAX_CHARS {
        preview = preview.chars().take(MAX_CHARS).collect::<String>();
        truncated = true;
    }

    if truncated {
        preview.push_str("\n...");
    }
    preview
}

pub(super) fn codex_sessions_keyboard(
    session: &crate::models::SessionRecord,
    sessions: &[CodexThreadSummary],
) -> Option<InlineKeyboardMarkup> {
    let mut inline_keyboard = sessions
        .iter()
        .take(50)
        .map(|summary| {
            let current = session.codex_thread_id.as_deref() == Some(summary.id.as_str());
            let text = if current {
                format!("Current: {}", session_button_label(summary))
            } else {
                session_button_label(summary)
            };
            vec![InlineKeyboardButton {
                text,
                callback_data: Some(format!("cmd:/use {}", summary.id)),
                url: None,
            }]
        })
        .collect::<Vec<_>>();
    inline_keyboard.push(vec![
        InlineKeyboardButton {
            text: "Latest".to_string(),
            callback_data: Some("cmd:/use latest".to_string()),
            url: None,
        },
        InlineKeyboardButton {
            text: "Fresh".to_string(),
            callback_data: Some("cmd:/clear".to_string()),
            url: None,
        },
    ]);
    Some(InlineKeyboardMarkup { inline_keyboard })
}

pub(super) fn chat_sessions_keyboard(
    current_session: &crate::models::SessionRecord,
    chat: &crate::telegram::Chat,
    sessions: &[crate::models::SessionRecord],
) -> Option<InlineKeyboardMarkup> {
    let dashboard_root = current_session.key.thread_id == 0 && chat.is_forum.unwrap_or(false);
    let mut inline_keyboard = Vec::new();
    for session in sessions
        .iter()
        .filter(|session| session.key.thread_id > 0)
        .take(50)
    {
        let label = session_title_label(session, chat);
        let current = current_session.key == session.key
            || current_session.codex_thread_id == session.codex_thread_id
                && current_session.codex_thread_id.is_some();
        let text = if current {
            format!("Current: {}", truncate_button_label(&label))
        } else {
            truncate_button_label(&label)
        };
        let topic_url = session_topic_url(chat, session.key.thread_id);
        let (callback_data, url) = if dashboard_root {
            match topic_url {
                Some(url) => (None, Some(url)),
                None => (Some(format!("ses:{}", session.key.thread_id)), None),
            }
        } else {
            (Some(format!("ses:{}", session.key.thread_id)), None)
        };
        inline_keyboard.push(vec![InlineKeyboardButton {
            text,
            callback_data,
            url,
        }]);
    }
    if inline_keyboard.is_empty() {
        None
    } else {
        Some(InlineKeyboardMarkup { inline_keyboard })
    }
}

pub(super) fn environment_dashboard_keyboard(
    chat: &crate::telegram::Chat,
    current_session: &crate::models::SessionRecord,
    environments: &[CodexEnvironmentSummary],
    sessions: &[crate::models::SessionRecord],
) -> Option<InlineKeyboardMarkup> {
    let mut inline_keyboard = Vec::new();
    for environment in environments.iter().take(24) {
        let existing = sessions
            .iter()
            .find(|session| session_matches_environment(session, environment));
        let current = session_matches_environment(current_session, environment);
        let text = if current {
            format!("Current: {}", truncate_button_label(&environment.name))
        } else {
            truncate_button_label(&environment.name)
        };
        let button_text = if existing.is_some() {
            text
        } else {
            format!("+ {text}")
        };
        let button =
            match existing.and_then(|session| session_topic_url(chat, session.key.thread_id)) {
                Some(url) => InlineKeyboardButton {
                    text: button_text,
                    callback_data: None,
                    url: Some(url),
                },
                None => InlineKeyboardButton {
                    text: button_text,
                    callback_data: Some(format!("env:{}", environment_selector_key(environment))),
                    url: None,
                },
            };
        inline_keyboard.push(vec![button]);
    }
    if inline_keyboard.is_empty() {
        None
    } else {
        Some(InlineKeyboardMarkup { inline_keyboard })
    }
}

fn truncate_button_label(label: &str) -> String {
    const LIMIT: usize = 28;
    let compact = label
        .trim()
        .lines()
        .next()
        .unwrap_or(label)
        .trim()
        .chars()
        .take(LIMIT)
        .collect::<String>();
    if label.chars().count() > LIMIT {
        format!("{compact}...")
    } else {
        compact
    }
}

fn session_button_label(summary: &CodexThreadSummary) -> String {
    const LIMIT: usize = 28;
    let title = summary.title.trim();
    if title.is_empty() {
        return short_codex_thread_id(&summary.id);
    }
    let compact = title
        .lines()
        .next()
        .unwrap_or(title)
        .trim()
        .chars()
        .take(LIMIT)
        .collect::<String>();
    if title.chars().count() > LIMIT {
        format!("{compact}...")
    } else {
        compact
    }
}

pub(super) fn session_title_label(
    session: &crate::models::SessionRecord,
    chat: &crate::telegram::Chat,
) -> String {
    if let Some(title) = session.session_title.as_deref().map(str::trim) {
        if !title.is_empty() {
            return title.to_string();
        }
    }
    if session.key.thread_id == 0 {
        match chat.kind.as_str() {
            "private" => "Direct chat".to_string(),
            _ => chat
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| "Main thread".to_string()),
        }
    } else {
        format!("Topic #{}", session.key.thread_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ForumEnvironmentBindingKey {
    pub(super) cwd: PathBuf,
    pub(super) topic_title: String,
}

pub(super) fn session_environment_binding_key(
    session: &crate::models::SessionRecord,
) -> Option<ForumEnvironmentBindingKey> {
    let topic_title = session
        .session_title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())?
        .to_string();
    Some(ForumEnvironmentBindingKey {
        cwd: environment_identity_for_cwd(&session.cwd),
        topic_title,
    })
}

fn environment_binding_key(environment: &CodexEnvironmentSummary) -> ForumEnvironmentBindingKey {
    ForumEnvironmentBindingKey {
        cwd: environment.cwd.clone(),
        topic_title: environment.name.trim().to_string(),
    }
}

pub(super) fn session_matches_environment(
    session: &crate::models::SessionRecord,
    environment: &CodexEnvironmentSummary,
) -> bool {
    if session.key.thread_id <= 0 {
        return false;
    }
    session_environment_binding_key(session)
        .map(|binding| binding == environment_binding_key(environment))
        .unwrap_or(false)
}

fn session_topic_url(chat: &crate::telegram::Chat, thread_id: i64) -> Option<String> {
    if thread_id <= 0 {
        return None;
    }
    let forum_suffix = if chat.is_forum.unwrap_or(false) {
        format!("{thread_id}?thread={thread_id}")
    } else {
        thread_id.to_string()
    };
    if let Some(username) = chat.username.as_deref().filter(|value| !value.is_empty()) {
        return Some(format!("https://t.me/{username}/{forum_suffix}"));
    }
    private_topic_link_slug(chat.id).map(|slug| format!("https://t.me/c/{slug}/{forum_suffix}"))
}

pub(super) fn current_session_label(
    session: &crate::models::SessionRecord,
    chat: &crate::telegram::Chat,
) -> String {
    if let Some(thread_id) = session.codex_thread_id.as_deref() {
        if let Ok(Some(summary)) = find_thread_by_id(&default_codex_home(), thread_id) {
            let title = summary.title.trim();
            if !title.is_empty() {
                return title.to_string();
            }
        }
    }
    session_title_label(session, chat)
}

pub(super) fn format_session_status(
    session: &crate::models::SessionRecord,
    chat: &crate::telegram::Chat,
) -> String {
    let telegram_title = escape_markdown_label(&session_title_label(session, chat));
    let codex_title = session
        .codex_thread_id
        .as_deref()
        .map(|_| escape_markdown_label(&current_session_label(session, chat)))
        .unwrap_or_else(|| {
            escape_markdown_label(if session.force_fresh_thread {
                "fresh"
            } else {
                "unbound"
            })
        });
    let codex_thread = session
        .codex_thread_id
        .as_deref()
        .map(short_codex_thread_id)
        .unwrap_or_else(|| "new".to_string());
    let runtime = session.codex_thread_id.as_deref().and_then(|thread_id| {
        read_thread_runtime(&default_codex_home(), thread_id)
            .ok()
            .flatten()
    });
    let state = if session.busy {
        "busy"
    } else if let Some(activity_state) = runtime.as_ref().and_then(|value| value.activity_state) {
        activity_state.status_label()
    } else if session.codex_thread_id.is_some() {
        "telecodex-idle; external-live-state-unknown"
    } else {
        "idle"
    };
    let model = runtime
        .as_ref()
        .and_then(|value| value.model.as_deref())
        .or(session.model.as_deref())
        .unwrap_or("default");
    let reasoning = runtime
        .as_ref()
        .and_then(|value| value.reasoning_effort.as_deref())
        .or(session.reasoning_effort.as_deref())
        .unwrap_or("default");
    let fast = if session.service_tier.as_deref() == Some("fast") {
        "on"
    } else {
        "off"
    };
    let approval = runtime
        .as_ref()
        .and_then(|value| value.approval_policy.as_deref())
        .unwrap_or(&session.approval_policy);
    let sandbox = runtime
        .as_ref()
        .and_then(|value| value.sandbox_mode.as_deref())
        .unwrap_or(&session.sandbox_mode);
    let prompt = if session
        .session_prompt
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_some()
    {
        "set"
    } else {
        "none"
    };

    let collaboration = session
        .collaboration_mode
        .map(|m| m.as_str())
        .unwrap_or("native (not overridden)");

    format!(
        "**Current Telegram session:** {telegram_title}\n- codex session title: {codex_title}\n- state: `{state}`\n- cwd: `{}`\n- codex thread: `{}`\n- model: `{model}`\n- reasoning: `{reasoning}`\n- fast: `{fast}`\n- next-turn mode: `{collaboration}`\n- approval: `{}`\n- sandbox: `{}`\n- search: `{}`\n- prompt: `{prompt}`",
        session.cwd.display(),
        codex_thread,
        approval,
        sandbox,
        session.search_mode.as_codex_value(),
    )
}

pub(super) fn format_history_page(
    thread_title: &str,
    thread_id: &str,
    index: usize,
    total: usize,
    entry: &CodexHistoryEntry,
) -> String {
    let thread_title = escape_markdown_label(thread_title.trim());
    let role = escape_markdown_label(&entry.role);
    let timestamp = escape_markdown_label(&entry.timestamp);
    format!(
        "**Session history**\n- codex session title: {thread_title}\n- codex thread: `{}`\n- message: `{}/{}`\n- role: `{role}`\n- time: `{timestamp}`\n\n```text\n{}\n```",
        short_codex_thread_id(thread_id),
        index + 1,
        total,
        truncate_history_page_text(&entry.text),
    )
}

fn truncate_history_page_text(text: &str) -> String {
    const MAX_CHARS: usize = 3200;
    let normalized = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace("```", "'''");
    if normalized.chars().count() <= MAX_CHARS {
        return normalized;
    }
    let mut truncated = normalized.chars().take(MAX_CHARS).collect::<String>();
    truncated.push_str("\n...");
    truncated
}

pub(super) fn environment_topic_name(environment: &CodexEnvironmentSummary) -> String {
    environment.name.trim().to_string()
}

pub(super) fn private_topic_link_slug(chat_id: i64) -> Option<i64> {
    let abs = chat_id.checked_abs()?;
    abs.checked_sub(1_000_000_000_000)
        .filter(|value| *value > 0)
}

pub(super) fn short_codex_thread_id(thread_id: &str) -> String {
    const EDGE: usize = 8;
    if thread_id.len() <= EDGE * 2 + 1 {
        thread_id.to_string()
    } else {
        format!(
            "{}…{}",
            &thread_id[..EDGE],
            &thread_id[thread_id.len() - EDGE..]
        )
    }
}

pub(super) fn escape_markdown_label(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' | '[' | ']' | '(' | ')' | '*' | '_' | '`' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    escaped
}
