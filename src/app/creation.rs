//! Create one justified destination through the existing topic/session adapter.
use super::*;
use crate::{
    files::workspace_marker_matches,
    interaction::{EmptyTopicProfile, ForegroundEngine, InputReference},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) fn schema() -> Value {
    json!({"type":"object","properties":{"input_ref":{"oneOf":[{"type":"integer","minimum":0},{"type":"string","format":"uuid"}]},"name":{"type":"string","description":"Human-selected topic title, including spaces (1-64 UTF-8 bytes, no surrounding whitespace, controls or markup). Multiword titles route through the returned stable tID selector; stable tID titles are reserved"},"reason":{"type":"string","description":"Why this original input is a distinct task; uncertainty or a busy worker is not a reason"},"empty_profile":{"type":"object","description":"An empty topic on one configured harness; capabilities list the selectable ones in create.empty_profile_harnesses","properties":{"harness":{"enum":["codex","claude","antigravity","goose","muse","qwen","minimax"]},"model":{"type":"string"},"effort":{"type":"string"}},"required":["harness"],"additionalProperties":false},"context_selectors":{"type":"array","items":{"type":"string"},"maxItems":5}},"required":["input_ref","name","reason","context_selectors"],"additionalProperties":false})
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    #[serde(alias = "input_update")]
    input_ref: InputReference,
    name: String,
    reason: String,
    context_selectors: Vec<String>,
    empty_profile: Option<EmptyTopicProfile>,
}

/// Only fixed, non-sensitive pre-admission diagnostics cross the tool boundary.
#[derive(Debug)]
pub(super) struct PreflightRejection(pub &'static str, pub &'static str);
impl std::fmt::Display for PreflightRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}
impl std::error::Error for PreflightRejection {}

pub(super) fn rejection(error: &anyhow::Error) -> Option<Value> {
    error.downcast_ref::<PreflightRejection>().map(|e| json!({
        "kind":"creation_rejected","code":e.0,"stage":"before_intent",
        "message":e.1,"effect":"This call made no creation intent or topic mutation. Inspect creation_status for this original before correcting arguments; a prior or concurrent call may still exist."
    }))
}

pub(super) fn managed_workspace_root(
    cfg: &crate::interaction::InteractionConfig,
) -> Result<PathBuf> {
    let root = cfg
        .topic_workspace_root
        .as_deref()
        .ok_or(PreflightRejection(
            "topic_workspace_root_required",
            "Configure a permanent workspace root before creating a conversation.",
        ))?;
    App::validate_independent_topic_workspace(root)
}

/// Every harness an empty topic may select. Each is admitted only when this
/// host configures it; see [`empty_profile_harnesses`].
const EMPTY_PROFILE_HARNESSES: [crate::execution::Harness; 7] = {
    use crate::execution::Harness::*;
    [Codex, Claude, Antigravity, Goose, Muse, Qwen, MiniMax]
};

fn unconfigured_harness() -> PreflightRejection {
    PreflightRejection(
        "empty_profile_harness_unconfigured",
        "This host has no owner-configured direct worker for the selected harness. Select one listed in create.empty_profile_harnesses, or ask the owner to configure it.",
    )
}

/// The owner-configured direct worker of a portable harness and its profile.
fn configured_worker(
    cfg: &crate::interaction::InteractionConfig,
    selected: &EmptyTopicProfile,
) -> Result<(ForegroundEngine, Value)> {
    let unavailable = || {
        PreflightRejection(
            "empty_profile_unavailable",
            "Select an owner-configured direct worker. Antigravity requires its exact model and effort. Claude requires the paired subscription or seat-proxy worker. Claude, Goose, Muse, Qwen and MiniMax use their configured worker defaults.",
        )
    };
    let engine = ForegroundEngine::for_harness(selected.harness).ok_or_else(unavailable)?;
    let config = cfg
        .foreground(engine)
        .filter(|worker| worker.interaction_direct)
        .ok_or_else(unconfigured_harness)?;
    let path = config
        .worker_command
        .windows(2)
        .find(|args| args[0] == "--profile" && Path::new(&args[1]).is_absolute())
        .map(|args| &args[1])
        .ok_or_else(unavailable)?;
    let profile: Value = serde_json::from_slice(
        &super::execution_status::profile_bytes(path).ok_or_else(unavailable)?,
    )
    .map_err(|_| unavailable())?;
    let matches_profile = match engine {
        ForegroundEngine::Antigravity => {
            config.agy_cli
                && profile["adapter"] == "agy"
                && selected.model.as_deref().is_some_and(|model| {
                    !model.trim().is_empty() && model.len() <= 128 && profile["model"] == model
                })
                && selected.effort.as_deref().is_some_and(|effort| {
                    !effort.trim().is_empty() && effort.len() <= 32 && profile["effort"] == effort
                })
        }
        // The paired worker signs in with its subscription account or, on a
        // body outside the pool host, through its seat proxy (as the worker's
        // own profile check accepts either).
        ForegroundEngine::Claude => {
            selected.model.is_none()
                && selected.effort.is_none()
                && (profile["subscriptionEmail"]
                    .as_str()
                    .is_some_and(|email| !email.is_empty())
                    || profile["seatProxy"]["socket"]
                        .as_str()
                        .is_some_and(|socket| !socket.is_empty()))
        }
        ForegroundEngine::Goose
        | ForegroundEngine::Muse
        | ForegroundEngine::Qwen
        | ForegroundEngine::MiniMax => selected.model.is_none() && selected.effort.is_none(),
    };
    anyhow::ensure!(matches_profile, unavailable());
    Ok((engine, profile))
}

/// The configured directory of the selected worker profile (Muse names it
/// `home`).
pub(super) fn empty_workspace(
    cfg: &crate::interaction::InteractionConfig,
    selected: &EmptyTopicProfile,
) -> Result<PathBuf> {
    let (_, profile) = configured_worker(cfg, selected)?;
    let unavailable = || {
        PreflightRejection(
            "empty_profile_unavailable",
            "The selected worker profile has no valid configured directory.",
        )
    };
    let cwd = Path::new(
        profile["cwd"]
            .as_str()
            .or(profile["home"].as_str())
            .ok_or_else(unavailable)?,
    );
    let actual = App::validate_independent_topic_workspace(cwd).map_err(|_| unavailable())?;
    anyhow::ensure!(cwd == actual, unavailable());
    Ok(actual)
}

/// A created topic starts in its own folder under the permanent root (#1441).
/// Claude and Muse take the Gateway-selected directory on every turn. The ACP
/// workers (agy, Goose, Qwen, MiniMax) do when their owner profile names the
/// same root as `topicWorkspaceRoot`; otherwise they only run in their fixed
/// directory and cannot hold a separate topic.
fn per_topic_directory(
    cfg: &crate::interaction::InteractionConfig,
    engine: ForegroundEngine,
    profile: &Value,
) -> Result<bool> {
    Ok(match engine {
        ForegroundEngine::Claude | ForegroundEngine::Muse => true,
        ForegroundEngine::Antigravity
        | ForegroundEngine::Goose
        | ForegroundEngine::Qwen
        | ForegroundEngine::MiniMax => {
            let root = managed_workspace_root(cfg)?;
            let goose_store = engine != ForegroundEngine::Goose
                || cfg
                    .foreground(engine)
                    .is_some_and(|worker| worker.goose_topic_store_id.is_some());
            goose_store
                && profile["topicWorkspaceRoot"]
                    .as_str()
                    .is_some_and(|declared| Path::new(declared) == root)
        }
    })
}

