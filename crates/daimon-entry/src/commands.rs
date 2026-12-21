//! The conversation's Telegram commands on the production entry (#1825),
//! as the old engine recognized them (`x_control`): each is applied once,
//! under its journal item, and answered at the conversation's home,
//! replying to the command.
//!
//! - `/goal` shows the goal; `/goal OBJECTIVE` sets it, `/goal clear` (or
//!   stop, off, reset, none, cancel) clears it, `/goal pause` and
//!   `/goal resume` pause and resume it: the person's own decision, the
//!   operations a session's `goal_set`/`goal_clear` controller calls make,
//!   attributed to the person.
//! - `/status`: harness, model, effort, seat, running state, goal, session.
//! - `/model [NAME|default]` and `/effort [LEVEL|default]`: shown, or chosen
//!   for the next turns (settings.rs): the worker restarts at rest with it,
//!   in the same native session. The adapter checks the choice together with
//!   the configured options first (`--check-config`), and one it would refuse
//!   is refused, the earlier settings kept; a choice is refused too while
//!   background work of the harness may still run or report, which a restart
//!   would cut (#1846). The restart is arranged with the choice, in the same
//!   call: no later message runs on the worker it replaces.
//! - `/rename NAME`: the topic is renamed through `editForumTopic`, by the
//!   Telegram writer (telegram.rs), which tells the person how it went. One
//!   rename at a time: another one asked before the first is settled is
//!   refused as busy (#1846).
//! - `/new`: the native session is renewed on the same harness (the
//!   operator's renewal, #1818, decided here by the person), at rest only:
//!   never beside a turn or background work of the harness.

use std::sync::Arc;

use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{Author, GoalStatus, ReturnAddress};
use daimon_core::{Core, CoreError};

use crate::settings::{Chosen, Rename, Settings};
use crate::{Config, adapter_state, check_choice};

/// One command of the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    /// `/goal ARGS`.
    Goal(String),
    /// `/status`.
    Status,
    /// `/model ARGS`.
    Model(String),
    /// `/effort ARGS` (also `/think`).
    Effort(String),
    /// `/rename NAME`.
    Rename(String),
    /// `/new [WHY]`.
    New(String),
}

/// The command a recognized name and its arguments ask, if this entry offers it.
pub(crate) fn parse(name: &str, args: &str) -> Option<Command> {
    let args = args.trim().to_string();
    Some(match name {
        "/goal" => Command::Goal(args),
        "/status" if args.is_empty() => Command::Status,
        "/model" => Command::Model(args),
        "/effort" | "/think" => Command::Effort(args),
        "/rename" => Command::Rename(args),
        "/new" => Command::New(args),
        _ => return None,
    })
}

/// The longest goal objective a command sets (the old engine's bound).
const MAX_OBJECTIVE: usize = 4_000;
/// The longest topic name Telegram takes.
const MAX_NAME: usize = 128;
/// What resets a choice to the configured one.
const DEFAULTS: [&str; 2] = ["default", "reset"];

/// What the entry needs to apply a command.
pub(crate) struct Context<'a> {
    pub config: &'a Config,
    pub settings: &'a Arc<Settings>,
    pub author: Author,
    pub key: String,
    pub address: ReturnAddress,
}

