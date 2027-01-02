//! Shared read-only display contract for an owned session's selected execution.
use super::*;
use crate::interaction::{ForegroundConfig, ForegroundEngine, InteractionConfig};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Read;

#[derive(Default)]
pub(super) struct ClaudeRuntimeCache {
    observation: Option<([u8; 32], Instant, Value)>,
}

pub(super) fn profile_bytes(path: &str) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?.take(65537);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    (bytes.len() <= 65536).then_some(bytes)
}

fn safe_label(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| {
        !text.trim().is_empty() && text.len() <= 128 && !text.chars().any(char::is_control)
    })
}

pub(super) struct PortableRuntime {
    status: Value,
    topic_models: Vec<(i64, String, String)>,
}

impl PortableRuntime {
    pub(super) fn fresh_capacity(&self) -> bool {
        let now = Utc::now().timestamp();
        ["session", "weekly"].into_iter().all(|window| {
            self.status[format!("{window}_available_percent")]
                .as_f64()
                .is_some_and(|n| n > 0.0)
                && self.status[format!("{window}_resets_at")]
                    .as_i64()
                    .is_some_and(|t| t > now)
        })
    }

    fn unknown(engine: ForegroundEngine) -> Self {
        Self {
            status: json!({"harness":engine.name(),"model":null,"effort":null}),
            topic_models: Vec::new(),
        }
    }

    pub(super) fn for_topic(&self, topic_id: Option<i64>) -> Value {
        let mut status = self.status.clone();
        if let Some((_, model, effort)) = self
            .topic_models
            .iter()
            .find(|(id, ..)| Some(*id) == topic_id)
        {
            status["model"] = json!(model);
            status["effort"] = json!(effort);
        }
        status
    }

    fn read_topic_models(&mut self, profile: &Value) {
        let Some(rows) = profile["topicModels"]
            .as_array()
            .filter(|rows| rows.len() <= 8)
        else {
            return;
        };
        for row in rows {
            let Some(id) = row["topicId"]
                .as_str()
                .and_then(|id| id.parse::<i64>().ok())
                .filter(|id| *id > 0)
            else {
                continue;
            };
            let (Some(model), Some(effort)) =
                (safe_label(&row["model"]), safe_label(&row["effort"]))
            else {
                continue;
            };
            if matches!(effort, "low" | "medium" | "high" | "xhigh" | "max") {
                self.topic_models
                    .push((id, model.to_owned(), effort.to_owned()));
            }
        }
    }
}

async fn observe_claude(
    shared: &AppShared,
    command: &[String],
    index: usize,
    key: [u8; 32],
) -> Value {
    let mut cache = shared.claude_runtime_cache.lock().await;
    if let Some((cached, until, value)) = cache.observation.as_ref()
        && *cached == key
        && *until > Instant::now()
    {
        return value.clone();
    }
    let observed = sample_claude_runtime(command, index, key, None, CapacityTarget::Profile).await;
    let ttl = if observed.is_object() { 90 } else { 20 };
    cache.observation = Some((
        key,
        Instant::now() + Duration::from_secs(ttl),
        observed.clone(),
    ));
    observed
}

/// A model-free capacity observation of a portable worker's own
/// subscription (`--observe-capacity <profile>`): Muse's Contributor
/// subscription, or the agy account's model-group quota (`agy usage`).
#[derive(Default)]
pub(super) struct WorkerCapacityCache {
    observed: Option<([u8; 32], Instant, Option<i64>)>,
}

pub(super) type MuseCapacityCache = WorkerCapacityCache;