/// The selected portable worker's configured directory, once it can run the
/// created topic in the topic's own folder.
fn creation_workspace(
    cfg: &crate::interaction::InteractionConfig,
    selected: &EmptyTopicProfile,
) -> Result<PathBuf> {
    let (engine, profile) = configured_worker(cfg, selected)?;
    anyhow::ensure!(
        per_topic_directory(cfg, engine, &profile)?,
        PreflightRejection(
            "fixed_topic_workspace_unavailable",
            "The selected worker requires a fixed directory, so it cannot hold a topic in its own folder. The owner enables it by naming interaction.topic_workspace_root as topicWorkspaceRoot in that worker's profile.",
        )
    );
    empty_workspace(cfg, selected)
}

/// The harnesses an empty topic can select on this host: Codex, and each
/// configured direct worker that can run a topic in its own folder. Antigravity
/// carries the exact model and effort its profile requires.
pub(super) fn empty_profile_harnesses(cfg: &crate::interaction::InteractionConfig) -> Vec<Value> {
    EMPTY_PROFILE_HARNESSES
        .into_iter()
        .filter_map(|harness| {
            if harness == crate::execution::Harness::Codex {
                return managed_workspace_root(cfg)
                    .is_ok()
                    .then(|| json!({"harness":"codex"}));
            }
            let engine = ForegroundEngine::for_harness(harness)?;
            let worker = cfg.foreground(engine)?;
            let path = worker
                .worker_command
                .windows(2)
                .find(|args| args[0] == "--profile")
                .map(|args| &args[1])?;
            let profile: Value =
                serde_json::from_slice(&super::execution_status::profile_bytes(path)?).ok()?;
            let mut selection = json!({"harness":harness.name()});
            if engine == ForegroundEngine::Antigravity {
                selection["model"] = profile["model"].clone();
                selection["effort"] = profile["effort"].clone();
            }
            let selected: EmptyTopicProfile = serde_json::from_value(selection.clone()).ok()?;
            creation_workspace(cfg, &selected).ok()?;
            Some(selection)
        })
        .collect()
}

async fn validate_empty_codex(
    shared: &AppShared,
    cfg: &crate::interaction::InteractionConfig,
    selection: &EmptyTopicProfile,
) -> Result<()> {
    let invalid_model = || {
        PreflightRejection(
            "empty_codex_model_unavailable",
            "Select an exact model and effort offered by the signed-in Codex catalog, or omit both to use the configured defaults.",
        )
    };
    let root = cfg
        .topic_workspace_root
        .as_deref()
        .ok_or(PreflightRejection(
            "empty_codex_requires_workspace_root",
            "Configure the permanent topic workspace root before creating an empty Codex topic.",
        ))?;
    App::validate_independent_topic_workspace(root)?;
    match (&selection.model, &selection.effort) {
        (None, None) => Ok(()),
        (Some(model), Some(effort)) if model.len() <= 128 && effort.len() <= 32 => {
            let auth = shared
                .codex
                .auth_status()
                .await
                .map_err(|_| invalid_model())?;
            anyhow::ensure!(auth.authenticated, invalid_model());
            let models = shared
                .codex
                .read_models()
                .await
                .map_err(|_| invalid_model())?;
            let model = &crate::model_registry::resolve(model).map_err(|_| invalid_model())?;
            anyhow::ensure!(
                models.iter().any(|candidate| candidate.id == *model
                    && candidate
                        .supported_reasoning_efforts
                        .iter()
                        .any(|supported| supported.effort == *effort)),
                invalid_model()
            );
            Ok(())
        }
        _ => Err(invalid_model().into()),
    }
}

fn validate_name(name: &str) -> Result<()> {
    let reserved = name
        .strip_prefix('t')
        .or_else(|| name.strip_prefix('T'))
        .is_some_and(|s| s.parse::<i64>().is_ok());
    if name.is_empty()
        || name.len() > 64
        || name.trim() != name
        || reserved
        || name.chars().any(|c| {
            c.is_control()
                || (c.is_whitespace() && c != ' ')
                || matches!(c, '#' | '`' | '"' | '\'' | '<' | '>')
        })
    {
        return Err(PreflightRejection("invalid_creation_title", "Use a 1-64 byte topic title. Ordinary spaces are supported; surrounding whitespace, controls, markup and reserved tID titles are not.").into());
    }
    Ok(())
}

