//! `/model` and `/effort` for topics served by a native harness worker.
//!
//! A selection belongs to one harness. It is applied to the next turns of that
//! harness only when its worker declares per-turn selection; otherwise the
//! command says so and stores nothing, so nothing is kept that is never used.
use super::*;
use crate::interaction::{ForegroundConfig, ForegroundEngine};
use serde_json::{Value, json};

/// Worker argument declaring that a start frame may carry `selection`.
pub(crate) const SESSION_SELECTION_FLAG: &str = "--session-selection-v1";
const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// A model identifier as harness CLIs accept it (`claude-opus-5-5`, `opus`, `sonnet[1m]`).
pub(crate) fn valid_model_label(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 160
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-[]".contains(&b))
}

/// Efforts the harness accepts per turn, or None when it has no per-turn selection.
pub(crate) fn per_turn_efforts(
    engine: ForegroundEngine,
    config: &ForegroundConfig,
) -> Option<&'static [&'static str]> {
    (engine == ForegroundEngine::Claude
        && config
            .worker_command
            .iter()
            .any(|argument| argument == SESSION_SELECTION_FLAG))
    .then_some(&CLAUDE_EFFORTS[..])
}

/// Map `/think` vocabulary onto the harness levels; None for an unknown level.
pub(crate) fn harness_effort(level: &str, efforts: &[&str]) -> Option<String> {
    let level = level.trim().to_ascii_lowercase();
    let level = match level.as_str() {
        "minimal" if !efforts.contains(&"minimal") => "low",
        "maximum" => "max",
        "extra-high" | "extra_high" | "x-high" => "xhigh",
        other => other,
    };
    efforts.contains(&level).then(|| level.to_owned())
}

/// The `(model, effort)` of a launch that are sent with a turn.
fn sent(launch: &crate::store::model_activation::ModelLaunch) -> (Option<&str>, Option<&str>) {
    let model = launch
        .activation
        .as_ref()
        .filter(|a| a.remaining > 0)
        .map(|a| a.model.as_str())
        .or(launch.standing_model.as_deref());
    (
        model.filter(|model| valid_model_label(model)),
        launch
            .effort
            .as_deref()
            .filter(|effort| CLAUDE_EFFORTS.contains(effort)),
    )
}

/// What the next turn of a topic runs with. No model or effort is the
/// harness's own default, unless `unread` says that it could not be read.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct NextModel {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The turns left of a temporary model.
    pub temporary: Option<i64>,
    pub unread: Option<String>,
}

/// The next turn of a topic of this worker, read with nothing running: what
/// [`turn_selection`] would send, else what the worker's own profile says.
pub(crate) fn next_turn_on(
    conn: &rusqlite::Connection,
    engine: ForegroundEngine,
    config: &ForegroundConfig,
    session: i64,
) -> Result<NextModel> {
    let (runtime, read) = execution_status::worker_runtime(engine, config);
    let own = runtime.for_topic(Some(session));
    let mut next = NextModel::default();
    if per_turn_efforts(engine, config).is_some() {
        let launch = crate::store::model_activation::launch_on(conn, session)?;
        let (model, effort) = sent(&launch);
        next.model = model.map(str::to_owned);
        next.effort = effort.map(str::to_owned);
        next.temporary = launch
            .activation
            .as_ref()
            .map(|a| a.remaining)
            .filter(|left| *left > 0);
    }
    for (field, value) in [("model", &mut next.model), ("effort", &mut next.effort)] {
        if value.is_some() {
            continue;
        }
        *value = own[field].as_str().map(str::to_owned);
        let why = match &read {
            _ if value.is_some() => continue,
            Some((_, _, profile)) if profile[field].is_null() => continue,
            Some(_) => format!("the {field} in the profile of its worker is no name"),
            None => "the profile of its worker cannot be read".to_owned(),
        };
        next.unread = Some(why);
    }
    Ok(next)
}

/// The selection the Gateway sends with the next turn, as `{model?, effort?}`.
pub(crate) fn turn_selection(
    shared: &AppShared,
    engine: ForegroundEngine,
    config: &ForegroundConfig,
    session: i64,
) -> Result<(
    Option<Value>,
    Option<crate::store::model_activation::ModelLaunch>,
)> {
    if per_turn_efforts(engine, config).is_none() {
        return Ok((None, None));
    }
    let launch = shared.store.claude_model_launch(session)?;
    let (model, effort) = sent(&launch);
    let mut selection = serde_json::Map::new();
    if let Some(model) = model {
        selection.insert("model".into(), json!(model));
    }
    if let Some(effort) = effort {
        selection.insert("effort".into(), json!(effort));
    }
    Ok((
        (!selection.is_empty()).then_some(Value::Object(selection)),
        Some(launch),
    ))
}

