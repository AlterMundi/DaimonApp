//! Authenticated conversation ingress into the existing native worker and steer.
use super::*;
use crate::store::{ConversationInput, ConversationInputEvent as E};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submit {
    binding: String,
    id: String,
    text: String,
    #[serde(default)]
    target: Option<InputTarget>,
    #[serde(default)]
    visual: Option<crate::visual::VisualSelection>,
    #[serde(default)]
    files: Vec<crate::files::FileReference>,
    #[serde(default)]
    reply: Option<crate::store::ConversationReply>,
    #[serde(default)]
    playback: Option<crate::store::ConversationPlayback>,
    /// Client surface and device class reported by the submitting client.
    #[serde(default)]
    client: Option<crate::client_surface::ClientSurface>,
    /// How long ago the person gave it, when their client says it (#1788).
    #[serde(default)]
    given_ago_ms: Option<u64>,
}

/// The most that something given by a person may have waited and still act as
/// an order. The one number: no client has another.
const LATE_MS: u64 = 30_000;

const WAITED: &str = "It waited too long before it arrived: nothing was kept. Send it again";

/// Whether it waited too long to be an order. A client that does not say when
/// it was given is read as always.
fn is_late(given_ago_ms: Option<u64>) -> bool {
    given_ago_ms.is_some_and(|ago| ago > LATE_MS)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum InputTarget {
    Claude,
}

/// Whether an original goes through the Claude route of the general.
///
/// A Claude-served general (the selected harness, or Claude standing in for an
/// exhausted Codex) takes every original, and only the paired human's
/// `submit-human` reaches it. The deploy canary is the operator's probe, not
/// the human: it addresses its own zero-quota Interaction target with an
/// explicit `#target` selector, which the ordinary selector route delivers
/// without any integrating model turn. Sending it to Claude refused it
/// ("Claude requires the paired Interaction actor") and rolled healthy
/// releases back while Codex was exhausted. An explicit Claude target still
/// takes the Claude route.
fn takes_general_claude_route(
    claude_target: bool,
    general_claude: bool,
    text: &str,
    client: Option<crate::client_surface::ClientSurface>,
) -> bool {
    let canary_probe = crate::client_surface::ClientSurface::is_deploy_canary(client)
        && crate::interaction::explicit_selector(text).is_some();
    claude_target || (general_claude && !canary_probe)
}

/// Only a leading explicit command with a request can interrupt for Avatar.
fn foreground_interrupt_requested(text: &str) -> bool {
    let mut words = text.split_whitespace();
    match words.next() {
        Some(word) if word.eq_ignore_ascii_case("/interrupt") => {}
        Some(word) if word.eq_ignore_ascii_case("barra") || word.eq_ignore_ascii_case("slash") => {
            if !words
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("interrupt"))
            {
                return false;
            }
        }
        _ => return false,
    }
    words.next().is_some()
}

fn outcome(input: &ConversationInput, fresh: bool) -> Value {
    let mut value = json!({"schema":"telecodex.conversation-input/v1","id":input.id,"phase":input.phase,"local_turn":input.local_turn,
        "new_input":fresh,"retired":input.retired,"subscription_limit":input.subscription_limit,"text":input.text,"files":input.files,"visual":input.visual,"voice":input.voice,"routing":input.routing,"playback":input.playback,"capture_questions":input.capture_questions,
        "entry_binding":[input.human,input.entry,input.session,input.native],"native_acceptance":if input.foreground_dialogue.is_some() && input.foreground_delegation.is_none() {"not_requested"}else if input.phase=="accepted" || input.native_input_accepted {"observed"}else{"unconfirmed"},
        "incorporation":"Not established by input retention or native acceptance"});
    if let Some(dialogue) = &input.foreground_dialogue {
        value["foreground_dialogue"] = json!(dialogue);
        value["foreground_delegation"] = json!(input.foreground_delegation);
    }
    if input.targets_claude() {
        value["target"] = json!("claude");
    }
    value
}

fn response(app: &App, input: &ConversationInput, fresh: bool) -> Result<Value> {
    let mut value = outcome(input, fresh);
    if let Some(reply) = app.shared.store.conversation_claude_reply(input)? {
        value["claude_reply"] = reply;
    }
    value["phase"] = json!(app.shared.store.conversation_input_projected_phase(input)?);
    value["clarifiable"] = json!(
        input.phase == "awaiting_target"
            && app
                .shared
                .store
                .conversation_input_can_clarify(input.human, &input.id)?
    );
    if value["clarifiable"] == true {
        value["routing_choices"] = choices(app)?;
        value["binding"] = app
            .shared
            .store
            .conversation_request_binding(input.human, input.entry)?["binding"]
            .clone();
    }
    if input.phase == "answered" {
        if let Some(doc) =
            app.shared
                .store
                .conversation_answer_receipt(input.human, input.entry, &input.id)?
        {
            value["decision"] = json!({"id":doc["id"],"revision":doc["revision"],"recorded":true,"source_input":input.id,"recorded_at":doc["recorded_at"],"native_incorporation":"Not established by recording an answer"});
        }
    }
    decorate_recovery(app, input.human, input.entry, &input.id, &mut value)?;
    if input.voice.is_some() {
        let asked = app.shared.store.conversation_voice_asked(&[&input.id])?;
        decorate_voice(app, input, &asked, &mut value)?;
    }
    value["continuation"] = json!(app.shared.store.conversation_continuation(
        input.human,
        input.entry,
        &input.id
    )?);
    if input
        .routing
        .as_ref()
        .is_some_and(|r| r.phase == "accepted")
    {
        value["native_acceptance"] = json!("observed");
    }
    Ok(value)
}
fn decorate_recovery(
    app: &App,
    human: i64,
    entry: SessionKey,
    id: &str,
    value: &mut Value,
) -> Result<()> {
    let mut holds = Vec::new();
    let mut recoveries = Vec::new();
    for i in app
        .shared
        .store
        .conversation_recoverable_routes(human, entry, id)?
    {
        if !super::routing::instruction_available(&app.shared, &i) {
            continue;
        }
        let mut route = json!({
            "instruction": i.id,
            "label": super::routing::label(&app.shared, i.target),
            "target": i.target,
        });
        if let Some(reservation) = i.codex_successor_reservation {
            route["codex_successor_reservation"] = json!(reservation.id);
            if reservation.creation_turn.is_some() {
                route["codex_recovery"] = json!(if reservation.candidate_native.is_some() {
                    "successor_input_unsubmitted"
                } else {
                    "successor_creation_unconfirmed"
                });
                holds.push(route);
                continue;
            }
        }
        if i.codex_recovery_refusal.is_some() {
            route["codex_recovery"] = json!("missing_native_history");
        }
        recoveries.push(route);
    }
    if !holds.is_empty() {
        value["codex_recovery_holds"] = json!(holds);
    }
    if !recoveries.is_empty() {
        value["binding"] = app
            .shared
            .store
            .conversation_request_binding(human, entry)?["binding"]
            .clone();
    }
    value["recoveries"] = json!(recoveries);
    Ok(())
}
/// A clip whose words are not written down: whether the person can ask for a
/// new transcription, why not, and the bounded reason of the last failure.
/// Nothing here starts one.
pub(super) fn decorate_voice(
    app: &App,
    input: &ConversationInput,
    asked: &std::collections::HashMap<String, u32>,
    value: &mut Value,
) -> Result<()> {
    let Some(voice) = input.voice.as_ref().filter(|voice| {
        voice.transcription.is_none()
            && matches!(
                input.phase.as_str(),
                "preparing" | "preparation_unconfirmed"
            )
    }) else {
        return Ok(());
    };
    let mut why_not = app.shared.store.conversation_voice_again_refusal(input)?;
    if why_not.is_none() {
        let profile = voice.transcription_profile.as_deref();
        let configured = app.shared.config.voice.as_ref().is_some_and(|config| {
            config.select_profile(profile).is_ok()
                && (!crate::voice::live_profile(profile) || config.file_beside(profile).is_some())
        });
        if !configured {
            why_not = Some("not_configured");
        } else if !voice_original(app, &input.id).is_file() {
            why_not = Some("original_missing");
        } else if let Some(why) = super::new_core::cannot_ask(app, input.entry) {
            why_not = Some(why);
        }
    }
    // A failure of an earlier release, or outside the command, has no class of
    // its own; one a restart interrupted recorded nothing.
    let failure = input.voice_failure.as_ref().map(|failure| {
        input
            .voice_failure_cause
            .or_else(|| crate::voice::VoiceFailureCause::of_stage(failure.stage))
            .unwrap_or(crate::voice::VoiceFailureCause {
                class: crate::voice::VoiceFailureClass::Other,
                exit_status: None,
            })
    });
    value["voice_again"] = json!({"offered":why_not.is_none(),"why_not":why_not,
        "asked":asked.get(&input.id).copied().unwrap_or(0),"failure":failure});
    Ok(())
}
/// Where the client's upload keeps an original until its words are committed.
pub(super) fn voice_original(app: &App, id: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}.voice", app.shared.config.db_path.display())).join(id)
}
fn choices(app: &App) -> Result<Value> {
    let profile = super::routing::profile(&app.shared)?;
    Ok(json!(
        profile
            .targets
            .iter()
            .map(|t| json!({"selector":format!("t{}",t.topic_id),"label":t.name}))
            .collect::<Vec<_>>()
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resolve {
    binding: String,
    id: String,
    selector: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recover {
    binding: String,
    id: String,
    instruction: String,
}

pub(super) async fn command(app: &App, human: i64, args: &str) -> Result<Value> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Missing integrating entry")?;
    if cfg.human_id != human {
        bail!("Conversation input owner mismatch");
    }
    if let Some(id) = args.strip_prefix("handoff-recover ") {
        let id = uuid::Uuid::parse_str(id)?.to_string();
        let (helper, requeued) = app
            .shared
            .store
            .interaction_session_recover_unsent(human, &id)?;
        let dispatch_unconfirmed = requeued
            && super::routing::dispatch(app, &helper.id, human)
                .await
                .is_err();
        let phase = app
            .shared
            .store
            .interaction_instruction(&helper.id, human)?
            .context("Recovered handoff disappeared")?
            .phase;
        return Ok(json!({
            "request_id": id, "instruction": helper.id, "phase": phase,
            "requeued": requeued, "dispatch_unconfirmed": dispatch_unconfirmed,
        }));
    }
    if let Some(body) = args.strip_prefix("voice native initialize ") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Initialize {
            binding: String,
        }
        let selected: Initialize = serde_json::from_str(body)?;
        let _ingress = app.shared.conversation_ingress.lock().await;
        anyhow::ensure!(
            app.shared.config.codex.shared_app_server && app.shared.config.voice.is_some(),
            "Configured native voice is required"
        );
        let current = app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry())?;
        anyhow::ensure!(
            current["binding"] == selected.binding,
            "Voice initialization binding changed"
        );
        if current["entry_binding"][3]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        {
            return Ok(current);
        }
        let session = app
            .shared
            .store
            .get_session(cfg.entry())?
            .context("Voice entry unavailable")?;
        let token = uuid::Uuid::now_v7().to_string();
        let native = app
            .shared
            .codex
            .initialize_voice_context(&session, &super::dialogue::tool_specs(), || {
                app.shared.store.conversation_voice_initialize_claim(
                    human,
                    cfg.entry(),
                    &selected.binding,
                    &token,
                )
            })
            .await?;
        let bound = app.shared.store.conversation_voice_initialize_observe(
            human,
            cfg.entry(),
            session.id,
            &token,
            &native,
        )?;
        anyhow::ensure!(
            bound,
            "Observed native thread retained; voice ownership changed during initialization"
        );
        return app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry());
    }
    if let Some(body) = args.strip_prefix("artifacts recover ") {
        let selected: super::artifact_outputs::Recovery = serde_json::from_str(body)?;
        let current = app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry())?;
        anyhow::ensure!(
            current["binding"] == selected.binding,
            "Artifact recovery binding changed"
        );
        super::artifact_outputs::recover_selected(
            app.shared.clone(),
            human,
            cfg.entry(),
            &selected,
        )?;
        return Ok(
            json!({"schema":"telecodex.artifact-recovery/v1","binding":selected.binding,"local_turn":selected.local_turn,"state":"copy_recovery_registered","native_replay":false,"publication_replay":false}),
        );
    }
    if let Some(body) = args.strip_prefix("voice native attach ") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Selected {
            binding: String,
            native_thread: String,
            native_turn: String,
        }
        let selected: Selected = serde_json::from_str(body)?;
        if !app.shared.config.codex.shared_app_server
            || selected.native_thread.len() > 128
            || selected.native_turn.is_empty()
            || selected.native_turn.len() > 128
            || selected.native_turn.chars().any(char::is_whitespace)
        {
            bail!("Select one existing native voice writer");
        }
        let current = app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry())?;
        if current["binding"] != selected.binding
            || current["entry_binding"][3] != selected.native_thread
        {
            bail!("Native voice entry changed");
        }
        app.shared
            .store
            .validate_owned_binding(cfg.entry(), human, &selected.native_thread)?;
        if app.shared.store.stop_fenced(cfg.entry())?
            || app.shared.store.maintenance_writer_held(cfg.entry())?
        {
            bail!("Native voice collection cannot release a writer hold");
        }
        if app
            .shared
            .codex
            .live_native_turn(&selected.native_thread)
            .await?
            .as_deref()
            != Some(selected.native_turn.as_str())
        {
            return Ok(
                json!({"binding":current["binding"],"entry_binding":current["entry_binding"],"state":"not_current","native_turn":selected.native_turn,
                "meaning":"Writer changed or completed; no input or replacement was started"}),
            );
        }
        let worker = app.workers.lock().await.get(&cfg.entry()).cloned();
        if let Some(worker) =
            worker.filter(|w| w.cancel.lock().expect("cancel mutex poisoned").is_some())
        {
            let local = worker
                .steer
                .lock()
                .expect("steer mutex poisoned")
                .as_ref()
                .map(|s| s.turn_id);
            let collecting = local.and_then(|local| {
                super::controller::collecting_native_turn(&app.shared, human, cfg.entry(), local)
            });
            return Ok(
                json!({"binding":current["binding"],"entry_binding":current["entry_binding"],"state":if collecting.as_deref()==Some(selected.native_turn.as_str()) {"collecting"}else{"pending"},
                "native_turn":selected.native_turn,
                "meaning":"Existing collector observation only; no duplicate worker or input"}),
            );
        }
        // Reuse the exact-current writer attachment. It never kicks off work,
        // alters a goal or replays the voice delegation already admitted by Core.
        let mut result = super::goals::attach_active(
            app,
            human,
            &format!(
                "{} {} {} {}",
                cfg.chat_id, cfg.topic_id, selected.native_thread, selected.native_turn
            ),
        )
        .await?;
        result["binding"] = current["binding"].clone();
        result["entry_binding"] = current["entry_binding"].clone();
        Ok(result)
    } else if matches!(args, "voice native capabilities" | "voice native current") {
        let mut result = app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry())?;
        let native = result["entry_binding"][3]
            .as_str()
            .context("Native voice requires an enrolled thread")?
            .to_owned();
        app.shared
            .store
            .validate_owned_binding(cfg.entry(), human, &native)?;
        if app.shared.store.stop_fenced(cfg.entry())?
            || app.shared.store.maintenance_writer_held(cfg.entry())?
        {
            bail!("Native voice cannot release a writer hold");
        }
        result["native_codex_voice"] = json!(if app.shared.config.codex.shared_app_server {
            Some("v1")
        } else {
            None
        });
        if args == "voice native current" {
            if !app.shared.config.codex.shared_app_server {
                bail!("Native voice requires the shared owner");
            }
            result["native_turn"] = json!(app.shared.codex.live_native_turn(&native).await?);
        }
        Ok(result)
    } else {
        command_input(app, human, args).await
    }
}