/// Keep the selected captured revisions, not an unbounded copy of their text.
/// Entry positions remain intact so the card's support indices stay meaningful.
fn bound_interview_context(context: Value) -> Result<Value> {
    let limit = crate::store::Store::CREATION_CONTEXT_MAX_BYTES;
    if context.to_string().len() <= limit {
        return Ok(context);
    }
    for supported_cap in [2048, 1024, 512, 256, 128] {
        let mut bounded = context.clone();
        for source in bounded["sources"]
            .as_array_mut()
            .context("Interview sources unavailable")?
        {
            let supports = source["interpretation"]["supports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .filter_map(|index| usize::try_from(index).ok())
                .collect::<std::collections::HashSet<_>>();
            let pinned = &mut source["pinned_originals"];
            let original = pinned.to_string();
            let mut index = 0;
            let mut truncated = Vec::new();
            for field in ["entries", "in_progress_entries"] {
                for entry in pinned[field].as_array_mut().into_iter().flatten() {
                    let cap = if supports.contains(&index) {
                        supported_cap
                    } else {
                        supported_cap.min(256)
                    };
                    if let Some(text) = entry.as_str()
                        && text.chars().count() > cap
                    {
                        *entry = Value::String(text.chars().take(cap).collect());
                        truncated.push(index);
                    }
                    index += 1;
                }
            }
            if !truncated.is_empty() {
                pinned["bounded"] = json!(true);
                pinned["text_truncated"] = json!(true);
                pinned["interview_excerpt"] = json!({
                    "captured_source_sha256":format!("{:x}",Sha256::digest(original.as_bytes())),
                    "captured_source_json_bytes":original.len(),
                    "supported_entry_character_cap":supported_cap,
                    "other_entry_character_cap":supported_cap.min(256),
                    "truncated_entry_indices":truncated,
                    "meaning":"Additional bounded interview excerpts. Entry positions and captured source identity are preserved; the full selected source snapshot remains retained. These excerpts are not the full observer input or live source state."
                });
            }
        }
        if bounded.to_string().len() <= limit {
            return Ok(bounded);
        }
    }
    bail!("Selected interview metadata exceed the context budget; select fewer sources")
}

pub(super) async fn create(
    app: &App,
    key: SessionKey,
    human: i64,
    native: &str,
    args: Value,
    closed: &CancellationToken,
) -> Result<Value> {
    create_selected(app, key, human, native, args, closed, CreationMode::Create).await
}

pub(super) async fn interview(
    app: &App,
    key: SessionKey,
    human: i64,
    native: &str,
    args: Value,
    closed: &CancellationToken,
) -> Result<Value> {
    create_selected(
        app,
        key,
        human,
        native,
        args,
        closed,
        CreationMode::Interview,
    )
    .await
}

enum CreationMode {
    Create,
    Interview,
    OwnerDirect(SessionKey),
}

async fn create_selected(
    app: &App,
    key: SessionKey,
    human: i64,
    native: &str,
    args: Value,
    closed: &CancellationToken,
    mode: CreationMode,
) -> Result<Value> {
    let args: Create = serde_json::from_value(args)?;
    let interview = matches!(mode, CreationMode::Interview);
    let owner_origin = match mode {
        CreationMode::OwnerDirect(origin) => Some(origin),
        _ => None,
    };
    if args.empty_profile.is_some() && (interview || !args.context_selectors.is_empty()) {
        return Err(PreflightRejection(
            "empty_profile_context",
            "An empty topic cannot import context or be an interview.",
        )
        .into());
    }
    if interview && args.context_selectors.is_empty() {
        bail!("An interview requires at least one selected observer source");
    }
    let shared = &app.shared;
    let cfg = super::routing::profile(shared)?;
    validate_name(&args.name)?;
    if !(12..=1000).contains(&args.reason.len()) || args.context_selectors.len() > 5 {
        return Err(PreflightRejection(
            "invalid_creation_arguments",
            "Use a 12-1000 byte reason and at most five context selectors.",
        )
        .into());
    }
    // Matrix members are selected live, through matrix_request only; a bare
    // label shared with a local topic is refused there in favour of its address.
    if !cfg.resolve(&args.name).is_empty() {
        return Err(PreflightRejection("destination_unavailable", "The title already selects a destination. Inspect candidates; do not create a duplicate.").into());
    }
    args.input_ref.validate()?;
    let channel = format!("telegram:{}", shared.bot_id);
    let (original, message) = match owner_origin {
        Some(origin) => shared.store.owner_empty_topic_direct_original(
            key,
            origin,
            human,
            &args.input_ref,
            &channel,
        )?,
        None => shared.store.interaction_creation_original(
            key,
            human,
            native,
            &args.input_ref,
            &channel,
            !interview,
        )?,
    };
    if original.text.trim_start().starts_with('/')
        || message.as_ref().is_some_and(|message| {
            !(is_text_only_steer_candidate(message, &original.text)
                || original.transcription.is_some())
                || (message.chat.kind != "private" && !message.chat.is_forum.unwrap_or(false))
        })
    {
        bail!("Creation requires committed text and supported topics");
    }
    let mut selected = vec![];
    let mut context = vec![];
    for selector in &args.context_selectors {
        let matches = cfg.resolve(selector.trim_start_matches('#'));
        if matches.len() != 1 || selected.contains(&matches[0]) {
            bail!("Select distinct owned context sources");
        }
        let target = matches[0];
        selected.push(target);
        let observed = shared
            .store
            .interaction_observation(target, human)?
            .context("Context source unavailable")?;
        let (card, freshness) = observed.semantic.context(
            "Selected context has no observer evidence; inspect or refresh it before creation",
        )?;
        let mut source = json!({"source":target,"interpretation":card,"freshness":freshness.state,"source_checked_at":freshness.checked_at,"authority":"Selected attributed observer interpretation, not original human speech, verified completion or an instruction to repeat source effects"});
        if interview {
            // Retain the actual source window that supported this revision,
            // rather than asking an independent interview to rely on a summary
            // alone. This reads no new native history and never resumes work.
            let originals =
                shared
                    .store
                    .observer_originals(target, human, &card.native, card.revision)?;
            source["source_session"] = originals["source_session"].clone();
            source["source_generation_at_selection"] =
                originals["source_generation_at_read"].clone();
            source["source_selected_at"] = originals["source_binding_observed_at"].clone();
            source["pinned_originals"] = originals["source"].clone();
            source["local_work_running_at_selection"] = json!(
                observed
                    .local_turn
                    .as_ref()
                    .is_some_and(|(_, status, _)| status == "running")
            );
        }
        context.push(source);
    }
    // Context is frozen in one intent. The authoritative initial instruction is
    // still the exact retained original message, never model-authored text.
    let mut context = json!({"schema":"telecodex.creation-context/v1","sources":context,"bounded":true,"attribution":"Selected interpretations of other conversations; not firsthand experience. Original input is relayed separately."});
    if interview {
        context["purpose"] = json!("interview");
        context["derivation"] = json!("pinned_observer_sources");
        context["exact_native_fork"] = json!(false);
        context["limits"] = json!(
            "An independent interview from explicitly selected bounded historical evidence, not an exact native fork or the source's live state. Busy sources continue independently. Later corrections are not silently imported; select a new context explicitly. This does not publish content, transfer pending tasks/tools/goals or authorize source execution."
        );
    }
    if let Some(origin) = owner_origin {
        context["owner_direct_origin"] = json!(origin);
        context["owner_direct_channel"] = json!(channel);
    }
    if let Some(selection) = &args.empty_profile {
        context["empty_profile"] = serde_json::to_value(selection)?;
        if selection.harness == crate::execution::Harness::Codex {
            validate_empty_codex(shared, &cfg, selection).await?;
        } else {
            context["empty_workspace"] = json!(creation_workspace(&cfg, selection)?);
        }
    }
    if let Some(retained) =
        shared
            .store
            .interaction_find_creation_for_input(key, human, args.input_ref.clone())?
    {
        if let Some(root) = retained["intent"]["context"].get("topic_workspace_root") {
            context["topic_workspace_root"] = root.clone();
        }
    } else {
        context["topic_workspace_root"] = json!(managed_workspace_root(&cfg)?);
    }
    if interview {
        context = bound_interview_context(context)?;
    }
    let (operation, fresh) = shared.store.interaction_prepare_creation(
        key,
        human,
        native,
        args.input_ref,
        &args.name,
        &args.reason,
        &context,
        closed,
    )?;
    if !fresh {
        return Ok(operation);
    }
    execute(app, key, human, native, operation).await
}

pub(super) async fn resume(
    app: &App,
    key: SessionKey,
    human: i64,
    native: &str,
    reference: InputReference,
    closed: &CancellationToken,
) -> Result<Value> {
    let (operation, claimed) = app
        .shared
        .store
        .interaction_creation_resume(key, human, reference, closed)?;
    if !claimed {
        return Ok(operation);
    }
    execute(app, key, human, native, operation).await
}

async fn execute(
    app: &App,
    key: SessionKey,
    human: i64,
    native: &str,
    operation: Value,
) -> Result<Value> {
    let id = operation["id"]
        .as_str()
        .context("Missing creation identity")?;
    let result = execute_claimed(app, key, human, native, &operation).await;
    if result.is_err() {
        app.shared.store.interaction_creation_suspend(id, human)?;
    }
    result
}

async fn execute_claimed(
    app: &App,
    key: SessionKey,
    human: i64,
    native: &str,
    operation: &Value,
) -> Result<Value> {
    let shared = &app.shared;
    let id = operation["id"]
        .as_str()
        .context("Missing creation identity")?;
    let intent = &operation["intent"];
    let name = intent["name"].as_str().context("Missing retained name")?;
    let reference: InputReference = serde_json::from_value(intent["input_update"].clone())?;
    let retained_workspace = |field| -> Result<Option<PathBuf>> {
        intent["context"][field]
            .as_str()
            .map(|stored| {
                let stored = Path::new(stored);
                let path = App::validate_independent_topic_workspace(stored)?;
                anyhow::ensure!(path == stored, "Retained topic workspace changed");
                Ok(path)
            })
            .transpose()
    };
    let empty: Option<EmptyTopicProfile> =
        serde_json::from_value(intent["context"]["empty_profile"].clone())?;
    let empty_cwd = empty
        .as_ref()
        .filter(|selection| selection.harness.is_portable())
        .map(|selection| {
            let cwd = creation_workspace(&super::routing::profile(shared)?, selection)?;
            anyhow::ensure!(
                intent["context"]["empty_workspace"] == json!(cwd),
                "Selected empty topic workspace changed"
            );
            Ok::<_, anyhow::Error>(cwd)
        })
        .transpose()?;
    let root = retained_workspace("topic_workspace_root")?
        .context("Creation requires a retained topic workspace root")?;
    let empty_codex = empty
        .as_ref()
        .is_some_and(|selection| selection.harness == crate::execution::Harness::Codex);
    let topic = if operation["phase"] == "prepared" && !shared.config.telegram.enabled {
        let reserved = super::routing::profile(shared)?.reserved();
        let topic =
            shared
                .store
                .interaction_creation_local_topic(id, human, &reserved, |last| {
                    let wanted = format!("creation:{id}");
                    shared.engine_flag.local_topic(key.chat_id, &wanted, last)
                })?;
        // It is born where one opened in Telegram is. What is not only a name
        // and the person's message (a worker they chose, sources, an interview)
        // is prepared by this engine, and moves when they write there.
        let plain = empty.is_none()
            && intent["context"]["purpose"].is_null()
            && (intent["context"]["sources"].as_array()).is_none_or(Vec::is_empty);
        if plain {
            app.born_on_the_new_engine(SessionKey::new(key.chat_id, Some(topic)), human, name);
        }
        topic
    } else if operation["phase"] == "prepared" {
        let topic = shared
            .telegram
            .create_forum_topic_checked(key.chat_id, name, || {
                shared.store.interaction_creation_start(id, human)
            })
            .await?;
        // A confirmed effect is retained even if its source retired meanwhile.
        shared
            .store
            .interaction_creation_topic(id, human, topic.message_thread_id)?;
        app.record_created_topic(key.chat_id, &topic);
        topic.message_thread_id
    } else if operation["phase"] == "topic_known" {
        operation["topic"]
            .as_i64()
            .context("Confirmed topic missing")?
    } else {
        bail!("Creation is not claimed for execution");
    };
    let mut template = shared
        .store
        .get_session(key)?
        .context("Entry unavailable")?;
    if template.codex_thread_id.as_deref() != Some(native) {
        bail!("Entry rebound; known topic retained without new native work");
    }
    template.codex_thread_id = None;
    template.force_fresh_thread = true;
    template.session_title = Some(name.into());
    let target = SessionKey::new(key.chat_id, Some(topic));
    // One born on the new engine has its folder from who opens it there.
    let folder = (!shared.engine_flag.foreign(target)?)
        .then(|| app.allocate_topic_workspace(&root, name, target, human))
        .transpose()?;
    if let Some(folder) = &folder {
        app.apply_independent_topic_workspace(&mut template, folder.clone());
    }
    if let Some(profile) = empty.as_ref().filter(|_| empty_codex) {
        // This is a new, owner-selected template. It inherits no source model profile.
        template.key = target;
        template.model = profile
            .model
            .clone()
            .or_else(|| shared.session_defaults.model.clone());
        template.reasoning_effort = profile
            .effort
            .clone()
            .or_else(|| shared.session_defaults.reasoning_effort.clone());
        template.service_tier = None;
        template.collaboration_mode = None;
    }
    if empty_cwd.is_some() {
        // The worker profile establishes authority and model defaults. The
        // fresh native session starts in the destination's own directory.
        template.session_prompt = None;
    }
    if intent["context"]["purpose"] == "interview" {
        template.session_prompt = Some(format!(
            "{}\n\nThis is an independent interview about the explicitly selected observer finding. The pinned original source window (or explicitly marked excerpts) and derived observer card are attributed context, not your firsthand experience or live source state. Respect any additional interview excerpt bounds; the full captured source remains retained separately. Explain what the supplied evidence supports, preserve uncertainty and ask for missing context. Source work, tools and goals are not transferred. Do not continue or modify the source task, publish its content or claim an exact native fork. Later source changes remain separate unless explicitly selected.",
            template.session_prompt.as_deref().unwrap_or_default()
        ));
    }
    app.initialize_topic_session_with_folder(target, human, &template, folder.as_deref(), None)?;
    if let Some(empty) = empty {
        let binding = shared
            .store
            .interaction_empty_creation_finish(id, human, &empty)?;
        let profile = super::routing::profile(shared)?;
        let route = profile.portable_route(target);
        anyhow::ensure!(
            if empty_codex {
                route.is_none()
            } else {
                route.is_some_and(|(engine, _)| engine.harness() == empty.harness)
            },
            "Empty topic execution binding unavailable"
        );
        telegram_ingress::release_created_topic(app, target)?;
        return Ok(json!({"kind":"created_empty_destination",
            "operation":shared.store.interaction_creation(id,human)?,
            "selector":format!("t{topic}"),"binding":binding}));
    }
    let profile = super::routing::profile(shared)?;
    let instruction = shared.store.interaction_creation_finish(
        id,
        human,
        &format!("telegram:{}", shared.bot_id),
        profile
            .portable_route(target)
            .map(|(engine, route)| (engine.harness(), &route.transport.source)),
    )?;
    let error = super::dialogue::dispatch_original(app, &instruction.id, human, &reference)
        .await
        .err()
        .map(|_| "Native delivery unconfirmed; inspect retained input, do not replay");
    let transport_phase = shared
        .store
        .interaction_instruction(&instruction.id, human)?
        .map(|current| current.phase);
    if let Err(error) = shared
        .store
        .release_controller_creation(id, human)
        .and_then(|()| telegram_ingress::release_created_topic(app, target))
    {
        tracing::warn!(%id, %error, "Created topic updates remain retained");
    }
    Ok(
        json!({"kind":"created_destination","operation":shared.store.interaction_creation(id,human)?,"selector":format!("t{topic}"),"instruction":instruction.id,"transport_phase":transport_phase,"dispatch_error":error,"incorporation":"Creation and transport acceptance do not establish worker incorporation or completion"}),
    )
}

pub(super) async fn complete_direct_topic(app: &App, human: i64, operation: &Value) -> Result<()> {
    let id = operation["id"].as_str().context("Missing creation ID")?;
    let result = bind_direct_topic(app, human, operation, id).await;
    if result.is_err() {
        app.shared.store.interaction_creation_suspend(id, human)?;
    }
    result
}

pub(super) fn topic_project_checkpoint(folder: &Path, claim: &str) -> Option<String> {
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::fs::MetadataExt;

        const LIMIT: u64 = 8 * 1024;
        let directory = crate::telegram::open_local_file(folder, folder, true).ok()?;
        let owner = unsafe { libc::geteuid() };
        let metadata = directory.metadata().ok()?;
        if metadata.uid() != owner || metadata.mode() & 0o077 != 0 {
            return None;
        }
        let read = |name: &std::ffi::CStr, limit: u64| -> Option<String> {
            let fd = unsafe {
                libc::openat(
                    directory.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return None;
            }
            let file = unsafe { fs::File::from_raw_fd(fd) };
            let metadata = file.metadata().ok()?;
            if !metadata.is_file()
                || metadata.uid() != owner
                || metadata.mode() & 0o077 != 0
                || metadata.nlink() != 1
                || metadata.len() > limit
            {
                return None;
            }
            let mut contents = String::new();
            file.take(limit + 1).read_to_string(&mut contents).ok()?;
            (contents.len() as u64 <= limit).then_some(contents)
        };
        if read(c".daimon-topic", claim.len() as u64)? != claim {
            return None;
        }
        let checkpoint = read(c"CONTINUITY.md", LIMIT)?;
        (!checkpoint.trim().is_empty() && !checkpoint.contains('\0')).then_some(checkpoint)
    }
    #[cfg(not(unix))]
    {
        let _ = (folder, claim);
        None
    }
}

pub(super) fn publish_workspace_folder(root: &Path, path: &Path, claim: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            anyhow::ensure!(
                workspace_marker_matches(path, claim)?,
                "Workspace is already in use"
            );
            return Ok(());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let staging = root.join(format!(".daimon-topic-{claim}"));
    let mut directory = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
    match directory.create(&staging) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    if !workspace_marker_matches(&staging, claim)? {
        let mut marker = tempfile::NamedTempFile::new_in(&staging)?;
        std::io::Write::write_all(&mut marker, claim.as_bytes())?;
        marker.as_file().sync_all()?;
        marker.persist_noclobber(staging.join(".daimon-topic"))?;
    }
    #[cfg(unix)]
    fs::File::open(&staging)?.sync_all()?;
    rename_workspace_noreplace(&staging, path)?;
    #[cfg(unix)]
    fs::File::open(root)?.sync_all()?;
    Ok(())
}

fn rename_workspace_noreplace(source: &Path, destination: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let source = std::ffi::CString::new(source.as_os_str().as_bytes())?;
        let destination = std::ffi::CString::new(destination.as_os_str().as_bytes())?;
        // Both paths are sibling paths. Never replace a directory installed by
        // a different operation in the interval before publication.
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                source.as_ptr(),
                libc::AT_FDCWD,
                destination.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(target_os = "macos")]
        let result =
            unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL) };
        if result == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (source, destination);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