pub(super) struct NextTurn {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub model_selected: bool,
    pub effort_selected: bool,
    pub temporary_remaining: Option<i64>,
}

/// The model and effort the next turn of this topic runs with.
pub(super) async fn next_turn(
    shared: &AppShared,
    key: SessionKey,
    session_id: i64,
    engine: ForegroundEngine,
) -> Result<NextTurn> {
    let interaction = shared.config.interaction.as_ref();
    let defaults = match interaction {
        Some(config) => execution_status::portable_runtime(shared, config, engine)
            .await
            .for_topic(Some(session_id)),
        None => Value::Null,
    };
    let (model, effort, temporary_remaining) = if engine == ForegroundEngine::Claude {
        let launch = shared.store.claude_model_launch(session_id)?;
        let active = launch.activation.filter(|a| a.remaining > 0);
        let remaining = active.as_ref().map(|a| a.remaining);
        (
            active.map(|a| a.model).or(launch.standing_model),
            launch.effort,
            remaining,
        )
    } else {
        let (model, effort) = shared.store.harness_selection(key, engine.name())?;
        (model, effort, None)
    };
    Ok(NextTurn {
        model_selected: model.is_some(),
        effort_selected: effort.is_some(),
        temporary_remaining,
        model: model.or_else(|| defaults["model"].as_str().map(str::to_owned)),
        effort: effort.or_else(|| defaults["effort"].as_str().map(str::to_owned)),
    })
}

pub(super) fn describe(next: &NextTurn) -> String {
    let source = |selected| {
        if selected {
            "selected"
        } else {
            "harness default"
        }
    };
    let remaining = next.temporary_remaining
        .map(|n| format!(" Fable has {n} turns left. Use /model return to return early or /model keep to keep Fable."))
        .unwrap_or_default();
    format!(
        "Next turn: model `{}` ({}) · effort `{}` ({}).{remaining}",
        next.model.as_deref().unwrap_or("unknown"),
        source(next.model_selected),
        next.effort.as_deref().unwrap_or("unknown"),
        source(next.effort_selected),
    )
}

fn is_fable(value: &str) -> bool {
    value.eq_ignore_ascii_case("fable") || value.starts_with("claude-fable-")
}

fn harness_label(engine: ForegroundEngine) -> &'static str {
    match engine {
        ForegroundEngine::Claude => "Claude Code",
        ForegroundEngine::Antigravity => "Antigravity",
        ForegroundEngine::Goose => "Goose",
        ForegroundEngine::Muse => "Muse Code",
        ForegroundEngine::Qwen => "Qwen Code",
        ForegroundEngine::MiniMax => "MiniMax Code",
    }
}

fn unavailable(engine: ForegroundEngine) -> String {
    format!(
        "Model and effort can't be chosen per turn in {} topics yet, so nothing was changed. This topic keeps its configured model.",
        harness_label(engine)
    )
}

/// One catalog row: the accepted names (alias first) and the efforts it lists.
type ModelRow = (Vec<String>, Vec<String>);
fn fable_versions(names: &[String]) -> impl DoubleEndedIterator<Item = &str> {
    names
        .iter()
        .map(String::as_str)
        .filter(|name| name.starts_with("claude-fable-"))
}

fn fable_model<'a>(catalog: &'a [ModelRow], requested: &str) -> Option<&'a str> {
    if !requested.eq_ignore_ascii_case("fable") {
        return catalog
            .iter()
            .flat_map(|(names, _)| fable_versions(names))
            .find(|id| *id == requested);
    }
    if let Some(id) = catalog
        .iter()
        .filter(|(names, _)| names.first().is_some_and(|name| name == "fable"))
        .find_map(|(names, _)| fable_versions(names).next_back())
    {
        return Some(id);
    }
    // One catalog row advertises a selectable label and its resolved ID.
    // Treat these as one model, including context variants such as [1m].
    let mut candidates = catalog
        .iter()
        .filter_map(|(names, _)| fable_versions(names).next_back());
    let first = candidates.next()?;
    candidates.all(|id| id == first).then_some(first)
}

/// Expiry, worker command and rows of the last catalog read.
type CatalogCache = (std::time::Instant, Vec<String>, Vec<ModelRow>);