#[inline(never)]
pub(super) fn command_input<'a>(
    app: &'a App,
    human: i64,
    args: &'a str,
) -> std::pin::Pin<Box<impl std::future::Future<Output = Result<Value>> + Send + 'a>> {
    Box::pin(command_input_inner(app, human, args))
}

async fn command_input_inner(app: &App, human: i64, args: &str) -> Result<Value> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Missing integrating entry")?;
    if let Some(body) = args.strip_prefix("commands ") {
        let reply: Option<crate::store::ConversationReply> = serde_json::from_str(body)?;
        return boxed(|| {
            super::execution_status::conversation_commands(app, human, cfg, reply.as_ref())
        })
        .await;
    }
    if args == "workspace" {
        return boxed(|| super::execution_status::workspace(app, human, cfg)).await;
    }
    if let Some(target) = args.strip_prefix("topic-projects ") {
        #[derive(Deserialize)]
        struct ProjectPage {
            #[serde(flatten)]
            target: SessionKey,
            cursor: Option<String>,
            project: Option<Uuid>,
            repository: Option<Uuid>,
            #[serde(default)]
            evidence: Vec<crate::store::ProjectEvidence>,
        }
        let page: ProjectPage = serde_json::from_str(target)?;
        let selected = match (page.project, page.repository) {
            (None, None) => None,
            (Some(project), Some(repository)) => Some((project, repository)),
            _ => bail!("Select a project and its linked repository"),
        };
        return app.shared.store.topic_project_projection(
            human,
            cfg.entry(),
            page.target,
            page.cursor.as_deref(),
            selected,
            &page.evidence,
        );
    }
    if let Some(body) = args.strip_prefix("foreground context ") {
        let selected: crate::store::LiveContextCommand = serde_json::from_str(body)?;
        if !matches!(
            selected,
            crate::store::LiveContextCommand::Open { .. }
                | crate::store::LiveContextCommand::Append { .. }
                | crate::store::LiveContextCommand::Close { .. }
                | crate::store::LiveContextCommand::Sync { .. }
                | crate::store::LiveContextCommand::CheckpointNeeded { .. }
                | crate::store::LiveContextCommand::Guidance { .. }
                | crate::store::LiveContextCommand::GuidanceBegin { .. }
                | crate::store::LiveContextCommand::GuidanceOutcome { .. }
                | crate::store::LiveContextCommand::RolloverRead { .. }
                | crate::store::LiveContextCommand::ResumeRead { .. }
                | crate::store::LiveContextCommand::PinRead { .. }
                | crate::store::LiveContextCommand::RolloverCommit { .. }
                | crate::store::LiveContextCommand::RolloverStatus { .. }
                | crate::store::LiveContextCommand::RolloverAbort { .. }
        ) {
            bail!("Semantic incorporation belongs to the native integrator");
        }
        let dialogue = match &selected {
            crate::store::LiveContextCommand::Open { dialogue, .. }
            | crate::store::LiveContextCommand::Append { dialogue, .. }
            | crate::store::LiveContextCommand::Close { dialogue, .. }
            | crate::store::LiveContextCommand::Sync { dialogue, .. }
            | crate::store::LiveContextCommand::CheckpointNeeded { dialogue, .. }
            | crate::store::LiveContextCommand::Guidance { dialogue, .. }
            | crate::store::LiveContextCommand::GuidanceBegin { dialogue, .. }
            | crate::store::LiveContextCommand::GuidanceOutcome { dialogue, .. }
            | crate::store::LiveContextCommand::RolloverRead { dialogue, .. }
            | crate::store::LiveContextCommand::ResumeRead { dialogue, .. }
            | crate::store::LiveContextCommand::PinRead { dialogue, .. }
            | crate::store::LiveContextCommand::RolloverCommit { dialogue, .. }
            | crate::store::LiveContextCommand::RolloverStatus { dialogue, .. }
            | crate::store::LiveContextCommand::RolloverAbort { dialogue, .. } => dialogue.clone(),
            _ => unreachable!(),
        };
        let publishes_context = matches!(
            selected,
            crate::store::LiveContextCommand::Open { .. }
                | crate::store::LiveContextCommand::Append { .. }
                | crate::store::LiveContextCommand::Sync { .. }
                | crate::store::LiveContextCommand::Close { .. }
                | crate::store::LiveContextCommand::CheckpointNeeded { .. }
        );
        let result = app
            .shared
            .store
            .live_context(human, cfg.entry(), selected)?;
        if publishes_context {
            boxed(|| super::workflows::foreground(app, human, &dialogue)).await?;
        }
        return Ok(result);
    }
    if let Some(body) = args.strip_prefix("foreground retain ") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Retain {
            binding: String,
            id: String,
            text: String,
            dialogue_id: String,
            #[serde(default)]
            capture_questions: Option<std::collections::BTreeMap<String, String>>,
        }
        let selected: Retain = serde_json::from_str(body)?;
        let _ingress = app.shared.conversation_ingress.lock().await;
        let (input, fresh) = app.shared.store.conversation_foreground_capture(
            human,
            cfg.entry(),
            &selected.binding,
            &selected.id,
            &selected.text,
            &selected.dialogue_id,
            selected.capture_questions,
        )?;
        // Retention never calls deliver/submit, selects a worker or answers work.
        return response(app, &input, fresh);
    }
    #[cfg(unix)]
    if let Some(body) = args.strip_prefix("foreground interpret ") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Interpret {
            binding: String,
            id: String,
            dialogue_id: String,
            audio_sha256: String,
            model: String,
            text: String,
            audio_millis: u64,
            transcription_millis: u64,
        }
        let selected: Interpret = serde_json::from_str(body)?;
        if selected.model != "gpt-transcribe"
            || Uuid::parse_str(&selected.id)
                .ok()
                .is_none_or(|v| v.to_string() != selected.id)
            || selected.text.trim().is_empty()
            || selected.text.len() > 16000
            || selected.text.contains('\0')
        {
            bail!("Select one completed source-bound OpenAI interpretation");
        }
        let _ingress = app.shared.conversation_ingress.lock().await;
        let input = app
            .shared
            .store
            .conversation_input_read(human, cfg.entry(), &selected.id)?;
        if input.foreground_dialogue.as_deref() != Some(&selected.dialogue_id)
            || input
                .voice
                .as_ref()
                .is_none_or(|v| v.audio_sha256 != selected.audio_sha256)
        {
            bail!("Public interpretation source is not this foreground original");
        }
        if let Some(proof) = input
            .voice
            .as_ref()
            .and_then(|v| v.transcription.as_ref())
            .cloned()
        {
            if proof.actual_transcriber.as_deref() != Some("gpt-transcribe")
                || proof.audio_millis != selected.audio_millis
            {
                bail!("A committed interpretation cannot be replaced");
            }
            let (input, fresh) = app.shared.store.conversation_foreground_interpretation(
                human,
                cfg.entry(),
                &selected.binding,
                &selected.id,
                &selected.dialogue_id,
                &selected.text,
                proof,
            )?;
            return response(app, &input, fresh);
        }
        let path =
            std::path::PathBuf::from(format!("{}.voice", app.shared.config.db_path.display()))
                .join(&selected.id);
        let id = selected.id.clone();
        let hash = selected.audio_sha256.clone();
        let proof = tokio::task::spawn_blocking(move || {
            crate::voice::public_interpretation_source(
                &path,
                &id,
                &hash,
                selected.audio_millis,
                selected.transcription_millis,
            )
        })
        .await??;
        let (input, fresh) = app.shared.store.conversation_foreground_interpretation(
            human,
            cfg.entry(),
            &selected.binding,
            &selected.id,
            &selected.dialogue_id,
            &selected.text,
            proof,
        )?;
        return response(app, &input, fresh);
    }
    if let Some(body) = args.strip_prefix("foreground delegate ") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Delegate {
            binding: String,
            id: String,
            intent_id: String,
            formulation: String,
            source_ids: Vec<String>,
            #[serde(default)]
            live_window: Option<LiveWindow>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct LiveWindow {
            path: String,
            proof: crate::voice::PublicLiveWindow,
        }
        let selected: Delegate = serde_json::from_str(body)?;
        let _ingress = app.shared.conversation_ingress.lock().await;
        // Freeze the listener-owned execution before checking the journal.
        // A later execution cannot inherit the pending request's interrupt.
        let target = if selected.live_window.is_some() {
            boxed(|| avatar_interrupt_snapshot(app, cfg.entry(), human)).await
        } else {
            None
        };
        let (input, fresh) = if let Some(window) = selected.live_window {
            #[cfg(unix)]
            {
                let proof = window.proof;
                let checked = proof.clone();
                let path = std::path::PathBuf::from(window.path);
                let text = tokio::task::spawn_blocking(move || {
                    crate::voice::public_live_window_source(&path, &checked)
                })
                .await??;
                app.shared.store.conversation_foreground_live_delegate(
                    human,
                    cfg.entry(),
                    &selected.binding,
                    &selected.id,
                    &selected.intent_id,
                    &selected.formulation,
                    &selected.source_ids,
                    &text,
                    proof,
                )?
            }
            #[cfg(not(unix))]
            {
                bail!("Private Live journal reader unavailable on this receiver");
            }
        } else {
            app.shared.store.conversation_foreground_delegate(
                human,
                cfg.entry(),
                &selected.binding,
                &selected.id,
                &selected.intent_id,
                &selected.formulation,
                &selected.source_ids,
            )?
        };
        if fresh {
            // Trust the acoustic text validated by the native store, never the
            // provider's formulation, echoed text or an earlier capture.
            let priority = input
                .foreground_delegation
                .as_ref()
                .is_some_and(|delegation| {
                    delegation.live_window.is_some() && foreground_interrupt_requested(&input.text)
                });
            if priority {
                boxed(|| enqueue_avatar_interruption(app, &input, target)).await?;
            } else {
                // Only the existing integrator decides downstream work.
                boxed(|| submit(app.clone(), input.clone())).await?;
            }
        }
        return response(
            app,
            &app.shared
                .store
                .conversation_input_read(human, cfg.entry(), &input.id)?,
            fresh,
        );
    }
    if args == "voice capabilities" {
        let mut result = app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry())?;
        result["voice_available"] = json!(app.shared.config.voice.is_some());
        result["voice_original_hold"] = json!("v1");
        result["voice_avatar_interrupt"] = json!("v1");
        result["voice_again"] = json!("v1");
        result["foreground_retention"] = json!("v1");
        #[cfg(unix)]
        {
            result["foreground_interpretation"] = json!("gpt-transcribe/v1");
        }
        result["voice_default_transcription_profile"] = json!(
            app.shared
                .config
                .voice
                .as_ref()
                .and_then(|voice| voice.default_transcription_profile.as_deref())
        );
        result["voice_transcription_profiles"] = json!(
            app.shared
                .config
                .voice
                .as_ref()
                .map(|v| v.transcription_profiles.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        );
        result["foreground_context"] = json!("v1");
        result["foreground_trace_results"] = json!("v1");
        result["foreground_public_live_transcripts"] = json!("v1");
        #[cfg(unix)]
        {
            result["foreground_live_window"] = json!("journal-input/v1");
        }
        result["foreground_audio_observations"] = json!("v1");
        result["foreground_derived_captions"] = json!("v1");
        result["foreground_guidance"] = json!("v1");
        result["foreground_rollover"] = json!("v1");
        result["foreground_resume"] = json!("v1");
        result["foreground_resume_compaction"] = json!("v1");
        result["foreground_continuation"] = json!("v1");
        result["foreground_completed_reader"] = json!(
            app.shared
                .config
                .voice
                .as_ref()
                .is_some_and(|v| v.completed_transcription_command.is_some())
        );
        result["voice_paired_actor"] = json!("v1");
        result["max_bytes"] = json!(crate::voice::MAX_BYTES);
        result["max_seconds"] = json!(120);
        return Ok(result);
    }
    if let Some(body) = args.strip_prefix("voice submit-human ") {
        return boxed(|| voice_submit(app, human, cfg.entry(), body, VoiceMode::Submit, true))
            .await;
    }
    if let Some(body) = args.strip_prefix("voice submit ") {
        return boxed(|| voice_submit(app, human, cfg.entry(), body, VoiceMode::Submit, false))
            .await;
    }
    if let Some(body) = args.strip_prefix("voice recover ") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Recovery {
            binding: String,
            id: String,
            /// The person asks for a new transcription of exactly this clip.
            /// Without it, only an already completed transcript is read.
            #[serde(default)]
            again: bool,
            #[serde(default)]
            audio_sha256: Option<String>,
            /// The failure they saw: `voice_again.asked` as it was then.
            #[serde(default)]
            asked: Option<u32>,
        }
        let selected: Recovery = serde_json::from_str(body)?;
        let input = app
            .shared
            .store
            .conversation_input_read(human, cfg.entry(), &selected.id)?;
        let mut mode = VoiceMode::Completed;
        if selected.again {
            let asked = selected
                .asked
                .context("A new transcription names the failure it is for")?;
            mode = VoiceMode::Again { asked };
            anyhow::ensure!(
                selected.audio_sha256.is_some()
                    && selected.audio_sha256.as_ref()
                        == input.voice.as_ref().map(|voice| &voice.audio_sha256),
                "A new transcription requires the same voice original"
            );
            let answer = response(app, &input, false)?;
            let state = &answer["voice_again"];
            if state["asked"] != asked || state["offered"] != true {
                return Ok(answer);
            }
        }
        if !matches!(
            input.phase.as_str(),
            "preparation_unconfirmed" | "foreground_captured"
        ) {
            return response(app, &input, false);
        }
        // A Claude-routed clip was captured by its paired actor; its recovery
        // keeps that same selected route. Other recoveries are unchanged.
        let portable_paired = input.portable.is_some() && input.paired_actor;
        let voice = input.voice.context("Original voice capture unavailable")?;
        let mut payload = json!({"binding":selected.binding,"id":selected.id,
            "audio_sha256":voice.audio_sha256,"mime":voice.mime,"capture_stop":voice.capture_stop,"files":input.files,"visual":input.visual,"reply":input.reply,"playback":input.playback,"capture_questions":input.capture_questions});
        if let Some(profile) = voice.transcription_profile {
            payload["transcription_profile"] = json!(profile);
        }
        if let Some(dialogue) = input.foreground_dialogue {
            payload["foreground_dialogue"] = json!(dialogue);
        }
        let payload = payload.to_string();
        return boxed(|| voice_submit(app, human, cfg.entry(), &payload, mode, portable_paired))
            .await;
    }
    if let Some((body, paired)) = args
        .strip_prefix("retry-human ")
        .map(|body| (body, true))
        .or_else(|| args.strip_prefix("retry ").map(|body| (body, false)))
    {
        let selected: Recover = serde_json::from_str(body)?;
        let _ingress = app.shared.conversation_ingress.lock().await;
        let binding = app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry())?;
        if binding["binding"] != selected.binding {
            bail!("Entry changed before recovery");
        }
        let current = app
            .shared
            .store
            .interaction_instruction(&selected.instruction, human)?
            .context("Selected recovery unavailable")?;
        if !super::routing::instruction_available(&app.shared, &current) {
            bail!("Recovery target no longer enrolled");
        }
        let (changed, _) = app.shared.store.conversation_recover_route(
            human,
            cfg.entry(),
            &selected.id,
            &selected.instruction,
            paired,
        )?;
        let reference = crate::interaction::InputReference::Conversation(selected.id.clone());
        if changed
            && boxed(|| {
                super::dialogue::dispatch_original(app, &selected.instruction, human, &reference)
            })
            .await
            .is_err()
        {
            app.shared
                .store
                .interaction_unfinished(&selected.instruction, human)?;
        }
        return response(
            app,
            &app.shared
                .store
                .conversation_input_read(human, cfg.entry(), &selected.id)?,
            false,
        );
    }
    if let Some(body) = args.strip_prefix("route ") {
        let selected: Resolve = serde_json::from_str(body)?;
        let _ingress = app.shared.conversation_ingress.lock().await;
        let binding = app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry())?;
        if binding["binding"] != selected.binding {
            bail!("Entry changed before routing selection");
        }
        let input = app
            .shared
            .store
            .conversation_input_read(human, cfg.entry(), &selected.id)?;
        boxed(|| deliver(app, input, Some(&selected.selector))).await?;
        return response(
            app,
            &app.shared
                .store
                .conversation_input_read(human, cfg.entry(), &selected.id)?,
            false,
        );
    }
    if let Some(page) = args.strip_prefix("list ") {
        let parts: Vec<_> = page.split_whitespace().collect();
        if parts.is_empty()
            || parts.len() > 2
            || parts
                .get(1)
                .is_some_and(|value| !matches!(*value, "before" | "after"))
        {
            bail!("Expected input list CURSOR [before|after]");
        }
        let mut page = app.shared.store.conversation_input_page(
            human,
            cfg.entry(),
            parts[0].parse()?,
            parts.get(1) != Some(&"after"),
        )?;
        if let Some(items) = page["items"].as_array_mut() {
            let clips: Vec<_> = items
                .iter()
                .filter(|item| item["voice"].is_object())
                .filter_map(|item| item["id"].as_str())
                .collect();
            let asked = app.shared.store.conversation_voice_asked(&clips)?;
            for item in items {
                if let Some(id) = item["id"].as_str().map(str::to_owned) {
                    decorate_recovery(app, human, cfg.entry(), &id, item)?;
                    if item["voice"].is_object() {
                        let input =
                            app.shared
                                .store
                                .conversation_input_read(human, cfg.entry(), &id)?;
                        decorate_voice(app, &input, &asked, item)?;
                    }
                }
            }
        }
        page["routing_choices"] = choices(app)?;
        return Ok(page);
    }
    if let Some(args) = args.strip_prefix("trace-text ") {
        let fields: Vec<_> = args.split_whitespace().collect();
        let [id, source, offset] = fields.as_slice() else {
            bail!("Expected original, trace source and offset");
        };
        return app.shared.store.conversation_trace_text(
            human,
            cfg.entry(),
            id,
            source,
            offset.parse()?,
        );
    }
    if let Some(after) = args.strip_prefix("stream ") {
        // The paired human's integrator stream: every original, reply and
        // status recorded at ingest, in capture order (read-only).
        let after = match after.trim() {
            "newest" => app.shared.store.integrator_stream_newest(human)?,
            after => after
                .parse()
                .context("Expected input stream AFTER or newest")?,
        };
        return app.shared.store.integrator_stream_page(
            human,
            after,
            crate::store::INTEGRATOR_STREAM_PAGE,
        );
    }
    if let Some(args) = args.strip_prefix("telegram-list ") {
        let fields: Vec<_> = args.split_whitespace().collect();
        let [cursor, direction] = fields.as_slice() else {
            bail!("Expected Telegram cursor and direction");
        };
        if !matches!(*direction, "before" | "after") {
            bail!("Invalid Telegram direction");
        }
        return app.shared.store.conversation_telegram_page(
            human,
            cfg.entry(),
            cursor.parse()?,
            *direction == "before",
        );
    }
    if let Some(args) = args.strip_prefix("trace-results ") {
        let fields: Vec<_> = args.split_whitespace().collect();
        let [id, instruction, before] = fields.as_slice() else {
            bail!("Expected trace original, instruction and result cursor");
        };
        return app.shared.store.conversation_input_trace_results(
            human,
            cfg.entry(),
            id,
            instruction,
            before.parse()?,
        );
    }
    if let Some(args) = args.strip_prefix("trace-result ") {
        let fields: Vec<_> = args.split_whitespace().collect();
        let [id, source] = fields.as_slice() else {
            bail!("Expected trace original and canonical delivery");
        };
        return app
            .shared
            .store
            .conversation_input_trace_result(human, cfg.entry(), id, source);
    }
    if let Some(id) = args.strip_prefix("trace ") {
        let mut trace = app
            .shared
            .store
            .conversation_input_trace(human, cfg.entry(), id)?;
        if let Some(routes) = trace["routes"].as_array_mut() {
            let single = routes.len() == 1;
            for route in routes {
                let target: SessionKey = serde_json::from_value(route["target"].clone())?;
                route["label"] = json!(super::routing::label(&app.shared, target));
                if single
                    && route["target_available"] == true
                    && route["native_acceptance"] == true
                    && let Some(instruction) = route["instruction"].as_str()
                    && let Ok(Some(local)) = super::routing::active_conversation_turn(
                        &app.shared,
                        human,
                        cfg.entry(),
                        id,
                        instruction,
                        target,
                    )
                {
                    route["active_execution"] = json!({
                        "status":"running", "instruction":instruction, "local_turn":local,
                    });
                }
            }
        }
        return Ok(trace);
    }
    if let Some(id) = args.strip_prefix("status ") {
        return response(
            app,
            &app.shared
                .store
                .conversation_input_read(human, cfg.entry(), id)?,
            false,
        );
    }
    let (raw, private_host_access) = if let Some(raw) = args.strip_prefix("submit-human ") {
        (raw, true)
    } else {
        (
            args.strip_prefix("submit ")
                .context("Expected input submit JSON, status UUID or list cursor")?,
            false,
        )
    };
    let request: Submit = serde_json::from_str(raw)?;
    // A reply that selects something (a topic view's session destination, a
    // result card's session, a live question's answer, a handoff
    // acknowledgement) is routed by Gateway itself, as before the general was
    // served by Claude; it is not addressed to its model. An explicit Claude
    // target never silently goes to another session instead.
    let selects = request
        .reply
        .as_ref()
        .is_some_and(crate::store::ConversationReply::routes_by_gateway);
    anyhow::ensure!(
        !(selects && matches!(request.target, Some(InputTarget::Claude))),
        "An explicit Claude target cannot also select a session; send it without the selection"
    );
    // Core M4: the web client and the Gateway client API resolve the owning
    // engine of the entry conversation before anything is captured. What the
    // submission is comes first (SabioAstra r3 #1797-2): a typed stop is the
    // conversation's Stop, journaled as a control as Telegram's is, never a
    // message for the owning engine's turn; a selecting reply goes where it
    // selects, and that session's own route resolves its owner
    // (routing::dispatch), never the entry's turn.
    let dedup = format!("web:{}", request.id);
    // A typed control goes to the conversation it selects, resolved before
    // its owner (SabioAstra r4 #1797-1): a Stop or Resume of a selected
    // session owned by the new core is that session's control, journaled
    // for it; the general's own, without a selection, is the general's.
    let plain = request.files.is_empty() && request.visual.is_none();
    let selector = crate::interaction::explicit_selector(&request.text);
    let control = web_control(
        selector.map_or(request.text.as_str(), |(_, body)| body),
        plain,
    );
    // Any other command: with a conversation of the new core selected it is
    // that conversation's, which answers it as it answers Telegram's. The
    // answer to a live question is an answer, whatever it starts with.
    let answers = request
        .reply
        .as_ref()
        .is_some_and(crate::store::ConversationReply::answers_question);
    let command = crate::telegram::normalize_command(
        selector.map_or(request.text.as_str(), |(_, body)| body),
        None,
    )
    .filter(|_| plain && control.is_none() && (selector.is_some() || !answers));
    // What waited never acts as an order (SabioFable on #1788): a word about
    // what ran then would stop what runs now. Where an order could be read,
    // which is what `web_control` looks at, it is refused and nothing is kept;
    // the person says it again. What was taken in time is not looked at again:
    // one sent again is answered from where it was taken, in each of the places
    // that know it, and the journal applies what it accepted.
    let late =
        plain && is_late(request.given_ago_ms) && !crate::engine_flag::EngineFlag::applying_one();
    if super::stop_all::typed_in_app(command.as_ref()) {
        anyhow::ensure!(
            !late || super::stop_all::known_in_app(&app.shared, &request.id)?,
            WAITED
        );
        anyhow::ensure!(
            super::stop_all::ordered_in_app(&app.shared),
            super::stop_all::in_app_text(&app.shared)
        );
        anyhow::ensure!(
            private_host_access,
            "Only this daimon's own person stops or resumes everything, in their own session of the app. Nothing was changed"
        );
        super::stop_all::from_app(app, human, &request.id, &request.text)?;
        return Ok(journaled_receipt(app, human, cfg, &request, None));
    }
    let flag = &app.shared.engine_flag;
    let capturing = !crate::engine_flag::EngineFlag::applying_one() && flag.enabled();
    // An original this engine already retained is its own: answered below
    // from its row, never journaled besides.
    let retained = capturing
        && app
            .shared
            .store
            .conversation_input_read(human, cfg.entry(), &request.id)
            .is_ok();
    // Sent again under its id: whatever its text would select now (a renamed
    // topic, another page), it stays where it went first, once.
    if capturing
        && !retained
        && let Some(first) = flag.admitted(&dedup)?
    {
        let sent = |field: &str| first.payload[field].as_str().map(str::to_owned);
        anyhow::ensure!(
            sent("typed")
                .or(sent("text"))
                .is_none_or(|text| text == request.text),
            "Original conversation input identity is immutable"
        );
        return Ok(journaled_receipt(
            app,
            human,
            cfg,
            &request,
            sent("binding"),
        ));
    }
    // So does a command a Topic of this engine took under this id: `/new`
    // leaves nothing the first page's selection names.
    if command.is_some()
        && let Ok(id) = Uuid::parse_str(&request.id)
        && app
            .shared
            .store
            .update_taken(super::telegram_ingress::app_command_update(id))?
    {
        return Ok(journaled_receipt(app, human, cfg, &request, None));
    }
    // Nor is it one of those that this conversation has already.
    if late
        && !retained
        && app
            .shared
            .store
            .conversation_input_read(human, cfg.entry(), &request.id)
            .is_err()
    {
        bail!(WAITED);
    }
    // Nothing is journaled, and so nothing takes effect, for a page that
    // shows another entry generation (SabioAstra on #1922, 2): the same check
    // the retained original has.
    if capturing && !retained {
        let current = app
            .shared
            .store
            .conversation_request_binding(human, cfg.entry())?;
        anyhow::ensure!(
            current["binding"] == request.binding,
            "The conversation changed since this page showed it: nothing was changed. Reload it and send again"
        );
    }
    // `/cancel` withdraws what waits in this store to go to a conversation they
    // chose, also while that one is held, when it takes no command.
    if !retained && matches!(&command, Some((name, args)) if name == "/cancel" && args.is_empty()) {
        let only = match (selector, request.reply.as_ref().filter(|_| selects)) {
            (Some(_), reply) => selected_target(
                app,
                human,
                cfg,
                selector.map(|(name, _)| name),
                reply,
                "nothing was withdrawn",
            )?,
            // One that is not found is not every conversation: only without a
            // selection does it withdraw all that waits.
            (None, Some(reply)) => Some(
                app.shared
                    .store
                    .conversation_selected_key(human, reply)?
                    .context("The selected conversation is no longer available: nothing was withdrawn. Select the conversation again")?,
            ),
            (None, None) => None,
        };
        super::new_core::withdraw_waiting(app, human, only, cfg.entry(), &request.id)?;
        return Ok(journaled_receipt(app, human, cfg, &request, None));
    }
    // Every target indication is resolved, together and by the names the
    // topics have now, before anything is emitted (SabioAstra r6 and r7
    // #1797-1, and on #1922, 1): the person is told of one that is invalid or
    // contradictory, no conversation changes, and no model reads it.
    let selected = if control.is_some() || command.is_some() {
        selected_target(
            app,
            human,
            cfg,
            selector.map(|(name, _)| name),
            request
                .reply
                .as_ref()
                .filter(|_| selects && !(command.is_some() && answers)),
            if control.is_some() {
                "nothing was stopped or resumed"
            } else {
                "nothing was changed"
            },
        )?
    } else {
        None
    };
    let target = selected.unwrap_or(cfg.entry());
    // The general's own typed commands travel as its text, which its entry
    // reads (also an earlier one), but for those an earlier entry would give
    // to its model.
    let own = command
        .clone()
        .filter(|_| !retained && selected.is_some_and(|topic| topic != cfg.entry()));
    let commands = command.is_some();
    let queued = command.filter(|(name, _)| {
        !retained
            && (selected.is_some()
                || matches!(
                    name.as_str(),
                    "/status"
                        | "/pending"
                        | "/model"
                        | "/effort"
                        | "/think"
                        | "/rename"
                        | "/new"
                        | "/clear"
                ))
    });
    let queued = match queued {
        Some(command) if flag.enabled() && flag.foreign(target)? => Some(command),
        _ => None,
    };
    if let Some((name, args)) = queued {
        super::new_core::queue_command(
            app,
            target,
            &dedup,
            &serde_json::json!({
                "op": "command", "command": name, "args": args, "author": human,
                "client_id": request.id, "binding": request.binding, "typed": request.text,
                "return": super::new_core::web_return(cfg.entry(), &request.id),
            }),
        )?;
        return Ok(journaled_receipt(app, human, cfg, &request, None));
    }
    // `/goal` has its own way, which says where it is not offered.
    if let Some((name, args)) = own.filter(|(name, _)| name != "/goal") {
        anyhow::ensure!(
            OWN_COMMANDS.contains(&name.as_str()),
            "{name} is not available from the app for this Topic{}. Nothing was changed",
            if app.shared.config.telegram.enabled {
                ": send it there in Telegram"
            } else {
                ""
            }
        );
        // A Topic of this engine has `/clear` as `/new` with no name.
        let command = if name == "/clear" {
            "/new".to_owned()
        } else {
            format!("{name} {args}")
        };
        return own_command(app, human, cfg, &request, target, &command).await;
    }
    // The person writes to the Claude body, which is a conversation of the new
    // core: signed over Matrix, and never the general's, on either engine.
    let signed = matches!(request.target, Some(InputTarget::Claude))
        && cfg
            .claude_foreground
            .as_ref()
            .is_some_and(|claude| claude.new_core_conversation.is_some());
    // With the old engine off, or the general on the new core, no general of
    // this engine reads `#Topic ...` to send it on: the Gateway routes it, as
    // it does a selection, with no model.
    let selects = selects
        || (!retained
            && control.is_none()
            && !matches!(request.target, Some(InputTarget::Claude))
            && super::routing::picked_for_gateway(app, cfg.entry(), &request.text)?);
    // Nobody serves the one it selects: its Stop is answered like the rest.
    let stays = selected.is_some() && flag.nobody_answers(target)?;
    let control_item = |op: &str| {
        serde_json::json!({
            "op": op, "client_id": request.id, "author": human,
            "binding": request.binding, "typed": request.text,
            "return": super::new_core::web_return(cfg.entry(), &request.id),
        })
    };
    let route = if retained || (signed && control.is_none()) {
        crate::engine_flag::Route::Here(None)
    } else if let Some(op) = control.filter(|op| *op == "resume" || stays) {
        flag.admit(
            target,
            crate::engine_flag::EntryPoint::Web,
            crate::engine_flag::IngressKind::Control,
            &dedup,
            || control_item(op),
        )?
    } else if control == Some("stop") && selected.is_some() && flag.foreign(target)? {
        app.shared.engine_flag.stop_first(
            target,
            crate::engine_flag::EntryPoint::Web,
            &dedup,
            || control_item("stop"),
        )?
    } else if selects || selected.is_some() {
        crate::engine_flag::Route::Here(None)
    } else if web_stop(&request.text, plain) {
        app.shared.engine_flag.stop_or_keep(
            cfg.entry(),
            crate::engine_flag::EntryPoint::Web,
            &dedup,
            || control_item("stop"),
            || super::telegram_ingress::at_rest(app, cfg.entry()),
        )?
    } else {
        let entry = cfg.entry();
        if !commands {
            super::telegram_ingress::moves_from_app(app, entry, human)?;
        }
        // The files go with the journal item as files (SabioAstra r4
        // #1797-3): the new core reads no reference into this store. The same
        // while it moves there.
        let files = if plain {
            Vec::new()
        } else {
            super::new_core::files_to_hand(app, entry, &request.files, request.visual.as_ref())?
        };
        app.shared.engine_flag.admit(
            cfg.entry(),
            crate::engine_flag::EntryPoint::Web,
            crate::engine_flag::IngressKind::Human,
            &dedup,
            // One representation per entry point: the canonical web fields
            // (text, client id, author, audience) and, for this engine's own
            // replay, the request itself.
            || {
                serde_json::json!({
                    "text": request.text, "client_id": request.id, "author": human,
                    "audience": serde_json::Value::Null,
                    "submit": raw, "private_host_access": private_host_access,
                    "files": files, "client": request.client,
                    // #1785: where the new core's answer is shown.
                    "return": super::new_core::web_return(cfg.entry(), &request.id),
                })
            },
        )?
    };
    if route == crate::engine_flag::Route::Journaled {
        super::new_core::say_asleep(app, target, &request.id, None);
        return Ok(journaled_receipt(app, human, cfg, &request, None));
    }
    let _confirm = app.shared.engine_flag.confirm_on_drop(route);
    // A Claude-served general takes every original through its Claude route,
    // files and a visual selection included (the routed Claude attachments
    // contract), except the deploy canary's explicit #target probe (see
    // takes_general_claude_route). An explicit Claude target of a Codex
    // general stays text.
    if !selects
        && takes_general_claude_route(
            matches!(request.target, Some(InputTarget::Claude)),
            cfg.general_claude(cfg.entry()).is_some(),
            &request.text,
            request.client,
        )
    {
        let attachments = cfg.general_claude(cfg.entry()).is_some();
        anyhow::ensure!(
            attachments || (request.visual.is_none() && request.files.is_empty()),
            "The private Claude route currently accepts text without files"
        );
        let receiver = cfg
            .claude_foreground
            .as_ref()
            .context("Claude is unavailable")?;
        if receiver.interaction_direct && !signed {
            anyhow::ensure!(
                private_host_access,
                "Claude requires the paired Interaction actor"
            );
            let _ingress = app.shared.conversation_ingress.lock().await;
            let store = &app.shared.store;
            // Device-reported context (a reply reference, playback progress)
            // is retained and reaches Claude beside the text.
            let (input, fresh) = store.capture_portable_turn_with_context(
                human,
                cfg.entry(),
                &request.binding,
                &request.id,
                &request.text,
                &receiver.transport.source,
                request.visual,
                request.files,
                None,
                request.reply,
                request.playback,
                request.client,
            )?;
            if fresh && !boxed(|| stop_general(app, &input)).await? && !steer_general(app, &input)?
            {
                boxed(|| admit_portable(app, &input)).await?;
            }
            return response(
                app,
                &store.conversation_input_read(human, cfg.entry(), &input.id)?,
                fresh,
            );
        }
        // The signed private route carries text only: a human message is never
        // refused for its device-reported context, which is left out here.
        let context_omitted = request.reply.is_some() || request.playback.is_some();
        if context_omitted {
            tracing::info!(
                input_id = %request.id,
                reply = request.reply.is_some(),
                playback = request.playback.is_some(),
                "Private Claude route leaves device-reported context out of the original"
            );
        }
        let origin = receiver
            .interaction_origin
            .as_ref()
            .context("Claude is unavailable")?;
        super::matrix::commission::runs_in(app, receiver)?;
        let (input, fresh) = {
            let _ingress = app.shared.conversation_ingress.lock().await;
            app.shared.store.conversation_private_matrix_capture(
                human,
                cfg.entry(),
                &request.binding,
                &request.id,
                &request.text,
                &origin.source,
                &receiver.transport.source,
                private_host_access,
                request.client,
            )?
        };
        if fresh && input.phase == "retained" {
            let (app, cfg, origin) = (app.clone(), cfg.clone(), origin.clone());
            tokio::spawn(async move {
                let result =
                    boxed(|| super::matrix::submit_claude_original(&app, &cfg, &input, &origin))
                        .await;
                if let Err(error) = &result {
                    if signed {
                        super::matrix::commission::not_taken(&app, &input, error);
                    }
                    tracing::warn!(input_id = %input.id,
                        "Private Claude input ended before authenticated reply readback");
                }
                if app
                    .shared
                    .store
                    .conversation_private_matrix_finish_unsent(&input)
                    .is_err()
                {
                    tracing::warn!(input_id = %input.id, "Private Claude unsent outcome unavailable");
                }
            });
        }
        let mut value = response(
            app,
            &app.shared
                .store
                .conversation_input_read(human, cfg.entry(), &request.id)?,
            fresh,
        )?;
        if context_omitted {
            value["context_omitted"] = json!(true);
        }
        return Ok(value);
    }
    // Preserve capture/handoff order for this configured integrating entry. The
    // lock is released before native acknowledgments, so later steering proceeds.
    if crate::interaction::explicit_selector(&request.text).is_none()
        && app
            .shared
            .store
            .conversation_input_read(human, cfg.entry(), &request.id)
            .is_err()
    {
        boxed(|| super::conversation_requests::validate_reply(app, human, request.reply.as_ref()))
            .await?;
    }
    let interruption_targets = boxed(|| super::voice::snapshot(app)).await;
    let _ingress = app.shared.conversation_ingress.lock().await;
    let (input, fresh) = app.shared.store.conversation_input_capture_from(
        human,
        cfg.entry(),
        &request.binding,
        &request.id,
        &request.text,
        request.reply,
        request.visual,
        request.playback,
        request.files,
        private_host_access,
        request.client,
    )?;
    if fresh
        && input.phase == "answered"
        && input
            .reply
            .as_ref()
            .is_some_and(|reply| reply.source.starts_with("handoff-ack:"))
    {
        app.shared.handoff_ready.notify_one();
    }
    if fresh && input.phase == "retained" {
        if let Err(error) = boxed(|| {
            super::voice::INTERRUPT_TARGETS
                .scope(interruption_targets, deliver(app, input.clone(), None))
        })
        .await
        {
            app.shared
                .store
                .conversation_input_finish(human, &input.id)?;
            return Err(error);
        }
    }
    response(
        app,
        &app.shared
            .store
            .conversation_input_read(human, cfg.entry(), &input.id)?,
        fresh,
    )
}