async fn bind_direct_topic(app: &App, human: i64, operation: &Value, id: &str) -> Result<()> {
    let intent = &operation["intent"];
    let entry: SessionKey = serde_json::from_value(intent["entry"].clone())?;
    let chat = intent["target_chat"]
        .as_i64()
        .context("Missing destination chat")?;
    let name = intent["name"].as_str().context("Missing topic title")?;
    let root = Path::new(
        intent["context"]["topic_workspace_root"]
            .as_str()
            .context("Missing topic root")?,
    );
    anyhow::ensure!(
        App::validate_independent_topic_workspace(root)? == root,
        "Retained topic workspace changed"
    );
    let shared = &app.shared;
    let topic = match operation["phase"].as_str() {
        Some("prepared") => {
            let receipt = shared
                .telegram
                .create_forum_topic_checked(chat, name, || {
                    shared.store.interaction_creation_start(id, human)
                })
                .await?;
            shared
                .store
                .interaction_creation_topic(id, human, receipt.message_thread_id)?;
            app.record_created_topic(chat, &receipt);
            receipt.message_thread_id
        }
        Some("topic_known") => operation["topic"]
            .as_i64()
            .context("Missing topic receipt")?,
        _ => bail!("Topic creation is not claimed"),
    };
    let key = SessionKey::new(chat, Some(topic));
    let mut template = shared
        .store
        .get_session(entry)?
        .context("Source topic is unavailable")?;
    template.codex_thread_id = None;
    template.force_fresh_thread = true;
    template.session_title = Some(name.into());
    let folder = app.allocate_topic_workspace(root, name, key, human)?;
    app.apply_independent_topic_workspace(&mut template, folder.clone());
    app.initialize_topic_session_with_folder(key, human, &template, Some(&folder), Some(id))?;
    if let Err(error) = telegram_ingress::release_created_topic(app, key) {
        tracing::warn!(%id, %error, "Created topic updates remain retained");
    }
    for (chat, thread, text) in [
        (chat, Some(topic), "New conversation ready.".to_owned()),
        (
            entry.chat_id,
            Some(entry.thread_id).filter(|id| *id != 0),
            format!("Created topic {name}. Open it to start an independent conversation."),
        ),
    ] {
        if let Err(error) = app.send_plain_status(chat, thread, &text).await {
            tracing::warn!(%id, %error, "Could not deliver ready topic notice");
        }
    }
    Ok(())
}