/// Applies a command; its answer is the person's notice. A store or I/O
/// failure is returned (the item is applied again); any other refusal is
/// told to the person.
pub(crate) fn apply(
    core: &mut Core,
    now: Timestamp,
    cx: &Context<'_>,
    command: &Command,
) -> Result<(), CoreError> {
    let conv = ConversationId::new(&cx.config.conversation.id);
    let told = match command {
        Command::Goal(args) => goal(core, now, &conv, args, cx.author.clone()),
        Command::Status => Ok(status(core, cx.config, &cx.settings.get())),
        Command::Model(args) => choose(core, now, &conv, cx, "model", args),
        Command::Effort(args) => choose(core, now, &conv, cx, "effort", args),
        // The writer tells the person how it went.
        Command::Rename(name) => match rename(cx, name) {
            Ok(None) => return Ok(()),
            Ok(Some(busy)) => Ok(busy),
            Err(e) => Err(e),
        },
        Command::New(why) => {
            let reason = if why.is_empty() {
                "the person asked for a new session (/new)".to_string()
            } else {
                format!("the person asked for a new session (/new): {why}")
            };
            // The core tells the person itself once it is renewed.
            match core.renew_session(now, &conv, cx.author.clone(), reason, None) {
                Ok(_) => return Ok(()),
                Err(CoreError::Busy(_)) => Ok(
                    "No new session was opened: a turn is running, or its harness still owes an answer to a message. Wait for it, or /stop it, and send /new again."
                        .into(),
                ),
                Err(CoreError::BackgroundWork(_, work)) => Ok(format!(
                    "No new session was opened: {work}. The session is not replaced while that may still run or report; send /new again once it has ended."
                )),
                Err(e) => Err(e),
            }
        }
    };
    let text = match told {
        Ok(text) => text,
        Err(e @ (CoreError::Store(_) | CoreError::Io(_))) => return Err(e),
        Err(CoreError::BackgroundWork(_, work)) => format!(
            "Nothing was changed: {work}. Its worker is not replaced while that may still run or report; ask again once it has ended."
        ),
        Err(e) => format!("Nothing was changed: {e}"),
    };
    core.notify(now, cx.address.clone(), text)
}

fn goal(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    args: &str,
    by: Author,
) -> Result<String, CoreError> {
    match args.to_lowercase().as_str() {
        "" => Ok(goal_text(core, conv)),
        "clear" | "stop" | "off" | "reset" | "none" | "cancel" => core
            .clear_goal(now, conv, by)
            .map(|_| "Goal cleared.".into()),
        "pause" => core
            .pause_goal(now, conv, &by)
            .map(|()| format!("Goal paused. {}", goal_text(core, conv))),
        "resume" if !has_goal(core, conv) => {
            Ok("No goal to resume: set one with /goal OBJECTIVE.".into())
        }
        "resume" => core
            .resume_goal(now, conv, by)
            .map(|()| format!("Goal resumed. {}", goal_text(core, conv))),
        _ if args.chars().count() > MAX_OBJECTIVE => Err(CoreError::Rejected(format!(
            "a goal's objective is at most {MAX_OBJECTIVE} characters"
        ))),
        _ => core.set_goal(now, conv, args.to_string(), by).map(|_| {
            // The new engine starts on a goal with the next turn, not by itself.
            if idle(core, conv) {
                format!(
                    "Goal set: {args}\nWork on it starts with your next message (or /goal resume)."
                )
            } else {
                format!("Goal set: {args}")
            }
        }),
    }
}

/// The conversation has a goal that is not complete.
fn has_goal(core: &Core, conv: &ConversationId) -> bool {
    core.observe()
        .goals
        .iter()
        .any(|g| &g.conversation == conv && g.status != GoalStatus::Complete)
}

/// Nothing of the conversation runs or waits to run.
fn idle(core: &Core, conv: &ConversationId) -> bool {
    let obs = core.observe();
    let live = obs.turns.iter().any(|t| {
        &t.conversation == conv
            && matches!(t.state.as_str(), "preparing" | "running" | "recovering")
    });
    let queued = obs
        .originals
        .iter()
        .any(|o| &o.conversation == conv && o.phase.name() == "queued");
    !live && !queued
}

/// The goal, in a line.
fn goal_text(core: &Core, conv: &ConversationId) -> String {
    let obs = core.observe();
    match obs.goals.iter().find(|g| &g.conversation == conv) {
        Some(g) if g.status != GoalStatus::Complete => {
            let status = match g.status {
                GoalStatus::Paused => "paused",
                _ if g.braked.is_some() => "held by the loop brake",
                _ if g.waiting.is_some() => "waiting",
                _ => "active",
            };
            format!("Goal ({status}): {}", g.objective)
        }
        _ => "No goal.".into(),
    }
}