impl WorkerCapacityCache {
    pub(super) async fn available(&mut self, command: &[String]) -> bool {
        let Some(index) = command.windows(2).position(|args| {
            args[0] == "--profile" && std::path::Path::new(&args[1]).is_absolute()
        }) else {
            return false;
        };
        let Some(bytes) = profile_bytes(&command[index + 1]) else {
            return false;
        };
        let key = fingerprint(command, &bytes);
        if let Some((cached, observed, until)) = self.observed
            && cached == key
            && observed.elapsed() < Duration::from_secs(60)
        {
            return until.is_some_and(|stamp| stamp > Utc::now().timestamp_millis());
        }
        let mut probe = tokio::process::Command::new(&command[0]);
        probe
            .args(&command[1..index])
            .args(["--observe-capacity", &command[index + 1]])
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let observation = tokio::time::timeout(Duration::from_secs(10), probe.output()).await;
        let until = match observation {
            Ok(Ok(output))
                if output.status.success()
                    && output.stdout.len() <= 256
                    && profile_bytes(&command[index + 1])
                        .is_some_and(|bytes| fingerprint(command, &bytes) == key) =>
            {
                serde_json::from_slice::<Value>(&output.stdout)
                    .ok()
                    .and_then(|value| value["availableUntilMs"].as_i64())
            }
            _ => None,
        };
        self.observed = Some((key, Instant::now(), until));
        until.is_some_and(|stamp| stamp > Utc::now().timestamp_millis())
    }
}