/// Authenticated owner creation and recovery through the same retained writer.
pub(super) async fn owner_command(app: &App, human: i64, args: &str) -> Result<Value> {
    let parts: Vec<_> = args.split_whitespace().collect();
    let cfg = super::routing::profile(&app.shared)?;
    anyhow::ensure!(cfg.human_id == human, "Creation owner mismatch");
    if let Some(payload) = args.strip_prefix("empty ") {
        let mut request: Value = serde_json::from_str(payload)?;
        let origin_topic = request
            .as_object_mut()
            .and_then(|fields| fields.remove("origin_topic"))
            .map(serde_json::from_value::<i64>)
            .transpose()?;
        let selected: Create = serde_json::from_value(request.clone())?;
        anyhow::ensure!(
            selected.empty_profile.is_some() && selected.context_selectors.is_empty(),
            "Owner creation requires a selected worker and no imported context"
        );
        let key = cfg.entry();
        if let Some(topic) = origin_topic {
            let origin = SessionKey::new(key.chat_id, Some(topic));
            let native = app
                .shared
                .store
                .owner_empty_topic_entry_native(key, human)?;
            return create_selected(
                app,
                key,
                human,
                &native,
                request,
                &app.shared.shutdown,
                CreationMode::OwnerDirect(origin),
            )
            .await;
        }
        let native =
            app.shared
                .store
                .owner_empty_topic_relay_native(key, human, &selected.input_ref)?;
        return create(app, key, human, &native, request, &app.shared.shutdown).await;
    }
    if let ["status-original", update] = parts.as_slice() {
        let reference = InputReference::Telegram(update.parse()?);
        return Ok(app
            .shared
            .store
            .interaction_find_creation_for_input(cfg.entry(), human, reference.clone())?
            .unwrap_or_else(|| json!({"phase":"not_found","input_ref":reference})));
    }
    if let ["status-update", update] = parts.as_slice() {
        return app
            .shared
            .store
            .direct_topic_by_update(human, cfg.chat_id, update.parse()?);
    }
    let [verb, id, tail @ ..] = parts.as_slice() else {
        bail!("Expected creation status ID, reconcile ID EVENT_UPDATE or resume ID");
    };
    let op = app.shared.store.interaction_creation(id, human)?;
    let key: SessionKey = serde_json::from_value(op["intent"]["entry"].clone())?;
    let direct = op["intent"]["kind"] == "telegram_topic";
    anyhow::ensure!(
        if direct {
            op["intent"]["target_chat"] == cfg.chat_id
        } else {
            key == cfg.entry()
        },
        "Creation belongs to another entry"
    );
    if *verb == "status" && tail.is_empty() {
        return Ok(op);
    }
    if *verb == "resume" && tail.is_empty() && op["phase"] == "ready" {
        let topic = op["topic"].as_i64().context("Missing confirmed topic")?;
        let target = SessionKey::new(cfg.chat_id, Some(topic));
        anyhow::ensure!(
            app.shared.store.session_creator(target)? == human,
            "Topic owner changed"
        );
        telegram_ingress::release_created_topic(app, target)?;
        return Ok(op);
    }
    anyhow::ensure!(
        app.shared.config.telegram.enabled && app.shared.bot_id > 0,
        "Telegram service receipt requires its configured bot"
    );
    let reference: InputReference = serde_json::from_value(op["intent"]["input_update"].clone())?;
    match (*verb, tail) {
        ("reconcile", [event]) => {
            let reserved = cfg.targets.iter().map(|t| t.topic_id).collect::<Vec<_>>();
            let (receipt, fresh) = app.shared.store.interaction_creation_reconcile(
                id,
                human,
                app.shared.bot_id,
                event.parse()?,
                &reserved,
            )?;
            if !fresh {
                return Ok(receipt);
            }
        }
        ("resume", []) => anyhow::ensure!(
            (op["topic"].as_i64().is_some() && op["phase"] == "retained_topic")
                || (direct && op["phase"] == "retained_unsent"),
            "Only a confirmed topic or a known-unsent direct command may resume here"
        ),
        _ => bail!("Expected creation status ID, reconcile ID EVENT_UPDATE or resume ID"),
    }
    if direct {
        let (operation, claimed) = app.shared.store.claim_creation_resume(
            key,
            human,
            reference,
            &CancellationToken::new(),
            true,
        )?;
        if claimed {
            complete_direct_topic(app, human, &operation).await?;
        }
        return app.shared.store.interaction_creation(id, human);
    }
    let native = op["intent"]["entry_native"]
        .as_str()
        .context("Missing original native binding")?;
    resume(
        app,
        key,
        human,
        native,
        reference,
        &CancellationToken::new(),
    )
    .await
}