/// The state of the conversation, for the person.
pub(crate) fn status(core: &Core, config: &Config, chosen: &Chosen) -> String {
    let obs = core.observe();
    let id = &config.conversation.id;
    let conv = obs.conversations.iter().find(|c| c.id.as_str() == id);
    let live = obs.turns.iter().filter(|t| {
        t.conversation.as_str() == id
            && matches!(t.state.as_str(), "preparing" | "running" | "recovering")
    });
    let live: Vec<_> = live.collect();
    let queued = obs
        .originals
        .iter()
        .filter(|o| o.conversation.as_str() == id && o.phase.name() == "queued")
        .count();
    let state = match conv {
        Some(c) if c.stop_state.as_deref() == Some("stopping") => "stopping".to_string(),
        Some(c) if c.stopped => "stopped (/resume to go on)".to_string(),
        _ if live.iter().any(|t| t.continuation) => "working on its goal".to_string(),
        _ if !live.is_empty() => "running a turn".to_string(),
        Some(c) if c.loop_paused.is_some() => format!(
            "paused by the loop brake: {}",
            c.loop_paused.as_ref().map_or("", |p| p.reason.as_str())
        ),
        _ => "at rest".to_string(),
    };
    let chosen_or = |value: &Option<String>, key: &str| match value {
        Some(v) => format!("{v} (chosen)"),
        None => config
            .adapter
            .option(key)
            .map_or_else(|| "the harness's default".to_string(), str::to_string),
    };
    let name = chosen.name.as_deref().unwrap_or(&config.conversation.name);
    let mut lines = vec![
        format!("Status of {name} (new engine)"),
        format!(
            "Harness: {}",
            conv.and_then(|c| c.harness.as_deref())
                .unwrap_or(&config.conversation.harness)
        ),
        format!("Model: {}", chosen_or(&chosen.model, "model")),
        format!("Effort: {}", chosen_or(&chosen.effort, "effort")),
        format!("Seat: {}", seat(config)),
        format!("State: {state}"),
    ];
    if queued > 0 {
        lines.push(format!("Messages waiting: {queued}"));
    }
    if chosen.restart {
        lines.push("The next turn starts with the model and effort chosen.".into());
    }
    if let Some(r) = &chosen.rename {
        lines.push(format!("Rename to \"{}\": not settled yet", r.name));
    }
    if let Some(work) = core.background_work(&ConversationId::new(id)) {
        lines.push(format!("Background: {work}"));
    }
    lines.push(goal_text(core, &ConversationId::new(id)));
    if let Some(c) = conv {
        lines.push(format!(
            "Session: {} (revision {}, {})",
            c.session.as_ref().map_or("none", |s| s.as_str()),
            c.revision,
            c.session_state
        ));
    }
    lines.join("\n")
}