/// A paired human's plain-text original of a Claude-served general: the kind
/// that may steer its running turn or stop it.
fn general_plain_text(app: &App, input: &ConversationInput) -> bool {
    super::general::claude(&app.shared, input.entry).is_some()
        && input.paired_actor
        && input.files.is_empty()
        && input.visual.is_none()
        && input.voice.is_none()
}

/// A paired human's original of a Claude-served general that may steer its
/// running turn: plain text, text with attached files, or a committed voice
/// transcript. Visual originals and voice still awaiting its transcript keep
/// their own turn.
fn general_steerable(app: &App, input: &ConversationInput) -> bool {
    super::general::claude(&app.shared, input.entry).is_some()
        && input.paired_actor
        && input.visual.is_none()
        && input
            .voice
            .as_ref()
            .is_none_or(|voice| voice.transcription.is_some())
}

/// A typed stop order or `/interrupt` in a Claude-served general while one of
/// its turns runs is the same scoped interruption as in Telegram: the worker's
/// native interrupt when it negotiated one, confirmed only when the harness
/// confirmed it. It is consumed as a control, never a prompt or a steer.
/// False keeps it an ordinary original (no running turn).
async fn stop_general(app: &App, input: &ConversationInput) -> Result<bool> {
    if !general_plain_text(app, input)
        || !web_stop(&input.text, true)
        || !app.stop_order_interrupt(input.entry, None).await
    {
        return Ok(false);
    }
    app.shared.store.portable_input_interruption(input)?;
    Ok(true)
}