pub(super) fn workspace_owner_command(app: &App, human: i64, args: &str) -> Result<Value> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Interaction is unavailable")?;
    anyhow::ensure!(cfg.human_id == human, "Topic workspace owner mismatch");
    // Migration commands take an ID; set-cwd and plan keep a trailing path intact.
    let limit = match args.split(' ').next() {
        Some("prepare" | "commit" | "abort") => 5,
        // The previous directory is last and may contain spaces.
        Some("repair") => 6,
        _ => 4,
    };
    let parts: Vec<_> = args.splitn(limit, ' ').collect();
    let topic = parts
        .get(1)
        .context("A specific topic is required")?
        .parse::<i64>()?;
    // The paired chat's root conversation (0) moves only through a
    // projectless migration; adoption, set-cwd and repositories stay per topic.
    let root_chat_verb = matches!(
        parts.as_slice(),
        ["status", _] | ["plan", _, _] | ["prepare", _, _, _] | ["commit" | "abort", _, _, _]
    );
    anyhow::ensure!(
        topic > 0 || (topic == 0 && root_chat_verb),
        "A specific topic is required; the root chat (0) accepts only status, plan, prepare, commit and abort without a repository"
    );
    let key = SessionKey::new(cfg.chat_id, Some(topic));
    match parts.as_slice() {
        ["status", _] => workspace_for_migration(app, key, human, None),
        ["adopt", _, session] => workspace_for_topic(app, key, human, Some(session.parse()?)),
        ["set-cwd", _, session, path] => set_topic_cwd(app, key, human, session.parse()?, path),
        ["plan", _, session] => workspace_migration_plan(app, key, human, session.parse()?, None),
        ["plan", _, session, repo] => {
            workspace_migration_plan(app, key, human, session.parse()?, Some(repo))
        }
        ["prepare", _, session, id] => {
            super::workspace_migration::prepare(app, key, human, session.parse()?, id, None)
        }
        ["prepare", _, session, id, repo] => {
            super::workspace_migration::prepare(app, key, human, session.parse()?, id, Some(repo))
        }
        ["commit", _, session, id] => {
            super::workspace_migration::commit(app, key, human, session.parse()?, id)
        }
        ["abort", _, session, id] => {
            super::workspace_migration::abort(app, key, human, session.parse()?, id)
        }
        ["repair", _, session, id, native, from] => {
            super::workspace_migration::repair(app, key, human, session.parse()?, id, native, from)
        }
        _ => bail!(
            "Expected topics workspace status TOPIC, adopt TOPIC SESSION_ID, set-cwd TOPIC SESSION_ID PATH, plan TOPIC SESSION_ID [CANONICAL_REPO], prepare TOPIC SESSION_ID MIGRATION_ID [CANONICAL_REPO], commit TOPIC SESSION_ID MIGRATION_ID, abort TOPIC SESSION_ID MIGRATION_ID, settle TOPIC SESSION_ID MIGRATION_ID or repair TOPIC SESSION_ID MIGRATION_ID NATIVE_SESSION PREVIOUS_DIRECTORY"
        ),
    }
}

/// Owner operations on the continuity seed of a topic moved to Claude.
pub(super) fn continuity_owner_command(app: &App, human: i64, args: &str) -> Result<Value> {
    use base64::Engine as _;
    const USAGE: &str = "Expected topics continuity stage TOPIC SESSION_ID MIGRATION_ID SHA256 BASE64_SEED, status TOPIC SESSION_ID MIGRATION_ID or withdraw TOPIC SESSION_ID MIGRATION_ID";
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Interaction is unavailable")?;
    anyhow::ensure!(cfg.human_id == human, "Topic continuity owner mismatch");
    let parts: Vec<_> = args.split(' ').collect();
    let [verb, topic, session, id, rest @ ..] = parts.as_slice() else {
        bail!(USAGE);
    };
    let topic = topic.parse::<i64>()?;
    anyhow::ensure!(topic > 0, "A specific topic is required");
    let session = session.parse::<i64>()?;
    let key = SessionKey::new(cfg.chat_id, Some(topic));
    let store = &app.shared.store;
    match (*verb, rest) {
        ("stage", [sha256, encoded]) => {
            let text = String::from_utf8(
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .context("Continuity seed must be base64")?,
            )
            .context("Continuity seed must be UTF-8")?;
            store.stage_continuity_seed(key, human, session, id, sha256, &text)
        }
        ("status", []) => store
            .continuity_seed_status(key, human, session, id)?
            .context("Unknown continuity seed"),
        ("withdraw", []) => store.withdraw_continuity_seed(key, human, session, id),
        _ => bail!(USAGE),
    }
}

pub(super) fn workspace_migration_plan(
    app: &App,
    key: SessionKey,
    human: i64,
    session: i64,
    repository: Option<&str>,
) -> Result<Value> {
    anyhow::ensure!(
        key.thread_id > 0 || repository.is_none(),
        "The root chat moves only into its own folder, without a repository"
    );
    let binding = workspace_for_migration(app, key, human, None)?;
    let cfg = super::routing::profile(&app.shared)?;
    let root = cfg
        .topic_workspace_root
        .as_deref()
        .context("No topic workspace root selected")?;
    let root = App::validate_independent_topic_workspace(root)?;
    let current = app
        .shared
        .store
        .get_session(key)?
        .filter(|row| row.id == session && binding["session_id"] == session)
        .context("Topic session changed")?;
    let store = &app.shared.store;
    let observation = store
        .interaction_observation(key, human)?
        .filter(|value| value.session_id == session)
        .context("Topic execution changed")?;
    let repository = repository
        .map(|path| -> Result<Value> {
            let (repo, commit) = super::workspace_migration::canonical_repository(path, &root)?;
            Ok(json!({"origin":repo,"commit":commit,"locator":format!("git:{}",repo.display())}))
        })
        .transpose()?;
    // A Claude-served general has no portable route, but its native writer is
    // the Claude console, not the Codex thread: naming Codex here let a
    // projectless migration move only the Codex side and strand the console.
    let harness = if cfg.general_claude(key).is_some() {
        "claude"
    } else {
        cfg.portable_route(key)
            .map(|(engine, _)| engine.harness().name())
            .unwrap_or("codex")
    };
    Ok(json!({
        "schema":"daimon.topic-workspace-migration-plan/v1",
        "workspace":binding,
        "workspace_root":root,
        "repository":repository,
        "harness":harness,
        "execution":observation.execution,
        "last_retained_native_item":observation.native_item,
        "active":current.busy || observation.local_turn.as_ref().is_some_and(|(_, phase, _)| phase == "running"),
        "writer_held":store.native_writer_held(key)?,
        "native_relocation":"requires_exact_resume_proof",
        "changes_applied":false,
    }))
}