/// The seat the adapter reports it runs on (`seat.json` in its state), if
/// it has one.
fn seat(config: &Config) -> String {
    std::fs::read(adapter_state(config).join("seat.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["slot"].as_str().map(str::to_string))
        .unwrap_or_else(|| "none reported by the adapter".into())
}

/// Shows, sets or resets the model or the effort. A new value is checked
/// by the adapter with the rest of the configuration, and refused while
/// background work of the harness may still run or report; once kept, the
/// worker's restart at rest is arranged at once.
fn choose(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    cx: &Context<'_>,
    what: &str,
    args: &str,
) -> Result<String, CoreError> {
    let chosen = cx.settings.get();
    let current = if what == "model" {
        &chosen.model
    } else {
        &chosen.effort
    };
    let lower = args.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    // `/model reset all` (or `/effort reset all`): both configured ones
    // again, together, never refused: the way out of any choice.
    let both = matches!(words.as_slice(), [d, "all"] if DEFAULTS.contains(d));
    let value = if args.is_empty() {
        let shown = current
            .clone()
            .or_else(|| cx.config.adapter.option(what).map(str::to_string));
        return Ok(match shown {
            Some(v) => format!("The {what} is {v}."),
            None => format!("The {what} is the harness's default."),
        });
    } else if both || DEFAULTS.contains(&lower.as_str()) {
        None
    } else {
        let value = if what == "effort" {
            lower.clone()
        } else {
            args.to_string()
        };
        let plain = value.len() <= 80
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._:-[]/".contains(c));
        if !plain {
            return Err(CoreError::Rejected(format!(
                "the {what} is one word of letters, digits and . _ : - [ ] /"
            )));
        }
        Some(value)
    };
    let mut next = chosen.clone();
    if both {
        next.model = None;
        next.effort = None;
    } else if what == "model" {
        next.model.clone_from(&value);
    } else {
        next.effort.clone_from(&value);
    }
    let told = match &value {
        _ if both => {
            "The model and the effort are the configured ones again from the next turn.".to_string()
        }
        Some(v) => format!("The {what} is now {v}: the next turn runs with it."),
        None => format!("The {what} is the configured one again from the next turn."),
    };
    if (next.model.clone(), next.effort.clone()) == (chosen.model.clone(), chosen.effort.clone()) {
        // Kept before, and perhaps not arranged (a commit that failed after
        // the settings were written, #1846 r2): arranged now, again.
        if chosen.restart {
            core.restart_worker_at_rest(now, conv)?;
        }
        return Ok(told);
    }
    if let Some(work) = core.background_work(conv) {
        return Err(CoreError::BackgroundWork(conv.clone(), work));
    }
    // What the next worker would get, model and effort together, configured
    // ones included, is checked by the adapter (a partial reset too); both
    // configured ones together are always taken back.
    if !both {
        let harness = core
            .observe()
            .conversations
            .into_iter()
            .find(|c| &c.id == conv)
            .and_then(|c| c.harness)
            .unwrap_or_else(|| cx.config.conversation.harness.clone());
        check_choice(cx.config, &harness, &next).map_err(|why| {
            let way = if value.is_none() {
                format!(
                    "; the configured {what} does not go with the {} chosen: send /{what} reset all to take both configured ones back",
                    if what == "model" { "effort" } else { "model" }
                )
            } else {
                String::new()
            };
            CoreError::Rejected(format!("{why}{way}"))
        })?;
    }
    // The restart intent is kept until the ingress has arranged it in a
    // committed call (`restart_for_settings`): a commit of this item that
    // fails loses neither the choice nor its restart.
    cx.settings
        .update(|c| {
            c.model = next.model;
            c.effort = next.effort;
            c.restart = true;
        })
        .map_err(io)?;
    // Arranged now, before any later item is applied (#1846).
    let waits = core.restart_worker_at_rest(now, conv)?;
    Ok(match waits {
        Some(w) => format!("{told} Its worker restarts with it once nothing else runs ({w})."),
        None => told,
    })
}

/// A settings file that could not be written: the item is applied again.
fn io(e: String) -> CoreError {
    CoreError::Io(std::io::Error::other(e))
}

/// Asks the Telegram writer to rename the topic. `Some` answer: another
/// rename is not settled yet, and this one is refused as busy (#1846).
fn rename(cx: &Context<'_>, name: &str) -> Result<Option<String>, CoreError> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(CoreError::Rejected(format!(
            "/rename takes the new name, of 1 to {MAX_NAME} characters"
        )));
    }
    let key = cx.key.clone();
    let mut busy = None;
    cx.settings
        .update(|c| {
            if c.renamed.as_deref() == Some(key.as_str()) {
                return;
            }
            match &c.rename {
                Some(r) if r.key == key => {}
                Some(r) => busy = Some(r.name.clone()),
                None => {
                    c.rename = Some(Rename::new(
                        key,
                        name.to_string(),
                        cx.address.message.clone(),
                    ));
                }
            }
        })
        .map_err(io)?;
    Ok(busy.map(|other| {
        format!(
            "Nothing was changed: the topic is still being renamed to \"{other}\". Send /rename again once that is answered."
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offered_commands_are_parsed_and_others_are_not() {
        assert_eq!(
            parse("/goal", " ship it "),
            Some(Command::Goal("ship it".into()))
        );
        assert_eq!(parse("/status", ""), Some(Command::Status));
        assert_eq!(parse("/status", "now"), None);
        assert_eq!(
            parse("/think", "high"),
            Some(Command::Effort("high".into()))
        );
        assert_eq!(parse("/new", ""), Some(Command::New(String::new())));
        assert_eq!(parse("/fork", "x"), None);
    }

    /// The second review of #1846, finding 3: a model chosen in an item whose
    /// commit fails keeps its restart intent. The settings are written
    /// before the commit, the arrangement of the restart is rolled back with
    /// it, and only a committed call (`restart_for_settings`) clears the
    /// intent; the item applied again arranges the restart again.
    #[test]
    fn a_failed_commit_keeps_the_restart_intent_of_a_choice() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let config: Config = serde_json::from_value(serde_json::json!({
            "dir": dir.path(), "adapter": {"program": "true", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": dir.path().join("f"), "telegram": "http://127.0.0.1:1/bot",
            "status": "127.0.0.1:0", "ready_file": dir.path().join("r"),
            "human": "100", "being": "b", "embodiment": "e"
        }))
        .unwrap_or_else(|e| panic!("{e}"));
        let mut core = Core::open(
            daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}")),
            crate::core_config(&config),
            Timestamp(1_000),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let conv = ConversationId::new("100:8");
        core.create_conversation(
            Timestamp(1_001),
            daimon_core::engine::NewConversation {
                id: conv.clone(),
                owner: crate::LOCAL.into(),
                participants: vec![daimon_core::ids::HumanId::new("100")],
                workspace: dir.path().display().to_string(),
                embodiment: daimon_core::model::Embodiment {
                    being: "b".into(),
                    embodiment: "e".into(),
                },
                arbiter: false,
            },
        )
        .unwrap_or_else(|e| panic!("{e}"));
        core.select_harness(
            Timestamp(1_002),
            &conv,
            daimon_core::ids::HarnessName::new("h"),
            crate::human(&config),
            None,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let _ = core.take_effects();
        let settings = Arc::new(Settings::open(dir.path()).unwrap_or_else(|e| panic!("{e}")));
        let cx = Context {
            config: &config,
            settings: &settings,
            author: crate::human(&config),
            key: "journal:7".into(),
            address: ReturnAddress {
                surface: daimon_core::model::Surface::Telegram,
                conversation: "100:8".into(),
                message: None,
            },
        };
        let model = Command::Model("m-large".into());

        core.inject_commit_failures(1);
        let failed = core.apply_once(Timestamp(1_003), "journal:7", |c, n| {
            apply(c, n, &cx, &model)
        });
        assert!(failed.is_err(), "the injected commit failure is returned");
        let kept = settings.get();
        assert_eq!(kept.model.as_deref(), Some("m-large"));
        assert!(kept.restart, "a failed commit lost the restart intent");

        // Applied again: the value is unchanged, the restart is arranged
        // again in a committed call, and the intent is still owed until the
        // ingress clears it after that commit.
        let again = core.apply_once(Timestamp(1_004), "journal:7", |c, n| {
            apply(c, n, &cx, &model)
        });
        assert!(matches!(again, Ok(Some(()))), "{again:?}");
        assert!(settings.get().restart);
    }
}
