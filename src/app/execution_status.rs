//! Shared read-only display contract for an owned session's selected execution.
use super::*;
use crate::interaction::{ForegroundConfig, ForegroundEngine, InteractionConfig};
use serde_json::{Value, json};
use std::io::Read;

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
    config: &InteractionConfig,
    engine: ForegroundEngine,
) -> PortableRuntime {
    let Some(selected) = config
        .foreground(engine)
        .filter(|profile| profile.interaction_direct)
    else {
        return PortableRuntime::unknown(engine);
    };
    let (runtime, _) = worker_runtime(engine, selected);
    runtime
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
    // The new core takes `/goal` in each conversation it has.
    let native = match engine {
        Some(ForegroundEngine::Claude) => Some(Vec::<String>::new()),
        _ => None,
    };
    let goal = super::new_core::owned_by_new(app, key);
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
            profiles.push((engine, portable_runtime(&config, engine).await));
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