/// The receipt of a submission that waits for the conversation's owning
/// engine, for the page `binding` names (this one's, unless it was sent
/// first from another). The dashboard takes none without the entry it is for:
/// the person would read a journaled message as unconfirmed.
/// The commands of a Topic of this engine that the app gives it as Telegram
/// does.
const OWN_COMMANDS: [&str; 7] = [
    "/status", "/model", "/effort", "/think", "/rename", "/new", "/clear",
];

/// A command for a Topic of this engine selected in the app: its Telegram
/// handler runs, once per request, and its answer is shown in the app.
async fn own_command(
    app: &App,
    human: i64,
    cfg: &crate::interaction::InteractionConfig,
    request: &Submit,
    target: SessionKey,
    command: &str,
) -> Result<Value> {
    let current = app
        .shared
        .store
        .conversation_request_binding(human, cfg.entry())?;
    anyhow::ensure!(
        current["binding"] == request.binding,
        "The conversation changed since this page showed it: nothing was changed. Reload it and send again"
    );
    let flag = &app.shared.engine_flag;
    let command = command.trim_end();
    // Held as any effect here is, so that no handover rests under it.
    let route = flag.try_direct(target)?;
    anyhow::ensure!(
        !flag.asleep(target)?,
        "The engine that served this conversation is switched off: {command} was not taken and nothing was changed"
    );
    anyhow::ensure!(
        matches!(route, crate::engine_flag::Route::Here(_)),
        "The conversation is moving between engines now: {command} was not taken and nothing was changed. Send it again in a moment"
    );
    let _confirm = flag.confirm_on_drop(route);
    let id = Uuid::parse_str(&request.id)?;
    let told = super::telegram_ingress::run_app_command(app, target, human, id, command).await?;
    if let Some(text) = told {
        let key = daimon_engine_flag::ConversationKey::new(format!(
            "{}:{}",
            target.chat_id, target.thread_id
        ));
        let id = format!("own-{}", request.id);
        super::new_core::answer_at(app, &id, &key, None, Some(&request.id), text)?;
    }
    Ok(journaled_receipt(app, human, cfg, request, None))
}