/// The account a quota continuation depends on: the profile account, the
/// pool slot pinned to a native session, or that session's failover slot.
#[derive(Clone, Copy)]
enum CapacityTarget<'a> {
    Profile,
    Pinned(&'a str),
    Failover(&'a str),
}

async fn sample_claude_runtime(
    command: &[String],
    index: usize,
    key: [u8; 32],
    topic: Option<i64>,
    target: CapacityTarget<'_>,
) -> Value {
    let mut invocation = command.to_owned();
    invocation.truncate(index + 2);
    let native = match target {
        CapacityTarget::Profile => None,
        CapacityTarget::Pinned(native) | CapacityTarget::Failover(native) => Some(native),
    };
    if native.is_some_and(|native| {
        topic.is_none()
            || uuid::Uuid::parse_str(native).map_or(true, |uuid| uuid.to_string() != native)
    }) {
        return Value::Null;
    }
    invocation[index] = if matches!(target, CapacityTarget::Failover(_)) {
        "--observe-failover"
    } else {
        "--observe-runtime"
    }
    .into();
    invocation.extend(topic.map(|id| id.to_string()));
    invocation.extend(native.map(str::to_owned));
    let mut child = tokio::process::Command::new(&invocation[0]);
    child
        .args(&invocation[1..])
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    // A failover probe verifies the broker's decision slot by slot (at most
    // seven usage reads within its own bound); a plain reading is one read.
    let bound = if matches!(target, CapacityTarget::Failover(_)) {
        60
    } else {
        12
    };
    let sample = tokio::time::timeout(Duration::from_secs(bound), child.output()).await;
    match sample {
        Ok(Ok(output)) if output.status.success() && output.stdout.len() <= 2048 => {
            serde_json::from_slice::<Value>(&output.stdout).ok()
        }
        _ => None,
    }
    .filter(|_| {
        profile_bytes(&command[index + 1]).is_some_and(|bytes| fingerprint(command, &bytes) == key)
    })
    .unwrap_or(Value::Null)
}

fn read_claude_profile(command: &[String]) -> Option<(usize, Vec<u8>, Value)> {
    let index = command
        .windows(2)
        .position(|args| args[0] == "--profile" && std::path::Path::new(&args[1]).is_absolute())?;
    let bytes = profile_bytes(&command[index + 1])?;
    let profile: Value = serde_json::from_slice(&bytes).ok()?;
    profile["subscriptionEmail"]
        .as_str()
        .filter(|s| !s.is_empty())?;
    Some((index, bytes, profile))
}

fn claude_profile(command: &[String]) -> Option<(usize, [u8; 32])> {
    let (index, bytes, _) = read_claude_profile(command)?;
    Some((index, fingerprint(command, &bytes)))
}

pub(super) fn claude_quota_profiles(command: &[String]) -> Option<[String; 2]> {
    let (_, bytes, mut profile) = read_claude_profile(command)?;
    let raw_key = fingerprint(command, &bytes);
    // Live body validation still checks the signed manifest. This pin is for
    // the same provider profile and native body across authority revisions.
    if let Some(body) = profile["body"].as_object_mut() {
        body.remove("manifestHash");
    }
    let canonical = serde_json::to_vec(&profile).ok()?;
    let key = fingerprint(command, &canonical);
    Some([
        format!("v2:{:x}", sha2::digest::Output::<Sha256>::from(key)),
        format!("{:x}", sha2::digest::Output::<Sha256>::from(raw_key)),
    ])
}

pub(super) fn claude_quota_profile(command: &[String]) -> Option<String> {
    let [current, _] = claude_quota_profiles(command)?;
    Some(current)
}

/// The exact portable worker command and profile a quota continuation is
/// pinned to: Muse's, or the agy CLI worker's.
pub(super) fn portable_quota_profile(
    engine: crate::interaction::ForegroundEngine,
    command: &[String],
) -> Option<String> {
    match engine {
        crate::interaction::ForegroundEngine::Muse => worker_quota_profile("muse", command),
        crate::interaction::ForegroundEngine::Antigravity => worker_quota_profile("agy", command),
        _ => None,
    }
}

fn worker_quota_profile(prefix: &str, command: &[String]) -> Option<String> {
    let index = command
        .windows(2)
        .position(|args| args[0] == "--profile" && std::path::Path::new(&args[1]).is_absolute())?;
    let bytes = profile_bytes(&command[index + 1])?;
    let key = fingerprint(command, &bytes);
    Some(format!(
        "{prefix}:{:x}",
        sha2::digest::Output::<Sha256>::from(key)
    ))
}

pub(super) fn claude_quota_profile_matches(command: &[String], expected: Option<&str>) -> bool {
    expected.is_some_and(|expected| {
        claude_quota_profiles(command)
            .is_some_and(|profiles| profiles.iter().any(|p| p == expected))
    })
}

/// `native` reads the pool slot pinned to that session instead of the profile account.
pub(super) async fn claude_quota_still_limited(
    command: &[String],
    topic: i64,
    native: Option<&str>,
    profile: &str,
    window: &str,
    reset: i64,
) -> bool {
    let Some((index, key)) = claude_profile(command) else {
        return false;
    };
    if !claude_quota_profile_matches(command, Some(profile)) {
        return false;
    }
    let field = match window {
        "five_hour" => "session",
        "seven_day" => "weekly",
        _ => return false,
    };
    let target = native.map_or(CapacityTarget::Profile, CapacityTarget::Pinned);
    let observed = sample_claude_runtime(command, index, key, Some(topic), target).await;
    observed[field]["available"].as_f64() == Some(0.0)
        && observed[field]["resets_at"].as_i64() == Some(reset)
        && reset > Utc::now().timestamp()
}

/// `native` reads the pool slot pinned to that session instead of the profile account.
pub(super) async fn claude_reset_available(
    command: &[String],
    topic: i64,
    native: Option<&str>,
    profile: &str,
    window: &str,
    reset: i64,
) -> bool {
    let Some((index, key)) = claude_profile(command) else {
        return false;
    };
    if !claude_quota_profile_matches(command, Some(profile)) {
        return false;
    }
    let field = match window {
        "five_hour" => "session",
        "seven_day" => "weekly",
        _ => return false,
    };
    let target = native.map_or(CapacityTarget::Profile, CapacityTarget::Pinned);
    let observed = sample_claude_runtime(command, index, key, Some(topic), target).await;
    observed[field]["available"]
        .as_f64()
        .is_some_and(|n| n > 0.0 && n <= 100.0)
        && observed[field]["resets_at"]
            .as_i64()
            .is_some_and(|n| n > reset && n > Utc::now().timestamp())
}

/// Whether the slot a resume of `native` would be offered (owner-enabled
/// failover from its limited pinned slot) verifies room in `window` now.
pub(super) async fn claude_failover_available(
    command: &[String],
    topic: i64,
    native: &str,
    profile: &str,
    window: &str,
) -> bool {
    let Some((index, key)) = claude_profile(command) else {
        return false;
    };
    if !claude_quota_profile_matches(command, Some(profile)) {
        return false;
    }
    let field = match window {
        "five_hour" => "session",
        "seven_day" => "weekly",
        _ => return false,
    };
    let observed = sample_claude_runtime(
        command,
        index,
        key,
        Some(topic),
        CapacityTarget::Failover(native),
    )
    .await;
    // The broker's versioned quota decision chose this slot for a transfer.
    observed["decision"]["schema"] == "claude-pool-decision/v1"
        && observed["decision"]["action"] == "transfer"
        && observed["decision"]["target"] == observed["slot"]
        && observed["decision"]["revision"]
            .as_i64()
            .is_some_and(|revision| revision > 0)
        && observed["slot"]
            .as_str()
            .is_some_and(|slot| !slot.is_empty())
        && observed[field]["available"]
            .as_f64()
            .is_some_and(|n| n > 0.0 && n <= 100.0)
        && observed[field]["resets_at"]
            .as_i64()
            .is_some_and(|n| n > Utc::now().timestamp())
}

fn fingerprint(command: &[String], bytes: &[u8]) -> [u8; 32] {
    let mut digest = Sha256::new();
    for part in command {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    digest.update(bytes);
    digest.finalize().into()
}

/// What a worker's own profile file says of its model, with nothing started;
/// and that profile: where its command names it, its bytes and its value.
pub(super) fn worker_runtime(
    engine: ForegroundEngine,
    worker: &ForegroundConfig,
) -> (PortableRuntime, Option<(usize, Vec<u8>, Value)>) {
    let mut runtime = PortableRuntime::unknown(engine);
    let command = &worker.worker_command;
    let Some(index) = command
        .windows(2)
        .position(|args| args[0] == "--profile" && std::path::Path::new(&args[1]).is_absolute())
    else {
        return (runtime, None);
    };
    let Some(bytes) = profile_bytes(&command[index + 1]) else {
        return (runtime, None);
    };
    let Ok(profile) = serde_json::from_slice::<Value>(&bytes) else {
        return (runtime, None);
    };
    for field in ["model", "effort"] {
        if let Some(value) = safe_label(&profile[field]) {
            runtime.status[field] = json!(value);
        }
    }
    if engine == ForegroundEngine::Claude
        && command
            .iter()
            .any(|argument| argument == "--topic-models-v1")
    {
        runtime.read_topic_models(&profile);
    }
    (runtime, Some((index, bytes, profile)))
}

pub(super) async fn portable_runtime(
    shared: &AppShared,
    config: &InteractionConfig,
    engine: ForegroundEngine,
) -> PortableRuntime {
    let Some(selected) = config
        .foreground(engine)
        .filter(|profile| profile.interaction_direct)
    else {
        return PortableRuntime::unknown(engine);
    };
    let command = &selected.worker_command;
    let (mut runtime, read) = worker_runtime(engine, selected);
    let Some((index, bytes, profile)) = read else {
        return runtime;
    };
    // With the old engine off no worker of it is started to ask: what the new
    // core serves, that core says.
    if engine != ForegroundEngine::Claude
        || profile["subscriptionEmail"].as_str().is_none()
        || shared.engine_flag.old_engine_off()
    {
        return runtime;
    }
    let observed = observe_claude(shared, command, index, fingerprint(command, &bytes)).await;
    if let Some(model) = safe_label(&observed["model"]).filter(|model| model.starts_with("claude-"))
    {
        runtime.status["model"] = json!(model);
    }
    for window in ["weekly", "session"] {
        if let (Some(available), Some(resets_at)) = (
            observed[window]["available"]
                .as_f64()
                .filter(|value| (0.0..=100.0).contains(value)),
            observed[window]["resets_at"]
                .as_i64()
                .filter(|time| *time > Utc::now().timestamp()),
        ) {
            runtime.status[format!("{window}_available_percent")] = json!(available);
            runtime.status[format!("{window}_resets_at")] = json!(resets_at);
        }
    }
    runtime
}

async fn observe_claude_commands(config: &InteractionConfig) -> Option<Vec<String>> {
    let command = &config.foreground(ForegroundEngine::Claude)?.worker_command;
    let index = command
        .windows(2)
        .position(|args| args[0] == "--profile" && std::path::Path::new(&args[1]).is_absolute())?;
    let mut child = tokio::process::Command::new(&command[0]);
    child
        .args(&command[1..index])
        .args(["--observe-commands", &command[index + 1]])
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(6), child.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() || output.stdout.len() > 9_000 {
        return None;
    }
    let names: Vec<String> = serde_json::from_slice(&output.stdout).ok()?;
    (names.len() <= 128
        && names.iter().all(|name| {
            !name.is_empty()
                && name.len() <= 64
                && name.as_bytes()[0].is_ascii_alphanumeric()
                && name.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte)
                })
        }))
    .then_some(names)
}