pub(super) fn set_topic_cwd(
    app: &App,
    key: SessionKey,
    human: i64,
    session: i64,
    path: &str,
) -> Result<Value> {
    let binding = workspace_for_topic(app, key, human, None)?;
    anyhow::ensure!(binding["session_id"] == session, "Topic session changed");
    let cwd = App::validate_independent_topic_workspace(Path::new(path))?;
    let cfg = super::routing::profile(&app.shared)?;
    if topic_workspace_pinned(&app.shared.store, &cfg, key, human)? {
        anyhow::ensure!(
            binding["working_directory"] == json!(cwd),
            "The selected worker requires its configured directory"
        );
    }
    app.shared
        .store
        .set_owned_topic_cwd(key, human, session, &cwd)?;
    workspace_for_topic(app, key, human, None)
}

/// A worker whose directory is fixed by its own store or profile.
pub(super) fn topic_workspace_fixed_worker(
    cfg: &crate::interaction::InteractionConfig,
    key: SessionKey,
) -> bool {
    cfg.portable_route(key).is_some_and(|(engine, worker)| {
        matches!(engine, ForegroundEngine::Qwen | ForegroundEngine::MiniMax)
            || worker.agy_cli
            || worker.goose_topic_store_id.is_some()
    })
}

pub(super) fn topic_workspace_pinned(
    store: &crate::store::Store,
    cfg: &crate::interaction::InteractionConfig,
    key: SessionKey,
    human: i64,
) -> Result<bool> {
    let fixed_worker = topic_workspace_fixed_worker(cfg, key);
    let pinned_empty_worker = store
        .empty_topic_profile(key, human)?
        .is_some_and(|profile| profile.harness == crate::execution::Harness::Claude);
    Ok(fixed_worker || pinned_empty_worker)
}

/// The workspace binding of one owned forum topic (thread > 0).
pub(super) fn workspace_for_topic(
    app: &App,
    key: SessionKey,
    human: i64,
    expected: Option<i64>,
) -> Result<Value> {
    workspace_binding(app, key, human, expected, false)
}

/// The workspace binding read and adopted by the owner migration controls:
/// a forum topic, or the paired chat's root conversation (thread 0). Only the
/// projectless Codex migration in workspace_migration.rs adopts a root-chat
/// folder; adopt, set-cwd and the session workspace tool use
/// [`workspace_for_topic`] and keep refusing thread 0.
pub(super) fn workspace_for_migration(
    app: &App,
    key: SessionKey,
    human: i64,
    expected: Option<i64>,
) -> Result<Value> {
    workspace_binding(app, key, human, expected, true)
}