fn journaled_receipt(
    app: &App,
    human: i64,
    cfg: &crate::interaction::InteractionConfig,
    request: &Submit,
    binding: Option<String>,
) -> Value {
    let mut receipt = json!({
        "id": request.id, "phase": "journaled",
        "binding": binding.unwrap_or_else(|| request.binding.clone()),
    });
    // It is journaled: an entry that cannot be read now never turns that into
    // a refusal.
    if let Ok(entry) = app
        .shared
        .store
        .conversation_request_binding(human, cfg.entry())
    {
        receipt["entry_binding"] = entry["entry_binding"].clone();
    }
    receipt
}

/// The conversation a control or a command selects: by `#Name`, read with the
/// names the topics have now, by the app's selection, or by both when they
/// agree. `None`: nothing is selected. An indication that names nothing, more
/// than one conversation, another's conversation or not the one the other
/// indication names is refused, saying what (`nothing`) did not happen.
fn selected_target(
    app: &App,
    human: i64,
    cfg: &crate::interaction::InteractionConfig,
    named: Option<&str>,
    reply: Option<&crate::store::ConversationReply>,
    nothing: &str,
) -> Result<Option<SessionKey>> {
    let store = &app.shared.store;
    let typed = match named {
        Some(name) => {
            let found = super::routing::profile(&app.shared)?.resolve(name);
            anyhow::ensure!(
                found.len() == 1,
                "#{name} names no single conversation: {nothing}. Select the conversation again"
            );
            Some(found[0])
        }
        None => None,
    };
    let replied = match reply {
        Some(reply) => Some(
            store
                .conversation_reply_target(human, cfg.entry(), reply)?
                .with_context(|| {
                    format!("The selected conversation is no longer available: {nothing}. Select the conversation again")
                })?,
        ),
        None => None,
    };
    if let (Some(typed), Some(replied)) = (typed, replied) {
        anyhow::ensure!(
            typed == replied,
            "#{} and the selected conversation disagree: {nothing}. Select one conversation",
            named.unwrap_or_default()
        );
    }
    let selected = typed.or(replied);
    if let Some(target) = selected {
        anyhow::ensure!(
            store.get_session(target)?.is_none() || store.session_creator(target)? == human,
            "The selected conversation is not yours: {nothing}"
        );
    }
    Ok(selected)
}

/// The conversation control a typed app message is, if any, with nothing
/// attached: `stop` (`/interrupt`, `/stop` or a stop phrase) or `resume`.
pub(super) fn web_control(body: &str, plain: bool) -> Option<&'static str> {
    if !plain {
        return None;
    }
    if crate::stop_phrase::is_stop_order(body.trim()) {
        return Some("stop");
    }
    // Read as every command is, so that no spelling of a control is taken
    // for another command (SabioAstra on #1922).
    match crate::telegram::normalize_command(body, None)? {
        (_, args) if !args.is_empty() => None,
        (name, _) => match name.as_str() {
            "/stop" | "/interrupt" => Some("stop"),
            "/resume" => Some("resume"),
            _ => None,
        },
    }
}

/// A typed stop order of the app: `/interrupt`, `/stop` or a stop phrase,
/// with nothing attached. One rule for the conversation's owning engine,
/// whichever it is (SabioAstra r3 #1797-2).
pub(super) fn web_stop(text: &str, plain: bool) -> bool {
    web_control(text, plain) == Some("stop")
}

/// Whether the worker proved a steer never reached the native session: a
/// rejection, or a turn that requires a fresh execution. Human and delivery
/// steers of the general read this one rule.
pub(super) fn steer_proven_unsent(error: &CodexSteerError) -> bool {
    matches!(
        error,
        CodexSteerError::Rejected(_) | CodexSteerError::FreshExecutionRequired
    )
}

/// Offer a fresh portable original of a Claude-served general to its running
/// turn, as Codex steers its general. False keeps the queued behavior: no
/// running turn offered steering, or an earlier original still waits. True
/// means the original was steered, or held behind an earlier unresolved
/// steer: it is admitted, in ingress order, once that steer resolves, so a
/// later original never overtakes an earlier one the worker refuses. A steer
/// the worker proves unsent returns to the queue; one that may have reached
/// the native session stays unconfirmed and is never resent.
fn steer_general(app: &App, input: &ConversationInput) -> Result<bool> {
    // A typed command keeps its own turn; a spoken one is ordinary speech.
    if !general_steerable(app, input)
        || (input.voice.is_none() && input.text.trim_start().starts_with('/'))
    {
        return Ok(false);
    }
    // Attached files reach the running turn as references to the retained
    // originals, as a fresh turn receives them; files that no longer verify,
    // or a steer over the native byte limit, keep the original's own turn.
    // A voice transcript carries its machine-transcription attribution, as
    // its fresh turn would, followed by the reference to its retained clip.
    let text = if let Some(voice) = &input.voice {
        let Some(prompt) = super::foreground::portable_transcription_prompt(input) else {
            return Ok(false);
        };
        if input.files.is_empty() {
            prompt
        } else {
            if !crate::voice::original_clip_matches(&input.files, &voice.audio_sha256) {
                return Ok(false);
            }
            let Ok(references) = crate::files::rendered(&app.shared.config.db_path, &input.files)
            else {
                tracing::warn!(input = %input.id, "Retained voice original did not verify; the original keeps its own turn");
                return Ok(false);
            };
            if prompt.len() + references.len() + 1024 > 16 * 1024 {
                return Ok(false);
            }
            format!("{prompt}{references}")
        }
    } else if input.files.is_empty() {
        input.portable_prompt()
    } else {
        let Ok(references) = crate::files::rendered(&app.shared.config.db_path, &input.files)
        else {
            tracing::warn!(input = %input.id, "Retained files did not verify; the original keeps its own turn");
            return Ok(false);
        };
        if input.text.len() + references.len() + 1024 > 16 * 1024 {
            return Ok(false);
        }
        format!("{}{references}", input.portable_prompt())
    };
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
    match app.shared.store.portable_steer_begin(input, local)? {
        crate::store::PortableSteerBegin::Begun => {}
        crate::store::PortableSteerBegin::Held => return Ok(true),
        crate::store::PortableSteerBegin::Declined => return Ok(false),
    }
    let (send, receive) = oneshot::channel();
    let shared = app.shared.clone();
    let (id, human) = (input.id.clone(), input.human);
    let packet = CodexSteerRequest {
        tool_output: None,
        observation: None,
        images: vec![],
        admission_check: Some(crate::codex::SteerInputAdmission::Sync(Arc::new(
            move || shared.store.portable_steer_validate(human, &id, local),
        ))),
        client_message_id: Some(format!(
            "{}{}",
            super::foreground::GENERAL_HUMAN_STEER,
            input.id
        )),
        text,
        goal: None,
        response: send,
    };
    if active.sender.send(packet).is_err() {
        // The turn ended before the request reached it.
        return Ok(!app.shared.store.portable_steer_known_unsent(input, local)?);
    }
    let (app, input) = (app.clone(), input.clone());
    tokio::spawn(async move {
        // The native receipt is recorded by the turn itself; a correction may
        // wait for a tool boundary, so there is no local deadline.
        let answer = receive.await;
        let _ingress = app.shared.conversation_ingress.lock().await;
        let result: Result<()> = match answer {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) if steer_proven_unsent(&error) => app
                .shared
                .store
                .portable_steer_known_unsent(&input, local)
                .map(|requeued| {
                    if !requeued {
                        tracing::warn!("General steer was already settled");
                    }
                }),
            _ => app.shared.store.portable_steer_unconfirmed(&input, local),
        };
        if let Err(error) = result {
            tracing::warn!(%error, "General steer outcome retained without automatic replay");
        }
        // The steer is resolved: its own original (when proven unsent) and
        // the originals held behind it take their turns in ingress order.
        admit_general_released(&app, &input).await;
    });
    Ok(true)
}

/// Owner-local authenticated Tribu admission shares the existing original,
/// controller, native writer and return surface. It is not a browser endpoint.
/// A Telegram text original in a Claude-served general takes the same Claude
/// route as an app original. Its identity derives from the retained update,
/// so a repeated update is the same original and never a second turn.
pub(super) async fn submit_general_telegram(
    app: &App,
    human: i64,
    update: i64,
    text: &str,
) -> Result<Value> {
    let (_, binding, id) = general_telegram_original(app, human, update)?;
    app.shared.store.general_telegram_origin(&id, update)?;
    command(
        app,
        human,
        &format!(
            "submit-human {}",
            // Written in Telegram: its turn says so ("From: Telegram").
            json!({"binding": binding, "id": id, "text": text, "client": crate::client_surface::ClientSurface::TELEGRAM})
        ),
    )
    .await
}