pub(super) async fn conversation_commands(
    app: &App,
    human: i64,
    config: &InteractionConfig,
    reply: Option<&crate::store::ConversationReply>,
) -> Result<Value> {
    let store = &app.shared.store;
    let entry = config.entry();
    let before = store.conversation_request_binding(human, entry)?;
    let key = store.conversation_command_topic(human, entry, reply)?;
    let selected = store.interaction_profile(config)?;
    let engine = selected.portable_route(key).map(|(engine, _)| engine);
    let mut available = vec![json!({"name":"commands","description":"Show this topic’s commands"})];
    // No worker of this engine is started to ask its names where it serves
    // nothing: the new core takes `/goal` in each conversation it has.
    let off = app.shared.engine_flag.old_engine_off();
    let native = match engine {
        Some(ForegroundEngine::Claude) if off => Some(vec![]),
        Some(ForegroundEngine::Claude) => observe_claude_commands(&selected).await,
        _ => None,
    };
    let goal = if off {
        super::new_core::owned_by_new(app, key)
    } else {
        native
            .as_ref()
            .is_some_and(|names| names.iter().any(|name| name == "goal"))
    };
    if reply.is_some_and(|reply| !reply.source.contains('/')) && goal {
        available.push(json!({"name":"goal","description":"Read or set its goal"}));
    }
    let after = store.conversation_request_binding(human, entry)?;
    let key_now = store.conversation_command_topic(human, entry, reply)?;
    let engine_now = store
        .interaction_profile(config)?
        .portable_route(key_now)
        .map(|(engine, _)| engine);
    if before["entry_binding"] != after["entry_binding"] || key != key_now || engine != engine_now {
        bail!("Selected conversation changed");
    }
    Ok(json!({
        "schema":"daimon.command-catalog/v1",
        "entry_binding":after["entry_binding"],
        "harness":engine.map_or("codex", ForegroundEngine::name),
        "available":available,
        "native":native,
    }))
}