fn workspace_binding(
    app: &App,
    key: SessionKey,
    human: i64,
    expected: Option<i64>,
    root_chat: bool,
) -> Result<Value> {
    let cfg = app
        .shared
        .config
        .interaction
        .as_ref()
        .context("Interaction is unavailable")?;
    anyhow::ensure!(
        cfg.human_id == human
            && cfg.chat_id == key.chat_id
            && (key.thread_id > 0 || (root_chat && key.thread_id == 0)),
        "Topic workspace owner mismatch"
    );
    let store = &app.shared.store;
    store.conversation_request_binding(human, key)?;
    let current = store
        .get_session(key)?
        .context("Topic session is unavailable")?;
    if let Some(id) = expected {
        anyhow::ensure!(id == current.id, "Topic session changed before adoption");
        let root = cfg
            .topic_workspace_root
            .as_deref()
            .context("No conversation folder root selected")?;
        let root = App::validate_independent_topic_workspace(root)?;
        let title = current.session_title.as_deref().unwrap_or("Topic");
        app.reserve_topic_workspace(&root, title, key, human, Some(id))?;
    }
    let session = store
        .get_session(key)?
        .context("Topic session is unavailable")?;
    anyhow::ensure!(session.id == current.id, "Topic session changed");
    store.conversation_request_binding(human, key)?;
    let claim = store.topic_folder_claim(key, human)?;
    let folder_ready = claim.as_ref().is_some_and(|(path, marker)| {
        workspace_marker_matches(path, marker).is_ok_and(|matches| matches)
    });
    Ok(json!({"topic":key.thread_id,"session_id":session.id,
        "conversation_folder":claim.map(|(path,_)| path),
        "folder_ready":folder_ready,"working_directory":session.cwd}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_creation_cannot_select_a_shared_fallback_or_fixed_worker() {
        use crate::execution::Harness;
        let root = tempfile::tempdir().unwrap();
        let mut cfg: crate::interaction::InteractionConfig = serde_json::from_value(json!({
            "human_id": 100, "chat_id": 100, "topic_id": 1,
            "independent_topic_workspace": root.path()
        }))
        .unwrap();
        assert!(managed_workspace_root(&cfg).is_err());
        cfg.topic_workspace_root = Some(root.path().to_owned());
        assert_eq!(
            managed_workspace_root(&cfg).unwrap(),
            root.path().canonicalize().unwrap()
        );
        let code = |result: Result<PathBuf>| {
            rejection(&result.unwrap_err()).unwrap()["code"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let selected = |harness: Harness| EmptyTopicProfile {
            harness,
            model: None,
            effort: None,
        };
        // A harness this host does not configure is refused clearly.
        for harness in [
            Harness::Antigravity,
            Harness::Goose,
            Harness::Muse,
            Harness::Qwen,
            Harness::MiniMax,
            Harness::Claude,
        ] {
            assert_eq!(
                code(creation_workspace(&cfg, &selected(harness))),
                "empty_profile_harness_unconfigured"
            );
        }
        assert_eq!(
            empty_profile_harnesses(&cfg),
            vec![json!({"harness":"codex"})]
        );
        // A configured worker that only runs in its fixed directory cannot
        // hold a topic in its own folder until its profile names the root.
        let cwd = tempfile::tempdir().unwrap();
        let profile = root.path().join("qwen-profile.json");
        let worker = |profile: &Path| -> crate::interaction::ForegroundConfig {
            serde_json::from_value(json!({
                "transport":{"command":["/bin/false"],"source":{"kind":"body",
                    "being_ref":format!("dm:being:v1:{}", "A".repeat(43)),"embodiment_id":"fixture"},
                    "timeout_seconds":5},
                "worker_command":["/bin/false","--profile",profile],"interaction_direct":true
            }))
            .unwrap()
        };
        cfg.qwen_foreground = Some(worker(&profile));
        let canonical = cwd.path().canonicalize().unwrap();
        fs::write(&profile, json!({"cwd":canonical}).to_string()).unwrap();
        assert_eq!(
            code(creation_workspace(&cfg, &selected(Harness::Qwen))),
            "fixed_topic_workspace_unavailable"
        );
        // The fixed directory itself still serves existing topics.
        assert_eq!(
            empty_workspace(&cfg, &selected(Harness::Qwen)).unwrap(),
            canonical
        );
        fs::write(
            &profile,
            json!({"cwd":canonical,"topicWorkspaceRoot":root.path().canonicalize().unwrap()})
                .to_string(),
        )
        .unwrap();
        assert_eq!(
            creation_workspace(&cfg, &selected(Harness::Qwen)).unwrap(),
            canonical
        );
        assert_eq!(
            empty_profile_harnesses(&cfg),
            vec![json!({"harness":"codex"}), json!({"harness":"qwen"})]
        );
        // Muse names its directory home and takes the topic folder natively.
        let muse = root.path().join("muse-profile.json");
        fs::write(&muse, json!({"home":canonical}).to_string()).unwrap();
        cfg.muse_foreground = Some(worker(&muse));
        assert_eq!(
            creation_workspace(&cfg, &selected(Harness::Muse)).unwrap(),
            canonical
        );
        // Claude is selectable with its paired subscription worker or with a
        // seat-proxied worker (a body outside the pool host); a profile with
        // neither is not.
        let claude = root.path().join("claude-profile.json");
        cfg.claude_foreground = Some(worker(&claude));
        for (auth, selectable) in [
            (json!({"subscriptionEmail":"seat@example.invalid"}), true),
            (
                json!({"seatProxy":{"socket":"/run/seat/claude.sock","subscriptionType":"team"},
                    "configurationDirectory":"/home/agent/.claude-body"}),
                true,
            ),
            (
                json!({"configurationDirectory":"/home/agent/.claude-body"}),
                false,
            ),
        ] {
            let mut profile = auth.clone();
            profile["cwd"] = json!(canonical);
            fs::write(&claude, profile.to_string()).unwrap();
            assert_eq!(
                creation_workspace(&cfg, &selected(Harness::Claude)).is_ok(),
                selectable,
                "{auth}"
            );
            assert_eq!(
                empty_profile_harnesses(&cfg).contains(&json!({"harness":"claude"})),
                selectable,
                "{auth}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn project_checkpoint_requires_the_claimed_private_regular_file() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let marker = root.path().join(".daimon-topic");
        let checkpoint = root.path().join("CONTINUITY.md");
        fs::write(&marker, "claim").unwrap();
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(topic_project_checkpoint(root.path(), "claim").is_none());
        symlink(&marker, &checkpoint).unwrap();
        assert!(topic_project_checkpoint(root.path(), "claim").is_none());
        fs::remove_file(&checkpoint).unwrap();
        fs::write(&checkpoint, "Verified branch and commit.").unwrap();
        fs::set_permissions(&checkpoint, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(topic_project_checkpoint(root.path(), "other").is_none());
        assert_eq!(
            topic_project_checkpoint(root.path(), "claim").as_deref(),
            Some("Verified branch and commit.")
        );
        fs::write(checkpoint, "x".repeat(8 * 1024 + 1)).unwrap();
        assert!(topic_project_checkpoint(root.path(), "claim").is_none());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn topic_workspace_recovers_a_staged_folder_and_refuses_an_unrelated_destination() {
        let root = tempfile::tempdir().unwrap();
        let claim = Uuid::now_v7().to_string();
        let staging = root.path().join(format!(".daimon-topic-{claim}"));
        let final_path = root.path().join("Design--100-42");
        fs::create_dir(&staging).unwrap();
        fs::create_dir(&final_path).unwrap();
        assert!(publish_workspace_folder(root.path(), &final_path, &claim).is_err());
        assert!(staging.is_dir());
        assert!(
            final_path
                .join(".daimon-topic")
                .try_exists()
                .is_ok_and(|exists| !exists)
        );
        fs::remove_dir(&final_path).unwrap();
        publish_workspace_folder(root.path(), &final_path, &claim).unwrap();
        assert!(!staging.exists());
        assert!(workspace_marker_matches(&final_path, &claim).unwrap());
        publish_workspace_folder(root.path(), &final_path, &claim).unwrap();
    }

    #[test]
    fn titles_preserve_human_spaces_and_rejections_are_safe() {
        for name in ["Diamond Badge", "Research", "共同 調査"] {
            validate_name(name).unwrap();
        }
        for name in [
            "",
            " padded",
            "trailing ",
            "t77",
            "bad\nname",
            "bad\tname",
            "<tag>",
            "#route",
        ] {
            let error = validate_name(name).unwrap_err();
            let result = rejection(&error).unwrap();
            assert_eq!(result["code"], "invalid_creation_title");
            assert_eq!(result["stage"], "before_intent");
        }
        assert!(validate_name(&"x".repeat(65)).is_err());
        assert!(rejection(&anyhow::anyhow!("private arbitrary failure")).is_none());
    }

    #[test]
    fn bounded_interview_keeps_source_identity_indices_and_small_originals() {
        let sources = (0..5)
            .map(|index| {
                json!({
                    "source_session":index,
                    "interpretation":{"revision":3,"supports":[2,3]},
                    "pinned_originals":{
                        "revision":format!("captured-{index}"),"boundary":"completed-cut",
                        "turn_ids":["a","b","c"],
                        "entries":["Other original evidence. ".repeat(4000),"Short original.","支持 evidence \"quoted\"\n".repeat(4000)],
                        "in_progress_entries":["Provisional 知見. ".repeat(4000)],
                        "bounded":false,"text_truncated":false
                    }
                })
            })
            .collect::<Vec<_>>();
        let original = json!({"purpose":"interview","exact_native_fork":false,"sources":sources});
        let bounded = bound_interview_context(original.clone()).unwrap();
        assert!(bounded.to_string().len() <= crate::store::Store::CREATION_CONTEXT_MAX_BYTES);
        for (before, after) in original["sources"]
            .as_array()
            .unwrap()
            .iter()
            .zip(bounded["sources"].as_array().unwrap())
        {
            assert_eq!(before["interpretation"], after["interpretation"]);
            let source = &after["pinned_originals"];
            assert_eq!(source["revision"], before["pinned_originals"]["revision"]);
            assert_eq!(source["turn_ids"], before["pinned_originals"]["turn_ids"]);
            assert_eq!(source["entries"].as_array().unwrap().len(), 3);
            assert_eq!(source["entries"][1], "Short original.");
            assert!(
                source["entries"][2]
                    .as_str()
                    .unwrap()
                    .starts_with("支持 evidence")
            );
            assert_eq!(source["in_progress_entries"].as_array().unwrap().len(), 1);
            assert_eq!(source["bounded"], true);
            assert_eq!(source["text_truncated"], true);
            assert_eq!(
                source["interview_excerpt"]["truncated_entry_indices"],
                json!([0, 2, 3])
            );
            assert_eq!(
                source["interview_excerpt"]["captured_source_sha256"],
                format!(
                    "{:x}",
                    Sha256::digest(before["pinned_originals"].to_string().as_bytes())
                )
            );
        }
    }

    #[test]
    fn small_interview_context_is_unchanged() {
        let context = json!({"sources":[{"pinned_originals":{"entries":["Exact source"]}}]});
        assert_eq!(bound_interview_context(context.clone()).unwrap(), context);
    }
}