/// The owner, binding and update-derived identity of a Telegram original of
/// a Claude-served general.
fn general_telegram_original(
    app: &App,
    human: i64,
    update: i64,
) -> Result<(crate::interaction::InteractionConfig, String, String)> {
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(
        cfg.human_id == human && cfg.general_claude(cfg.entry()).is_some(),
        "The general conversation is not served by Claude"
    );
    let binding = app
        .shared
        .store
        .interaction_presentation_list(human, cfg.entry(), 0, 0)?["binding"]
        .as_str()
        .context("General conversation binding unavailable")?
        .to_owned();
    let id = uuid::Uuid::new_v5(
        &uuid::Uuid::NAMESPACE_URL,
        format!("telegram:{}:{update}", app.shared.bot_id).as_bytes(),
    )
    .to_string();
    Ok((cfg, binding, id))
}

/// Whether the original of this Telegram update is already retained, so a
/// repeated update neither downloads its media nor captures it again.
pub(super) fn general_telegram_original_retained(
    app: &App,
    human: i64,
    update: i64,
) -> Result<bool> {
    let (cfg, _, id) = general_telegram_original(app, human, update)?;
    Ok(app
        .shared
        .store
        .conversation_input_read(human, cfg.entry(), &id)
        .is_ok())
}

/// A Telegram voice clip (after its committed transcription) or a direct
/// file/photo original of a Claude-served general takes the same Claude route
/// as its text, with the routed Claude attachments contract. Its identity
/// derives from the retained update, so a repeated update is the same
/// original and never a second turn.
pub(super) async fn submit_general_telegram_original(
    app: &App,
    human: i64,
    update: i64,
    text: &str,
    files: Vec<crate::files::FileReference>,
    voice: Option<crate::store::ConversationVoice>,
) -> Result<Value> {
    let (cfg, binding, id) = general_telegram_original(app, human, update)?;
    app.shared.store.general_telegram_origin(&id, update)?;
    let receiver = cfg
        .general_claude(cfg.entry())
        .context("The general conversation is not served by Claude")?;
    let _ingress = app.shared.conversation_ingress.lock().await;
    // Written in Telegram: its turn says so ("From: Telegram"), as a routed
    // topic's does.
    let (input, fresh) = app.shared.store.capture_portable_turn(
        human,
        cfg.entry(),
        &binding,
        &id,
        text,
        &receiver.transport.source,
        None,
        files,
        voice,
        Some(crate::client_surface::ClientSurface::TELEGRAM),
    )?;
    // An attachment joins a running turn that offered steering, as text does.
    if fresh && !steer_general(app, &input)? {
        admit_portable(app, &input).await?;
    }
    response(
        app,
        &app.shared
            .store
            .conversation_input_read(human, cfg.entry(), &input.id)?,
        fresh,
    )
}

/// Admit, in ingress order, the general originals that are retained again
/// after a steer resolved: the requeued steer itself and the originals held
/// behind it. One that cannot be admitted is finished known unsent, a visible
/// outcome, so nothing stays silently retained.
async fn admit_general_released(app: &App, input: &ConversationInput) {
    let store = &app.shared.store;
    let released = match store.portable_steer_release(input) {
        Ok(released) => released,
        Err(error) => {
            tracing::warn!(%error, "General originals held behind a steer were not released");
            return;
        }
    };
    for held in released {
        if let Err(error) = admit_portable(app, &held).await {
            tracing::warn!(%error, "General original finished known unsent after its steer");
            if let Err(error) = store.conversation_input_finish(held.human, &held.id) {
                tracing::warn!(%error, "General original outcome unavailable");
            }
        }
    }
}

/// Queue a retained original of the selected Claude route on its worker.
/// An original that cannot be scheduled is finished known unsent.
pub(super) async fn admit_portable(app: &App, input: &ConversationInput) -> Result<()> {
    let store = &app.shared.store;
    if app.shared.engine_flag.old_engine_off() {
        return Ok(());
    }
    if input.phase == "retained" && store.queue_portable_turn(input)? {
        let scheduled = app
            .worker_for(input.entry)
            .await
            .and_then(|worker| enqueue(app, input, worker.sender));
        if scheduled.is_err() {
            store.conversation_input_finish(input.human, &input.id)?;
        }
    }
    Ok(())
}

pub(super) async fn admit_tribu(app: &App, record: Value) -> Result<Value> {
    let p = app.shared.config.tribu.as_ref().context("Tribu disabled")?;
    let _ingress = app.shared.conversation_ingress.lock().await;
    let (input, fresh) = app.shared.store.conversation_tribu_capture(
        p.human_id,
        p.key(),
        crate::interaction::TribuSource { record },
        p.max_pending,
    )?;
    // A Claude-served general takes a Tribu original as one attributed
    // delivery; a Codex general keeps the original route unchanged.
    if input.phase == "retained"
        && super::routing::profile(&app.shared)
            .is_ok_and(|cfg| cfg.general_claude(input.entry).is_some())
    {
        if let Err(error) = super::general::deliver_tribu(app, &input).await {
            tracing::warn!(%error, "Tribu original retained for the general delivery recovery");
        }
    } else if fresh && input.phase == "retained" {
        if let Err(error) = deliver(app, input.clone(), None).await {
            app.shared
                .store
                .conversation_input_finish(input.human, &input.id)?;
            return Err(error);
        }
    }
    let current = app
        .shared
        .store
        .conversation_input_read(input.human, input.entry, &input.id)?;
    Ok(json!({"id":current.id,"state":current.phase,"duplicate":!fresh}))
}