pub(super) async fn workspace(app: &App, human: i64, config: &InteractionConfig) -> Result<Value> {
    let config = app.shared.store.interaction_profile(config)?;
    let mut view = app
        .shared
        .store
        .conversation_workspace_destinations(human, config.entry())?;
    let mut profiles = Vec::new();
    for engine in [
        ForegroundEngine::Claude,
        ForegroundEngine::Antigravity,
        ForegroundEngine::Goose,
        ForegroundEngine::Muse,
        ForegroundEngine::Qwen,
        ForegroundEngine::MiniMax,
    ] {
        if config
            .foreground(engine)
            .is_some_and(|profile| profile.interaction_direct)
        {
            profiles.push((engine, portable_runtime(&app.shared, &config, engine).await));
        }
    }
    let codex = &app.shared.config.codex;
    let apply = |key, runtime: &mut Value| -> Result<()> {
        // The harness that actually serves the conversation: its configured
        // route, the general conversation's selected harness, or the harness
        // of its current execution binding (a topic moved off Codex). The
        // Codex session fields are only Codex's own fallback settings.
        let binding = app.shared.store.execution_binding(key, human)?;
        let engine = config
            .portable_route(key)
            .map(|(engine, _)| engine)
            .or_else(|| config.general_claude(key).map(|_| ForegroundEngine::Claude))
            .or_else(|| {
                binding
                    .as_ref()
                    .and_then(|binding| ForegroundEngine::for_harness(binding.harness))
            });
        if let Some(engine) = engine
            && let Some((_, current)) = profiles.iter().find(|(candidate, _)| *candidate == engine)
        {
            let topic_id = binding.map(|binding| binding.conversation_id);
            *runtime = current.for_topic(topic_id);
            if let Some(selected) = app
                .shared
                .store
                .empty_topic_profile(key, human)?
                .filter(|selected| selected.harness == engine.harness())
            {
                if let Some(model) = selected.model {
                    runtime["model"] = json!(model);
                }
                if let Some(effort) = selected.effort {
                    runtime["effort"] = json!(effort);
                }
            }
            return Ok(());
        }
        if !runtime.is_object() {
            *runtime = json!({"harness":"codex"});
        }
        if runtime["model"].is_null() {
            runtime["model"] = json!(codex.default_model);
        }
        if runtime["effort"].is_null() {
            runtime["effort"] = json!(codex.default_reasoning_effort);
        }
        if !codex
            .session_profiles
            .iter()
            .any(|profile| profile.key() == key)
        {
            runtime["quota_source"] = json!("codex");
        }
        Ok(())
    };
    apply(config.entry(), &mut view["entry_runtime"])?;
    if let Some(items) = view["items"].as_array_mut() {
        for item in items {
            let key = item["audio_key"].as_str().and_then(|raw| {
                let (chat, topic) = raw.split_once(':')?;
                Some(SessionKey::new(
                    chat.parse().ok()?,
                    Some(topic.parse().ok()?),
                ))
            });
            if let Some(key) = key {
                apply(key, &mut item["runtime"])?;
            }
        }
    }
    let mut portable_status = serde_json::Map::new();
    for target in &config.targets {
        let key = SessionKey::new(config.chat_id, Some(target.topic_id));
        let Some(binding) = app.shared.store.execution_binding(key, human)? else {
            continue;
        };
        let Some((engine, _)) = config.portable_route(key) else {
            continue;
        };
        let Some((_, runtime)) = profiles.iter().find(|(candidate, _)| *candidate == engine) else {
            continue;
        };
        let (started, waiting) = app.shared.store.routed_portable_status(
            binding.conversation_id,
            human,
            engine.name(),
        )?;
        let execution = match (started, waiting) {
            (Some(_), _) => "working",
            (None, 0) => "idle",
            (None, _) => "queued",
        };
        let mut status = runtime.for_topic(Some(binding.conversation_id));
        if let Some(selected) = app
            .shared
            .store
            .empty_topic_profile(key, human)?
            .filter(|selected| selected.harness == engine.harness())
        {
            if let Some(model) = selected.model {
                status["model"] = json!(model);
            }
            if let Some(effort) = selected.effort {
                status["effort"] = json!(effort);
            }
        }
        portable_status.insert(
            format!("{}:{}", key.chat_id, key.thread_id),
            json!({"session":binding.conversation_id,"runtime":status,"execution":execution,
                "observed_at":Utc::now().timestamp_millis() as f64 / 1000.0}),
        );
    }
    view["portable_status"] = Value::Object(portable_status);
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn quota_capacity_reads_the_pinned_slot_and_its_failover_target() {
        let temp = tempfile::tempdir().unwrap();
        let owner = temp.path().join("profile.json");
        let fixture = temp.path().join("observer.sh");
        std::fs::write(&owner, r#"{"subscriptionEmail":"owner@example.invalid"}"#).unwrap();
        let reset = Utc::now().timestamp() + 3600;
        let native = "627b6f7e-50a1-46ad-90d2-684c5faf97c3";
        // The profile account has room; the pinned slot is exhausted; the
        // failover slot has room. Each reading names only what was asked for.
        let profile_read = json!({"session":{"available":90,"resets_at":reset}});
        let pinned_read = json!({"session":{"available":0,"resets_at":reset},"slot":"ai001"});
        let failover_read = json!({"session":{"available":70,"resets_at":reset},"slot":"ai002",
            "decision":{"schema":"claude-pool-decision/v1","revision":3,"action":"transfer","target":"ai002"}});
        // A reading without the broker's decision, or one for another slot, is not a transfer.
        let undecided = "0f0e6a52-3c38-4f57-9d0a-7b8a1c2d3e4f";
        let undecided_read = json!({"session":{"available":70,"resets_at":reset},"slot":"ai002"});
        let other = "1f0e6a52-3c38-4f57-9d0a-7b8a1c2d3e4f";
        let other_read = json!({"session":{"available":70,"resets_at":reset},"slot":"ai003",
            "decision":{"schema":"claude-pool-decision/v1","revision":3,"action":"transfer","target":"ai002"}});
        std::fs::write(
            &fixture,
            format!(
                "test \"$3\" = 17 || exit 2\n\
                 case \"$1:$4\" in\n\
                 --observe-runtime:) printf '%s' '{profile_read}' ;;\n\
                 --observe-runtime:{native}) printf '%s' '{pinned_read}' ;;\n\
                 --observe-failover:{native}) printf '%s' '{failover_read}' ;;\n\
                 --observe-failover:{undecided}) printf '%s' '{undecided_read}' ;;\n\
                 --observe-failover:{other}) printf '%s' '{other_read}' ;;\n\
                 *) exit 2 ;;\n\
                 esac\n"
            ),
        )
        .unwrap();
        let args = vec![
            "/bin/sh".to_owned(),
            fixture.to_string_lossy().to_string(),
            "--profile".into(),
            owner.to_string_lossy().to_string(),
        ];
        let profile = claude_quota_profile(&args).unwrap();
        let limited = reset - 7200;
        // Without the session, the profile account would wrongly look renewed.
        assert!(claude_reset_available(&args, 17, None, &profile, "five_hour", limited).await);
        assert!(
            !claude_reset_available(&args, 17, Some(native), &profile, "five_hour", limited).await
        );
        assert!(
            claude_quota_still_limited(&args, 17, Some(native), &profile, "five_hour", reset).await
        );
        assert!(!claude_quota_still_limited(&args, 17, None, &profile, "five_hour", reset).await);
        assert!(claude_failover_available(&args, 17, native, &profile, "five_hour").await);
        assert!(!claude_failover_available(&args, 17, native, &profile, "seven_day").await);
        assert!(
            !claude_failover_available(&args, 17, "not-a-session", &profile, "five_hour").await
        );
        assert!(!claude_failover_available(&args, 17, native, "other-profile", "five_hour").await);
        assert!(!claude_failover_available(&args, 17, undecided, &profile, "five_hour").await);
        assert!(!claude_failover_available(&args, 17, other, &profile, "five_hour").await);
    }

    #[tokio::test]
    async fn quota_observer_samples_only_the_selected_topic_and_new_window() {
        let temp = tempfile::tempdir().unwrap();
        let owner = temp.path().join("profile.json");
        let fixture = temp.path().join("observer.sh");
        std::fs::write(&owner, r#"{"subscriptionEmail":"owner@example.invalid"}"#).unwrap();
        let reset = Utc::now().timestamp();
        std::fs::write(
            &fixture,
            format!(
                "test \"$1\" = --observe-runtime && test \"$3\" = 17 || exit 2\nprintf '%s' '{}'",
                json!({"weekly":{"available":75,"resets_at":reset+600},
                       "session":{"available":0,"resets_at":reset+600}})
            ),
        )
        .unwrap();
        let args = vec![
            "/bin/sh".to_owned(),
            fixture.to_string_lossy().to_string(),
            "--profile".into(),
            owner.to_string_lossy().to_string(),
            "--topic-models-v1".into(),
        ];
        let profile = claude_quota_profile(&args).unwrap();
        assert!(claude_reset_available(&args, 17, None, &profile, "seven_day", reset).await);
        assert!(!claude_reset_available(&args, 18, None, &profile, "seven_day", reset).await);
        assert!(!claude_reset_available(&args, 17, None, &profile, "five_hour", reset).await);
        assert!(!claude_reset_available(&args, 17, None, &profile, "seven_day_opus", reset).await);
        assert!(!claude_reset_available(&args, 17, None, &profile, "seven_day", reset + 600).await);
        std::fs::write(
            &owner,
            r#"{"subscriptionEmail":"different@example.invalid"}"#,
        )
        .unwrap();
        assert!(!claude_reset_available(&args, 17, None, &profile, "seven_day", reset).await);
    }

    #[test]
    fn quota_profile_survives_a_signed_manifest_update_without_crossing_body_or_account() {
        let dir = tempfile::tempdir().unwrap();
        let owner = dir.path().join("profile.json");
        let args = vec![
            "/fixture/claude".into(),
            "--profile".into(),
            owner.to_string_lossy().into_owned(),
        ];
        let mut body = json!({
            "beingRef": "being",
            "embodimentId": "body",
            "incarnationId": "incarnation",
            "manifestHash": "predecessor"
        });
        let write_profile = |body, email| {
            std::fs::write(
                &owner,
                serde_json::to_vec(&json!({"subscriptionEmail":email,"body":body})).unwrap(),
            )
            .unwrap();
        };
        write_profile(body.clone(), "owner@example.invalid");
        let [current, legacy] = claude_quota_profiles(&args).unwrap();
        assert!(claude_quota_profile_matches(&args, Some(&legacy)));

        body["manifestHash"] = json!("successor");
        write_profile(body.clone(), "owner@example.invalid");
        assert!(claude_quota_profile_matches(&args, Some(&current)));
        assert!(!claude_quota_profile_matches(&args, Some(&legacy)));

        write_profile(body.clone(), "other@example.invalid");
        assert!(!claude_quota_profile_matches(&args, Some(&current)));
        body["incarnationId"] = json!("different");
        write_profile(body, "owner@example.invalid");
        assert!(!claude_quota_profile_matches(&args, Some(&current)));
        assert!(!claude_quota_profile_matches(&args, None));
    }

    #[test]
    fn only_the_bound_topic_displays_its_configured_claude_model() {
        let mut runtime = PortableRuntime {
            status: json!({"model":"claude-opus-5-5","effort":"medium","weekly_available_percent":50}),
            topic_models: Vec::new(),
        };
        runtime.read_topic_models(&json!({"topicModels":[
            {"topicId":"17","model":"claude-fable-5-2","effort":"high"}
        ]}));
        assert_eq!(
            runtime.for_topic(Some(17)),
            json!({
                "model":"claude-fable-5-2","effort":"high","weekly_available_percent":50
            })
        );
        assert_eq!(runtime.for_topic(Some(18)), runtime.status);
        assert_eq!(runtime.for_topic(None), runtime.status);
    }
}