/// Models offered by the harness worker, from its own catalog (cached).
async fn claude_models(command: &[String]) -> Vec<ModelRow> {
    static CACHE: tokio::sync::Mutex<Option<CatalogCache>> = tokio::sync::Mutex::const_new(None);
    let mut cache = CACHE.lock().await;
    if let Some((until, cached_for, models)) = cache.as_ref()
        && *until > std::time::Instant::now()
        && cached_for == command
    {
        return models.clone();
    }
    let Some(index) = command
        .windows(2)
        .position(|args| args[0] == "--profile" && std::path::Path::new(&args[1]).is_absolute())
    else {
        return Vec::new();
    };
    let mut invocation = command[..index + 2].to_vec();
    invocation[index] = "--observe-models".into();
    let mut child = tokio::process::Command::new(&invocation[0]);
    child
        .args(&invocation[1..])
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let models: Vec<ModelRow> =
        match tokio::time::timeout(std::time::Duration::from_secs(12), child.output()).await {
            Ok(Ok(output)) if output.status.success() && output.stdout.len() <= 16 * 1024 => {
                serde_json::from_slice::<Vec<Value>>(&output.stdout)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|row| {
                        let value = row["value"].as_str().filter(|v| valid_model_label(v))?;
                        let efforts = row["efforts"]
                            .as_array()
                            .map(|levels| {
                                levels
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .filter(|level| CLAUDE_EFFORTS.contains(level))
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut names = vec![value.to_owned()];
                        if let Some(resolved) = row["resolved"]
                            .as_str()
                            .filter(|v| valid_model_label(v) && *v != value)
                        {
                            names.push(resolved.to_owned());
                        }
                        Some((names, efforts))
                    })
                    .take(32)
                    .collect()
            }
            _ => Vec::new(),
        };
    let ttl = if models.is_empty() { 30 } else { 600 };
    *cache = Some((
        std::time::Instant::now() + std::time::Duration::from_secs(ttl),
        command.to_vec(),
        models.clone(),
    ));
    models
}

impl App {
    pub(super) async fn portable_model_command(
        &self,
        message: &Message,
        key: SessionKey,
        user_id: i64,
        engine: ForegroundEngine,
        config: &ForegroundConfig,
        model: Option<String>,
    ) -> Result<()> {
        let session = self.ensure_session(key, user_id)?;
        let (chat, thread) = (message.chat.id, message.message_thread_id);
        if per_turn_efforts(engine, config).is_none() {
            return self.send_status(chat, thread, &unavailable(engine)).await;
        }
        let catalog = if matches!(model.as_deref().map(str::trim), Some("return" | "keep")) {
            Vec::new()
        } else {
            claude_models(&config.worker_command).await
        };
        let reply = match model.as_deref().map(str::trim) {
            Some("return" | "keep") => {
                let keep = model.as_deref().is_some_and(|v| v.trim() == "keep");
                if !self
                    .shared
                    .store
                    .end_claude_model_activation(session.id, keep)?
                {
                    "There is no temporary Fable activation to change.".to_owned()
                } else if keep {
                    "Automatic return cancelled. Fable stays selected for this topic.".to_owned()
                } else {
                    "The next turn uses the previous profile.".to_owned()
                }
            }
            Some(value) if value.split_whitespace().next().is_some_and(is_fable) => {
                let mut words = value.split_whitespace();
                let requested = words.next().expect("Fable selector");
                let count = words.next().and_then(|v| v.parse::<i64>().ok());
                if let Some(count) = count.filter(|n| *n > 0 && words.next().is_none()) {
                    if let Some(selected) = fable_model(&catalog, requested) {
                        self.shared
                            .store
                            .activate_claude_model(session.id, selected, count)?;
                        describe(&next_turn(&self.shared, key, session.id, engine).await?)
                    } else {
                        "This Claude account did not report the requested Fable model.".to_owned()
                    }
                } else {
                    "Use /model fable <turns> with a positive turn count.".to_owned()
                }
            }
            None => {
                let next = next_turn(&self.shared, key, session.id, engine).await?;
                let mut text = describe(&next);
                if catalog.is_empty() {
                    text.push_str("\n\nUse `/model <id>` with a Claude model id or alias, or `/model default`.");
                } else {
                    text.push_str("\n\nAvailable models. For Fable, use /model fable <turns>.");
                    for (names, _) in &catalog {
                        text.push_str(&format!("\n• `{}`", names[0]));
                        if let Some(resolved) = names.get(1) {
                            text.push_str(&format!(" → `{resolved}`"));
                        }
                    }
                }
                let commands = catalog
                    .iter()
                    .filter(|(names, _)| !names.iter().any(|name| is_fable(name)))
                    .map(|(names, _)| format!("/model {}", names[0]))
                    .collect::<Vec<_>>();
                let mut rows: Vec<Vec<String>> = commands.chunks(2).map(<[_]>::to_vec).collect();
                rows.push(vec!["/model default".into()]);
                return self
                    .send_command_help(
                        chat,
                        thread,
                        &CommandHelp {
                            text,
                            quick_commands: rows,
                        },
                    )
                    .await;
            }
            Some(value) if value == "-" || value.eq_ignore_ascii_case("default") => {
                self.shared
                    .store
                    .clear_harness_selection(key, engine.name(), true)?;
                let next = next_turn(&self.shared, key, session.id, engine).await?;
                format!(
                    "Model reset to the {} default.\n{}",
                    harness_label(engine),
                    describe(&next)
                )
            }
            Some(value)
                if catalog.iter().any(|(names, _)| {
                    names.iter().any(|n| n == value) && names.iter().any(|n| is_fable(n))
                }) =>
            {
                "Use /model fable <turns> with a positive turn count.".to_owned()
            }
            Some(value) if !valid_model_label(value) => {
                "That isn't a valid model id. Nothing was changed.".to_owned()
            }
            Some(value)
                if !catalog.is_empty()
                    && !catalog
                        .iter()
                        .any(|(names, _)| names.iter().any(|n| n == value)) =>
            {
                format!(
                    "`{value}` isn't in this harness's model list. Nothing was changed. Send /model to see the list."
                )
            }
            Some(value) => {
                self.shared
                    .store
                    .set_harness_selection(key, engine.name(), Some(value), None)?;
                let next = next_turn(&self.shared, key, session.id, engine).await?;
                let warning = next
                    .effort
                    .as_deref()
                    .zip(catalog.iter().find(|(names, _)| names.iter().any(|n| n == value)))
                    .filter(|(effort, (_, levels))| !levels.is_empty() && !levels.iter().any(|l| l == effort))
                    .map(|(effort, _)| format!("\n`{value}` doesn't list effort `{effort}`; choose another with /effort."))
                    .unwrap_or_default();
                format!(
                    "Model set for the next turns of this topic, in the same conversation.\n{}{warning}",
                    describe(&next)
                )
            }
        };
        self.send_status(chat, thread, &reply).await
    }

    pub(super) async fn portable_effort_command(
        &self,
        message: &Message,
        key: SessionKey,
        user_id: i64,
        engine: ForegroundEngine,
        config: &ForegroundConfig,
        level: Option<String>,
    ) -> Result<()> {
        let session = self.ensure_session(key, user_id)?;
        let (chat, thread) = (message.chat.id, message.message_thread_id);
        let Some(efforts) = per_turn_efforts(engine, config) else {
            return self.send_status(chat, thread, &unavailable(engine)).await;
        };
        let reply = match level.as_deref().map(str::trim) {
            None => {
                let next = next_turn(&self.shared, key, session.id, engine).await?;
                let mut rows: Vec<Vec<String>> = efforts
                    .chunks(3)
                    .map(|row| row.iter().map(|level| format!("/effort {level}")).collect())
                    .collect();
                rows.push(vec!["/effort default".into()]);
                return self
                    .send_command_help(
                        chat,
                        thread,
                        &CommandHelp {
                            text: format!("{}\n\nChoose an effort:", describe(&next)),
                            quick_commands: rows,
                        },
                    )
                    .await;
            }
            Some(value) if is_clear_value(value) || value.eq_ignore_ascii_case("default") => {
                self.shared
                    .store
                    .clear_harness_selection(key, engine.name(), false)?;
                let next = next_turn(&self.shared, key, session.id, engine).await?;
                format!(
                    "Effort reset to the {} default.\n{}",
                    harness_label(engine),
                    describe(&next)
                )
            }
            Some(value) => match harness_effort(value, efforts) {
                None => format!(
                    "{} accepts effort {}. Nothing was changed.",
                    harness_label(engine),
                    efforts.join(", ")
                ),
                Some(effort) => {
                    self.shared.store.set_harness_selection(
                        key,
                        engine.name(),
                        None,
                        Some(&effort),
                    )?;
                    let next = next_turn(&self.shared, key, session.id, engine).await?;
                    format!(
                        "Effort set for the next turns of this topic, in the same conversation.\n{}",
                        describe(&next)
                    )
                }
            },
        };
        self.send_status(chat, thread, &reply).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No model is one thing, and a profile that does not say it another.
    #[test]
    fn the_next_model_tells_a_default_from_a_profile_that_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("worker.json");
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let worker = |named: bool| -> ForegroundConfig {
            let mut command = vec!["/bin/true".to_owned()];
            if named {
                command.extend(["--profile".to_owned(), profile.display().to_string()]);
            }
            serde_json::from_value(json!({"transport":{"command":["/bin/true"],
                "source":{"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                    "embodiment_id":"fixture-receiver"},"timeout_seconds":5},
                "worker_command":command,"interaction_direct":true}))
            .unwrap()
        };
        let next =
            |named| next_turn_on(&conn, ForegroundEngine::Claude, &worker(named), 1).unwrap();
        assert!(next(true).unread.is_some(), "it is not there");
        assert!(next(false).unread.is_some(), "it names none");
        for (text, model, unread) in [
            ("{", None, true),
            (r#"{"effort":"low"}"#, None, false),
            (r#"{"model":"opus","effort":"low"}"#, Some("opus"), false),
            (r#"{"model":7,"effort":"low"}"#, None, true),
        ] {
            std::fs::write(&profile, text).unwrap();
            let read = next(true);
            assert_eq!(read.model.as_deref(), model, "{text}");
            assert_eq!(read.unread.is_some(), unread, "{text}");
        }
    }

    #[test]
    fn fable_alias_resolves_one_catalog_row_with_a_context_variant() {
        let row = (
            vec!["claude-fable-5-2[1m]".into(), "claude-fable-5-2".into()],
            vec![],
        );
        let catalog = [row.clone()];
        assert_eq!(fable_model(&catalog, "fable"), Some("claude-fable-5-2"));
        assert_eq!(
            fable_model(&catalog, "claude-fable-5-2[1m]"),
            Some("claude-fable-5-2[1m]")
        );
        let ambiguous = [row, (vec!["claude-fable-5-3".into()], vec![])];
        assert_eq!(fable_model(&ambiguous, "fable"), None);
    }

    #[test]
    fn model_labels_accept_ids_and_aliases_only() {
        for ok in ["claude-fable-5-2", "opus", "sonnet[1m]", "claude-opus-5-5"] {
            assert!(valid_model_label(ok), "{ok}");
        }
        for bad in ["", "a b", "x;rm", &"m".repeat(161), "model\n"] {
            assert!(!valid_model_label(bad), "{bad}");
        }
    }

    fn worker(arguments: &[&str]) -> ForegroundConfig {
        serde_json::from_value(json!({
            "transport":{"command":["/bin/true"],"source":{"kind":"body",
                "being_ref":format!("dm:being:v1:{}", "A".repeat(43)),"embodiment_id":"fixture"},
                "timeout_seconds":5},
            "worker_command": arguments,
        }))
        .unwrap()
    }

    #[test]
    fn only_a_claude_worker_declaring_selection_receives_one() {
        let declared = worker(&[
            "/usr/bin/node",
            "w.mjs",
            "--profile",
            "/p.json",
            "--topic-models-v1",
            SESSION_SELECTION_FLAG,
        ]);
        let legacy = worker(&[
            "/usr/bin/node",
            "w.mjs",
            "--profile",
            "/p.json",
            "--topic-models-v1",
        ]);
        assert_eq!(
            per_turn_efforts(ForegroundEngine::Claude, &declared),
            Some(&CLAUDE_EFFORTS[..])
        );
        assert_eq!(per_turn_efforts(ForegroundEngine::Claude, &legacy), None);
        for engine in [
            ForegroundEngine::Goose,
            ForegroundEngine::Muse,
            ForegroundEngine::Qwen,
            ForegroundEngine::MiniMax,
            ForegroundEngine::Antigravity,
        ] {
            assert_eq!(per_turn_efforts(engine, &declared), None);
            assert!(unavailable(engine).contains("nothing was changed"));
        }
    }

    #[test]
    fn think_vocabulary_maps_onto_claude_levels() {
        assert_eq!(
            harness_effort("high", &CLAUDE_EFFORTS).as_deref(),
            Some("high")
        );
        assert_eq!(
            harness_effort("HIGH ", &CLAUDE_EFFORTS).as_deref(),
            Some("high")
        );
        assert_eq!(
            harness_effort("minimal", &CLAUDE_EFFORTS).as_deref(),
            Some("low")
        );
        assert_eq!(
            harness_effort("maximum", &CLAUDE_EFFORTS).as_deref(),
            Some("max")
        );
        assert_eq!(
            harness_effort("xhigh", &CLAUDE_EFFORTS).as_deref(),
            Some("xhigh")
        );
        assert_eq!(harness_effort("ultra", &CLAUDE_EFFORTS), None);
    }
}