async fn deliver(app: &App, input: ConversationInput, resolve: Option<&str>) -> Result<()> {
    if input
        .reply
        .as_ref()
        .is_some_and(|r| r.source.starts_with("request:") && !r.context_only)
        && crate::interaction::explicit_selector(&input.text).is_none()
        && resolve.is_none()
    {
        return super::conversation_requests::answer_original(app, &input).await;
    }
    let profile = super::routing::profile(&app.shared)?;
    let action = app
        .shared
        .store
        .conversation_route(input.human, &input.id, &profile, resolve)?;
    apply_route(app, input, action).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clarification {
    pending_input: String,
    input_ref: crate::interaction::InputReference,
    selector: String,
}
pub(super) async fn clarify(
    app: &App,
    human: i64,
    native: &str,
    args: Value,
    closed: &CancellationToken,
) -> Result<Value> {
    let selected: Clarification = serde_json::from_value(args)?;
    let profile = super::routing::profile(&app.shared)?;
    if closed.is_cancelled() {
        bail!("Clarification request closed");
    }
    let action = app.shared.store.conversation_route_clarified(
        human,
        &selected.pending_input,
        &profile,
        &selected.selector,
        (native, &selected.input_ref, closed),
    )?;
    let input = app.shared.store.conversation_input_read(
        human,
        profile.entry(),
        &selected.pending_input,
    )?;
    apply_route(app, input, action).await?;
    response(
        app,
        &app.shared.store.conversation_input_read(
            human,
            profile.entry(),
            &selected.pending_input,
        )?,
        false,
    )
}

async fn apply_route(
    app: &App,
    input: ConversationInput,
    action: Option<crate::store::ConversationRouteAction>,
) -> Result<()> {
    match action {
        Some(crate::store::ConversationRouteAction::Worker(instruction, fresh)) => {
            if fresh
                && super::dialogue::dispatch_original(
                    app,
                    &instruction.id,
                    input.human,
                    &crate::interaction::InputReference::Conversation(input.id.clone()),
                )
                .await
                .is_err()
            {
                app.shared
                    .store
                    .interaction_unfinished(&instruction.id, input.human)?;
            }
            return Ok(());
        }
        Some(crate::store::ConversationRouteAction::Interrupt(expected))
            if super::new_core::owned_by_new(app, expected) =>
        {
            // The selected session is the new core's: its Stop, journaled for
            // it (SabioAstra r4 #1797-1), never this engine's no_active_turn.
            let flag = &app.shared.engine_flag;
            let route = flag.stop_first(
                expected,
                crate::engine_flag::EntryPoint::Web,
                &format!("web:{}", input.id),
                || serde_json::json!({ "op": "stop", "client_id": input.id, "author": input.human }),
            )?;
            let _confirm = flag.confirm_on_drop(route);
            let journaled = route == crate::engine_flag::Route::Journaled;
            app.shared.store.conversation_interruption_apply(
                input.human,
                &input.id,
                |_, target| (target == expected).then_some(journaled),
            )?;
            return Ok(());
        }
        Some(crate::store::ConversationRouteAction::Interrupt(expected)) => {
            let started = std::time::Instant::now();
            let mut stopped = None;
            app.shared.store.conversation_interruption_apply(
                input.human,
                &input.id,
                |conn, target| {
                    if target != expected {
                        return None;
                    }
                    let captured = super::voice::captured_stop(target)?;
                    if let Some(stop) = &captured {
                        stop.order(|turn| crate::store::mark_person_stopped_on(conn, turn));
                    }
                    stopped = captured;
                    Some(stopped.is_some())
                },
            )?;
            let body = crate::interaction::explicit_selector(&input.text)
                .map_or(input.text.as_str(), |(_, body)| body);
            if let Some(stop) = stopped
                && crate::stop_phrase::is_stop_order(body)
            {
                app.confirm_stop_order(expected, stop, started, None);
            }
            return Ok(());
        }
        None => {}
    }
    let current = app
        .shared
        .store
        .conversation_input_read(input.human, input.entry, &input.id)?;
    if current.phase != "retained" {
        return Ok(());
    }
    // A selection that named no other session leaves the original to its
    // own conversation: the new core's, when it owns it or is to (SabioAstra
    // r4 #1797-3), never this engine's native thread.
    let route = super::new_core::admit_input(app, &current)?;
    if route == crate::engine_flag::Route::Journaled {
        return Ok(());
    }
    let _confirm = app.shared.engine_flag.confirm_on_drop(route);
    // A Claude-served general never hands an original the router could not
    // place to the retained Codex thread: no cross-provider turn.
    let profile = super::routing::profile(&app.shared)?;
    anyhow::ensure!(
        !(current.portable.is_none()
            && current.entry == profile.entry()
            && profile.general_harness() == crate::execution::Harness::Claude),
        "This selection no longer names a session; send the message again without it"
    );
    app.shared
        .store
        .conversation_input_event(input.human, &input.id, E::Queue)?;
    submit(app.clone(), input).await
}

/// Queue a retained portable original on its writer again (the Claude-served
/// general's quota continuation). Same path as its first admission.
pub(super) async fn resume_portable(app: &App, input: &ConversationInput) -> Result<()> {
    let store = &app.shared.store;
    anyhow::ensure!(
        !app.shared.engine_flag.old_engine_off(),
        "The old engine is switched off: the input stays retained"
    );
    if !store.queue_portable_turn(input)? {
        return Ok(());
    }
    let scheduled = app
        .worker_for(input.entry)
        .await
        .and_then(|worker| enqueue(app, input, worker.sender));
    if scheduled.is_err() {
        store.conversation_input_finish(input.human, &input.id)?;
    }
    scheduled
}

const STEER_BATCH: usize = 8;

async fn submit(app: App, input: ConversationInput) -> Result<()> {
    let worker = app.worker_for(input.entry).await?;
    let slot = worker.steer.lock().expect("steer mutex poisoned");
    let Some(active) = slot.as_ref() else {
        return defer_and_enqueue(&app, &input, &worker, None, "steer_unavailable");
    };
    if !active.human_steer_allowed(&app.shared.store, input.entry, input.human)? {
        return defer_and_enqueue(&app, &input, &worker, None, "private_turn");
    }
    if offer_older_inputs(&app, &worker, active, input.entry, input.human)? {
        return defer_and_enqueue(&app, &input, &worker, None, "older_inputs_waiting");
    }
    steer(&app, input, &worker, active)
}

pub(super) async fn reconsider_at_native_start(
    app: &App,
    entry: SessionKey,
    human: i64,
    turn: i64,
) {
    if !app
        .shared
        .config
        .interaction
        .as_ref()
        .is_some_and(|config| config.entry() == entry && config.human_id == human)
    {
        return;
    }
    let worker = app.workers.lock().await.get(&entry).cloned();
    if let Some(worker) = worker {
        let slot = worker.steer.lock().expect("steer mutex poisoned");
        if let Some(active) = slot.as_ref().filter(|v| v.turn_id == turn)
            && let Err(error) = offer_older_inputs(app, &worker, active, entry, human)
        {
            tracing::warn!(%error, "Could not reconsider queued Conversation inputs");
        }
    }
}

fn offer_older_inputs(
    app: &App,
    worker: &SessionWorkerHandle,
    active: &ActiveTurnSteerHandle,
    entry: SessionKey,
    human: i64,
) -> Result<bool> {
    if !active.human_steer_allowed(&app.shared.store, entry, human)? {
        return Ok(false);
    }
    let ready = active
        .physical_turn
        .lock()
        .expect("native correlation mutex poisoned")
        .is_some();
    let limit = if ready { STEER_BATCH } else { 1 };
    let candidates = app.shared.store.conversation_input_steer_candidates(
        entry,
        human,
        active.turn_id,
        limit,
    )?;
    if !ready {
        // A new arrival may join an initial native packet, but it must not
        // bypass older saved inputs waiting for the actual native start.
        return Ok(!candidates.is_empty());
    }
    let mut offered = 0;
    for input in candidates {
        if steer(app, input, worker, active).is_ok() {
            offered += 1;
        } else {
            // The ordinary queue still owns this original. A binding or fence
            // may have changed since it was selected for reconsideration.
            tracing::warn!("A queued Conversation input could not be steered");
        }
    }
    Ok(offered == STEER_BATCH)
}

fn defer_and_enqueue(
    app: &App,
    input: &ConversationInput,
    worker: &SessionWorkerHandle,
    attempted_turn: Option<i64>,
    reason: &str,
) -> Result<()> {
    if app
        .shared
        .store
        .conversation_input_defer_steer(input, attempted_turn, reason)?
    {
        enqueue(app, input, worker.sender.clone())?;
    }
    Ok(())
}

fn steer(
    app: &App,
    input: ConversationInput,
    worker: &SessionWorkerHandle,
    active: &ActiveTurnSteerHandle,
) -> Result<()> {
    let (send, receive) = oneshot::channel();
    let shared = app.shared.clone();
    let id = input.id.clone();
    let human = input.human;
    let entry = input.entry;
    let local = active.turn_id;
    let attributed_root = active.attributed_root;
    let retained_text = format!(
        "{}{}",
        input.rendered(),
        crate::files::rendered(&app.shared.config.db_path, &input.files)?
    );
    let packet = CodexSteerRequest {
        tool_output: None,
        observation: None,
        images: crate::visual::attachments(&app.shared.config.db_path, input.visual.as_ref())?
            .into_iter()
            .map(|a| a.path)
            .collect(),
        admission_check: Some(crate::codex::SteerInputAdmission::Async(Arc::new(
            move || {
                let shared = shared.clone();
                let id = id.clone();
                Box::pin(async move {
                    super::tribu::validate_conversation(&shared, human, entry, &id).await?;
                    anyhow::ensure!(
                        shared
                            .store
                            .human_steer_allowed(local, entry, human, attributed_root)?,
                        "Human steering admission changed"
                    );
                    shared.store.conversation_input_validate(human, &id)
                })
            },
        ))),
        client_message_id: Some(format!("conversation:{}", input.id)),
        text: match &active.controller_hint {
            Some(hint) => {
                format!("{retained_text}\n\n[Controller access for this execution]{hint}")
            }
            None => retained_text,
        },
        goal: None,
        response: send,
    };
    app.shared.store.conversation_input_event(
        input.human,
        &input.id,
        E::Begin {
            local_turn: active.turn_id,
            steer: true,
        },
    )?;
    let turn = active.turn_id;
    if active.sender.send(packet).is_err() {
        return defer_and_enqueue(app, &input, worker, Some(turn), "steer_channel_closed");
    }
    let app = app.clone();
    let worker = worker.clone();
    tokio::spawn(async move {
        let result: Result<()> = async {
            match tokio::time::timeout(Duration::from_secs(10), receive).await {
                Ok(Ok(Ok(_))) => {
                    app.shared.store.conversation_input_event(
                        human,
                        &input.id,
                        E::Accepted { local_turn: turn },
                    )?;
                    let slot = worker.steer.lock().expect("steer mutex poisoned");
                    if let Some(active) = slot.as_ref().filter(|v| v.turn_id == turn) {
                        offer_older_inputs(&app, &worker, active, entry, human)?;
                    }
                }
                Ok(Ok(Err(
                    error
                    @ (CodexSteerError::Rejected(_) | CodexSteerError::FreshExecutionRequired),
                ))) => {
                    let reason = match error {
                        CodexSteerError::FreshExecutionRequired => "fresh_execution_required",
                        _ => "steer_rejected",
                    };
                    let _slot = worker.steer.lock().expect("steer mutex poisoned");
                    defer_and_enqueue(&app, &input, &worker, Some(turn), reason)?;
                }
                _ => {
                    app.shared.store.conversation_input_event(
                        human,
                        &input.id,
                        E::Uncertain { local_turn: turn },
                    )?;
                }
            }
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = app.shared.store.conversation_input_finish(human, &input.id);
            tracing::warn!(
                "Conversation input outcome retained without confirmed submission; no automatic replay"
            );
        }
    });
    Ok(())
}

#[derive(PartialEq, Eq)]
struct AvatarInterruptTarget {
    local: i64,
    thread: String,
    physical: String,
}

async fn avatar_interrupt_snapshot(
    app: &App,
    entry: SessionKey,
    human: i64,
) -> Option<AvatarInterruptTarget> {
    let workers = app.workers.lock().await;
    let worker = workers.get(&entry)?;
    let active = worker.steer.lock().expect("steer mutex poisoned").clone()?;
    let physical = active
        .physical_turn
        .lock()
        .expect("native correlation mutex poisoned")
        .clone()?;
    let thread = app
        .shared
        .store
        .controller_native_turn(active.turn_id, entry, human)
        .ok()?;
    Some(AvatarInterruptTarget {
        local: active.turn_id,
        thread,
        physical,
    })
}

/// Delivers a committed transcript in the order of its conversation: where the
/// person selected, else as its text would go.
async fn deliver_transcript(app: &App, ready: ConversationInput) -> Result<()> {
    use crate::engine_flag::Route;
    let selects = ready
        .reply
        .as_ref()
        .is_some_and(crate::store::ConversationReply::routes_by_gateway)
        || (ready.portable.is_none()
            && super::routing::picked_for_gateway(app, ready.entry, &ready.text)?);
    let route = if selects {
        Route::Here(None)
    } else {
        super::new_core::admit_input(app, &ready)?
    };
    if route == Route::Journaled {
        return Ok(());
    }
    let _confirm = app.shared.engine_flag.confirm_on_drop(route);
    goes_on(app, ready, None).await
}

/// What this engine does with a retained original of the app once it is its
/// own, when it comes and when it is given back alike. `target`: the turn that
/// an interruption ends, which is only one that ran when the person spoke.
async fn goes_on(
    app: &App,
    input: ConversationInput,
    target: Option<AvatarInterruptTarget>,
) -> Result<()> {
    let voice = input.voice.as_ref();
    if voice.is_some_and(|v| v.avatar_interrupt == Some(true)) {
        enqueue_avatar_interruption(app, &input, target).await
    } else if input.portable.is_some() {
        admit_portable(app, &input).await
    } else {
        deliver(app, input, None).await
    }
}

/// The spoken interruption and its request, for the engine that has the
/// conversation, or will: the turn that still runs here ends either way.
async fn avatar_interruption(
    app: &App,
    input: ConversationInput,
    target: Option<AvatarInterruptTarget>,
    asked_at: u64,
) -> Result<()> {
    let route = super::new_core::admit_interruption(app, &input, asked_at)?;
    let _confirm = app.shared.engine_flag.confirm_on_drop(route);
    if route == crate::engine_flag::Route::Journaled {
        interrupt_avatar_target(app, &input, target).await;
        return Ok(());
    }
    goes_on(app, input, target).await
}

/// An original of the app that waited in the journal and is this engine's in
/// the end. It is the same one: it goes on from its own row, by what it was
/// kept as when it came, and ends as admitted, or kept with a sentence that
/// says so to the person. `None`: this engine never retained it. An error is
/// no end: it is given back again.
pub(super) async fn taken_back(app: &App, human: i64, id: &str) -> Option<Result<()>> {
    let store = &app.shared.store;
    let input = match store.conversation_input_back(human, id) {
        Ok(input) => input?,
        Err(error) => return Some(Err(error)),
    };
    let entry = input.entry;
    if input.phase == "retained"
        && let Err(error) = goes_on(app, input, None).await
    {
        tracing::warn!(
            input_id = id,
            "An original taken back was not admitted: {error:#}"
        );
        if let Err(error) = store.conversation_input_finish(human, id) {
            return Some(Err(error));
        }
    }
    let told = store
        .conversation_input_read(human, entry, id)
        .and_then(|now| {
            if now.phase != "retained_unsent" {
                return Ok(());
            }
            let text = if super::support::spanish(&app.shared) {
                "No hice lo que me pediste en este mensaje: llegó mientras la conversación cambiaba de motor y después no pudo entrar. Está guardado. Decímelo de nuevo."
            } else {
                "I did not do what this message asks: it came while the conversation was changing engines, and could not go in afterwards. It is kept. Tell me again."
            };
            // Once for this message, also when it is given back again after a cut.
            super::new_core::answer_at(
                app,
                &format!("not-back-{id}"),
                &crate::engine_flag::key(entry),
                None,
                Some(id),
                text.to_owned(),
            )
        });
    Some(told)
}

async fn enqueue_avatar_interruption(
    app: &App,
    input: &ConversationInput,
    target: Option<AvatarInterruptTarget>,
) -> Result<()> {
    let worker = app.worker_for(input.entry).await?;
    if input.phase == "retained" {
        app.shared
            .store
            .conversation_input_event(input.human, &input.id, E::Queue)?;
    }
    enqueue(app, input, worker.sender)?;
    // The original stays queued if that execution ended or its ACK is uncertain.
    interrupt_avatar_target(app, input, target).await;
    Ok(())
}

/// Only the exact active execution selected at ingress can be interrupted.
async fn interrupt_avatar_target(
    app: &App,
    input: &ConversationInput,
    target: Option<AvatarInterruptTarget>,
) {
    if let Some(target) = target
        && avatar_interrupt_snapshot(app, input.entry, input.human)
            .await
            .as_ref()
            == Some(&target)
        && let Err(error) = app
            .shared
            .codex
            .interrupt_selected_turn(&target.thread, &target.physical)
            .await
    {
        tracing::warn!(%error, "Avatar interruption acknowledgement unavailable");
    }
}

fn enqueue(
    app: &App,
    input: &ConversationInput,
    sender: mpsc::UnboundedSender<QueuedTurn>,
) -> Result<()> {
    if input.portable.is_none() {
        app.shared
            .store
            .conversation_input_validate(input.human, &input.id)?;
    }
    sender
        .send(QueuedTurn {
            flag_return: None,
            heartbeat_fence: None,
            request: TurnRequest {
                session_key: input.entry,
                from_user_id: input.human,
                prompt: if input.portable.is_some() {
                    input.portable_prompt()
                } else {
                    format!(
                        "{}{}",
                        input.rendered(),
                        crate::files::rendered(&app.shared.config.db_path, &input.files)?
                    )
                },
                runtime_instructions: None,
                attachments: crate::visual::attachments(
                    &app.shared.config.db_path,
                    input.visual.as_ref(),
                )?
                .into_iter()
                .chain(crate::files::attachments(
                    &app.shared.config.db_path,
                    &input.files,
                )?)
                .collect(),
                review_mode: None,
                override_search_mode: None,
            },
            chat_kind: "conversation".into(),
            update_id: None,
            conversation_input: Some(input.id.clone()),
            workflow_return: None,
            tribu_admission: None,
            general_tribu: None,
            general_quota: None,
            general_goal: None,
            goal: None,
            stop_resume: None,
            interaction: None,
            admission_epoch: input.epoch.clone(),
        })
        .map_err(|_| anyhow!("Conversation worker unavailable"))?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceSubmit {
    /// Where the person spoke, when their app says it.
    #[serde(default)]
    client: Option<crate::client_surface::ClientSurface>,
    /// How long ago the person ended it, when their client says it (#1788).
    #[serde(default)]
    given_ago_ms: Option<u64>,
    #[serde(default)]
    transcription_profile: Option<String>,
    #[serde(default)]
    avatar_interrupt: bool,
    #[serde(default)]
    preserve_original: bool,
    binding: String,
    #[serde(default)]
    foreground_dialogue: Option<String>,
    #[serde(default)]
    defer_foreground: bool,
    id: String,
    audio_sha256: String,
    mime: String,
    #[serde(default)]
    capture_stop: Option<String>,
    #[serde(default)]
    visual: Option<crate::visual::VisualSelection>,
    #[serde(default)]
    files: Vec<crate::files::FileReference>,
    #[serde(default)]
    reply: Option<crate::store::ConversationReply>,
    #[serde(default)]
    playback: Option<crate::store::ConversationPlayback>,
    #[serde(default)]
    capture_questions: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VoiceMode {
    Submit,
    /// Recovery that only reads an already completed transcript.
    Completed,
    /// The new transcription the person asked for, after the failure they saw.
    Again {
        asked: u32,
    },
}

async fn voice_submit(
    app: &App,
    human: i64,
    entry: SessionKey,
    body: &str,
    mode: VoiceMode,
    paired_actor: bool,
) -> Result<Value> {
    use crate::store::ConversationVoice;
    let recover = mode != VoiceMode::Submit;
    let mut request: VoiceSubmit = serde_json::from_str(body)?;
    // Classic clients and unfinished local recordings carry no profile. Keep
    // their original route; new clients freeze the selected default explicitly.
    if request.transcription_profile.is_none() {
        let existing = app
            .shared
            .store
            .conversation_input_read(human, entry, &request.id)
            .ok();
        request.transcription_profile = if let Some(original) = existing {
            original.voice.and_then(|voice| voice.transcription_profile)
        } else {
            None
        };
    }
    if request.avatar_interrupt
        && (recover
            || request.foreground_dialogue.is_some()
            || request.reply.is_some()
            || request.visual.is_some()
            || !request.files.is_empty())
    {
        bail!("Avatar interruption must be a new standalone conversation recording");
    }
    // The interruption is an order by its own route: a late one does nothing.
    // One this conversation already has is answered as it stands.
    if request.avatar_interrupt
        && is_late(request.given_ago_ms)
        && app
            .shared
            .store
            .conversation_input_read(human, entry, &request.id)
            .is_err()
    {
        bail!(WAITED);
    }
    if request.defer_foreground && request.foreground_dialogue.is_none() {
        bail!("Deferred completion requires a foreground capture");
    }
    let config = app
        .shared
        .config
        .voice
        .as_ref()
        .context("Voice input is not configured")?;
    let profile = request.transcription_profile.as_deref();
    // A live session that left no transcript: the kept sound is transcribed as a
    // file. Never for the Avatar, nor by a reader of completed transcripts.
    let mut file = config.file_beside(profile).filter(|_| {
        mode != VoiceMode::Completed
            && request.foreground_dialogue.is_none()
            && !request.avatar_interrupt
    });
    let mut config = config.select_profile(profile)?;
    config.new_attempt = matches!(mode, VoiceMode::Again { .. });
    if let Some(file) = &mut file {
        file.new_attempt = config.new_attempt;
    }
    // A deferred acoustic reservation starts no recognizer and therefore does
    // not require an unused completed-transcript command. Ordinary foreground
    // recovery still selects only its configured completed reader.
    let completed_only = mode == VoiceMode::Completed
        || (request.foreground_dialogue.is_some() && !request.defer_foreground);
    if completed_only {
        config.transcription_command = config
            .completed_transcription_command
            .clone()
            .context("Completed-transcript recovery is not configured")?;
    }
    if Uuid::parse_str(&request.id)
        .ok()
        .is_none_or(|v| v.to_string() != request.id)
    {
        bail!("Invalid voice capture identity");
    }
    let voice = ConversationVoice {
        transcription_profile: request.transcription_profile,
        avatar_interrupt: request.avatar_interrupt.then_some(true),
        preserve_original: request.preserve_original.then_some(true),
        audio_sha256: request.audio_sha256,
        mime: request.mime,
        capture_stop: request.capture_stop,
        // decided once, as it comes in: a slow transcription is not a late word
        late: is_late(request.given_ago_ms).then_some(true),
        transcription: None,
    };
    voice.validate()?;
    let directory =
        std::path::PathBuf::from(format!("{}.voice", app.shared.config.db_path.display()));
    let path = directory.join(&request.id);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let folder = std::fs::symlink_metadata(&directory)?;
        let file = std::fs::symlink_metadata(&path)?;
        if !folder.is_dir()
            || folder.uid() != unsafe { libc::geteuid() }
            || folder.mode() & 0o077 != 0
            || !file.is_file()
            || file.uid() != unsafe { libc::geteuid() }
            || file.mode() & 0o077 != 0
            || file.len() == 0
            || file.len() > crate::voice::MAX_BYTES as u64
        {
            bail!("Voice capture file is not owner-private and bounded");
        }
    }
    if app
        .shared
        .store
        .conversation_input_read(human, entry, &request.id)
        .is_err()
    {
        super::conversation_requests::validate_reply(app, human, request.reply.as_ref()).await?;
    }
    // An ordinary paired clip of a Claude-served general is prepared as usual
    // and its transcript then takes the general's Claude route. Foreground
    // and Avatar captures keep their own paths.
    // A retry or recovery keeps the route frozen when the clip was captured.
    let portable = match app
        .shared
        .store
        .conversation_input_read(human, entry, &request.id)
        .ok()
    {
        Some(original) => original.portable.map(|target| target.body),
        None => {
            let portable = app
                .shared
                .config
                .interaction
                .as_ref()
                .and_then(|cfg| cfg.general_claude(entry))
                .filter(|_| request.foreground_dialogue.is_none() && !request.avatar_interrupt)
                .filter(|_| {
                    !request
                        .reply
                        .as_ref()
                        .is_some_and(crate::store::ConversationReply::routes_by_gateway)
                })
                .map(|worker| worker.transport.source.clone());
            anyhow::ensure!(
                portable.is_none() || paired_actor,
                "Claude requires the paired Interaction actor"
            );
            portable
        }
    };
    let avatar_target = if request.avatar_interrupt {
        avatar_interrupt_snapshot(app, entry, human).await
    } else {
        None
    };
    // When the person asked: a new core interrupts only the turn that ran
    // then (SabioAstra r6 #1797-2), as `avatar_target` names it here.
    let asked_at = crate::engine_flag::now();
    let interruption_targets = if request.foreground_dialogue.is_some() || request.avatar_interrupt
    {
        Default::default()
    } else {
        super::voice::snapshot(app).await
    };
    let permit = if request.defer_foreground {
        None
    } else {
        app.shared
            .voice_preparations
            .clone()
            .try_acquire_owned()
            .ok()
    };
    let _ingress = app.shared.conversation_ingress.lock().await;
    if recover && permit.is_none() {
        bail!("Voice preparation busy; recovery was not started");
    }
    let (mut input, mut fresh) = if let Some(dialogue) = request.foreground_dialogue.as_ref() {
        if request.reply.is_some()
            || request.visual.is_some()
            || request.playback.is_some()
            || !request.files.is_empty()
        {
            bail!("Foreground capture metadata must come from its own acoustic activity");
        }
        app.shared.store.conversation_foreground_voice_capture(
            human,
            entry,
            &request.binding,
            &request.id,
            voice,
            permit.is_some(),
            dialogue,
            request.capture_questions,
        )?
    } else {
        app.shared.store.conversation_voice_capture_files(
            human,
            entry,
            &request.binding,
            &request.id,
            voice,
            permit.is_some(),
            request.reply,
            request.visual,
            request.playback,
            request.capture_questions,
            request.files,
            paired_actor,
            portable.as_ref(),
            request.client,
        )?
    };
    if let VoiceMode::Again { asked } = mode {
        // The words would go to the engine that has the conversation now. It
        // says first whether it takes work: nothing is transcribed, and nothing
        // of the request is consumed, while it does not or cannot be asked.
        let consumed = app
            .shared
            .store
            .conversation_voice_asked(&[&request.id])?
            .get(&request.id)
            .copied()
            .unwrap_or(0);
        if consumed == asked
            && let Some(why) = super::new_core::takes_no_work(app, entry).await
        {
            let mut answer = response(app, &input, false)?;
            if answer["voice_again"].is_object() {
                answer["voice_again"]["offered"] = json!(false);
                answer["voice_again"]["why_not"] = json!(why);
            }
            return Ok(answer);
        }
        let audio_sha256 = input
            .voice
            .as_ref()
            .map(|voice| voice.audio_sha256.clone())
            .context("Missing voice capture")?;
        (input, fresh) = app.shared.store.conversation_voice_again(
            human,
            entry,
            &request.binding,
            &request.id,
            &audio_sha256,
            asked,
        )?;
    } else if recover {
        (input, fresh) = app.shared.store.conversation_voice_resume(
            human,
            entry,
            &request.binding,
            &request.id,
        )?;
    }
    if fresh && input.phase == "preparing" {
        let worker = app.clone();
        let captured = input.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let preparation = super::voice::INTERRUPT_TARGETS.scope(interruption_targets, async {
                worker
                    .shared
                    .store
                    .conversation_voice_validate(human, &captured.id)
                    .context(crate::voice::VoiceFailureStage::SourceValidation)?;
                let expected = &captured
                    .voice
                    .as_ref()
                    .context("Missing voice capture")?
                    .audio_sha256;
                let transcribe = async |config| {
                    let id = Some(captured.id.as_str());
                    crate::voice::transcribe_committed(config, &path, None, id, Some(expected))
                        .await
                };
                let mut written = transcribe(&config).await;
                if let (Some(file), Err(error)) = (&file, &written)
                    && crate::voice::VoiceFailureCause::from_error(error)
                        .is_some_and(|c| c.class == crate::voice::VoiceFailureClass::NoReceipt)
                {
                    written = transcribe(file).await;
                }
                let (text, proof) = written?;
                let _ingress = worker.shared.conversation_ingress.lock().await;
                let ready = worker
                    .shared
                    .store
                    .conversation_voice_commit(human, &captured.id, &text, proof)
                    .context(crate::voice::VoiceFailureStage::TranscriptCommit)?;
                // The persisted capture, not a later retry's policy argument,
                // owns this hold. Python may retire it only after exact archive
                // handoff. Process restart/ASR completion cannot drop that fence.
                if captured.voice.as_ref().is_none_or(|v| {
                    v.preserve_original != Some(true) && v.avatar_interrupt != Some(true)
                }) && crate::voice::retire_transcribed_clip(&path, expected).is_err()
                {
                    // Durable text is already committed. A later client read
                    // can finish exact cleanup without repeating ASR or work.
                    tracing::warn!("Committed conversation voice cleanup deferred");
                }
                if ready.foreground_dialogue.is_none() {
                    // #1785: the new core owns the conversation: the
                    // transcript is journaled for it and answered in the app.
                    // The Avatar interruption and a selecting reply are
                    // resolved first (SabioAstra r4 #1797-3): the first is
                    // the core's Stop and Resume before the request; the
                    // second goes where it selects, through the routing that
                    // resolves that session's owner.
                    // While the conversation moves it is the same: it waits
                    // behind what was said before it, as typed text does.
                    let avatar = ready
                        .voice
                        .as_ref()
                        .is_some_and(|v| v.avatar_interrupt == Some(true));
                    let outcome = if avatar && !foreground_interrupt_requested(&ready.text) {
                        Err(anyhow!(
                            "Prepared transcript does not confirm the explicit Avatar interruption"
                        ))
                    } else if avatar {
                        avatar_interruption(&worker, ready, avatar_target, asked_at).await
                    } else {
                        deliver_transcript(&worker, ready).await
                    };
                    if let Err(error) = outcome {
                        worker
                            .shared
                            .store
                            .conversation_input_finish(human, &captured.id)?;
                        return Err(error.context(crate::voice::VoiceFailureStage::NativeAdmission));
                    }
                }
                Ok::<_, anyhow::Error>(())
            });
            let result = tokio::select! {biased;_ = worker.shared.voice_shutdown.cancelled()=>Err(anyhow!(crate::voice::VoiceFailureStage::ListenerShutdown)),result=preparation=>result};
            if let Err(error) = result {
                let mut diagnostic = crate::voice::VoiceFailureDiagnostic::from_error(
                    &error,
                    crate::voice::VoiceFailureStage::Unclassified,
                );
                diagnostic.completed_only = completed_only;
                let cause = crate::voice::VoiceFailureCause::from_error(&error);
                if worker
                    .shared
                    .store
                    .conversation_voice_fail_diagnostic(
                        human,
                        &captured.id,
                        &diagnostic,
                        cause.as_ref(),
                    )
                    .is_err()
                {
                    tracing::warn!("Voice failure diagnostic could not be retained");
                }
                // The daimon is told too (`voice_told`).
                worker.shared.alerts_wakeup.notify_one();
                tracing::warn!(stage=?diagnostic.stage, interrupted=diagnostic.interrupted,
                    class=?cause.map(|c| c.class), exit_status=?cause.and_then(|c| c.exit_status),
                    "Committed conversation voice preparation unconfirmed; no automatic retry");
            }
        });
    } else if fresh && input.phase == "retained_unsent" {
        // It never begins: the daimon is told of this one too.
        app.shared.alerts_wakeup.notify_one();
    }
    response(
        app,
        &app.shared
            .store
            .conversation_input_read(human, entry, &input.id)?,
        fresh && !recover,
    )
}

#[cfg(test)]
mod tests {
    use super::{foreground_interrupt_requested, takes_general_claude_route};
    use crate::client_surface::ClientSurface;

    #[test]
    fn the_deploy_canary_probe_keeps_the_selector_route_in_a_claude_general() {
        let canary = serde_json::from_str::<ClientSurface>(r#"{"surface":"deploy-canary"}"#).ok();
        let web = serde_json::from_str::<ClientSurface>(r#"{"surface":"daimonapp-web"}"#).ok();
        // (explicit Claude target, Claude-served general, text, client, Claude route)
        let cases = [
            // The canary's explicit #target probe is not the human: ordinary route.
            (false, true, "#Canary canary-1", canary, false),
            (false, true, "/self#Canary canary-1", canary, false),
            // Everything else still goes to Claude in a Claude-served general.
            (false, true, "canary-1", canary, true),
            (false, true, "#Canary canary-1", web, true),
            (false, true, "#Canary canary-1", None, true),
            (true, false, "#Canary canary-1", canary, true),
            // A Codex-served general is unchanged.
            (false, false, "#Canary canary-1", canary, false),
            (false, false, "hello", None, false),
        ];
        for (target, general, text, client, claude) in cases {
            assert_eq!(
                takes_general_claude_route(target, general, text, client),
                claude,
                "{target} {general} {text} {client:?}"
            );
        }
    }

    #[test]
    fn avatar_priority_requires_explicit_leading_command_and_request() {
        for text in [
            "/interrupt respondé ahora",
            " /Interrupt revisá el último mensaje",
            "Barra interrupt contame cómo quedó",
            "slash INTERRUPT último estado",
        ] {
            assert!(foreground_interrupt_requested(text), "{text}");
        }
        for text in [
            "/interrupt",
            "barra interrupt   ",
            "¿podés usar /interrupt si hace falta?",
            "interrumpí el turno",
            "/interruptible respondé",
            "barra de interrupt respondé",
            "/btw qué significa interrupt",
        ] {
            assert!(!foreground_interrupt_requested(text), "{text}");
        }
    }
}
