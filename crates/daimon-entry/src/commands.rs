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
//!   in the same native session.
//! - `/rename NAME`: the topic is renamed through `editForumTopic`, by the
//!   Telegram writer (telegram.rs), which tells the person how it went.
//! - `/new`: the native session is renewed on the same harness (the
//!   operator's renewal, #1818, decided here by the person), at rest only.

use std::sync::Arc;

use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{Author, GoalStatus, ReturnAddress};
use daimon_core::{Core, CoreError};

use crate::settings::{Chosen, Rename, Settings};
use crate::{Config, adapter_state};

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
/// The levels of reasoning effort the harnesses take.
const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];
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
        Command::Model(args) => choose(cx, "model", args),
        Command::Effort(args) => choose(cx, "effort", args),
        // The writer tells the person how it went.
        Command::Rename(name) => match rename(cx, name) {
            Ok(()) => return Ok(()),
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
                    "No new session was opened: a turn is running. Wait for it, or /stop it, and send /new again."
                        .into(),
                ),
                Err(e) => Err(e),
            }
        }
    };
    let text = match told {
        Ok(text) => text,
        Err(e @ (CoreError::Store(_) | CoreError::Io(_))) => return Err(e),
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
        "resume" => core
            .resume_goal(now, conv, by)
            .map(|()| format!("Goal resumed. {}", goal_text(core, conv))),
        _ if args.chars().count() > MAX_OBJECTIVE => Err(CoreError::Rejected(format!(
            "a goal's objective is at most {MAX_OBJECTIVE} characters"
        ))),
        _ => core
            .set_goal(now, conv, args.to_string(), by)
            .map(|_| format!("Goal set: {args}")),
    }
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
    let mut lines = vec![
        format!("Status of {} (new engine)", config.conversation.name),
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

/// Shows, sets or resets the model or the effort.
fn choose(cx: &Context<'_>, what: &str, args: &str) -> Result<String, CoreError> {
    let chosen = cx.settings.get();
    let current = if what == "model" {
        &chosen.model
    } else {
        &chosen.effort
    };
    let value = if args.is_empty() {
        let shown = current
            .clone()
            .or_else(|| cx.config.adapter.option(what).map(str::to_string));
        return Ok(match shown {
            Some(v) => format!("The {what} is {v}."),
            None => format!("The {what} is the harness's default."),
        });
    } else if DEFAULTS.contains(&args.to_lowercase().as_str()) {
        None
    } else if what == "effort" {
        let level = args.to_lowercase();
        if !EFFORTS.contains(&level.as_str()) {
            return Err(CoreError::Rejected(format!(
                "the effort is one of {}",
                EFFORTS.join(", ")
            )));
        }
        Some(level)
    } else {
        let plain = args.len() <= 80
            && args
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._:-[]/".contains(c));
        if !plain {
            return Err(CoreError::Rejected(
                "a model name is one word of letters, digits and . _ : - [ ] /".into(),
            ));
        }
        Some(args.to_string())
    };
    let changed = *current != value;
    cx.settings
        .update(|c| {
            if what == "model" {
                c.model.clone_from(&value);
            } else {
                c.effort.clone_from(&value);
            }
            c.restart |= changed;
        })
        .map_err(io)?;
    Ok(match value {
        Some(v) => format!("The {what} is now {v}: the next turn runs with it."),
        None => format!("The {what} is the configured one again from the next turn."),
    })
}

/// A settings file that could not be written: the item is applied again.
fn io(e: String) -> CoreError {
    CoreError::Io(std::io::Error::other(e))
}

/// Asks the Telegram writer to rename the topic.
fn rename(cx: &Context<'_>, name: &str) -> Result<(), CoreError> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(CoreError::Rejected(format!(
            "/rename takes the new name, of 1 to {MAX_NAME} characters"
        )));
    }
    let key = cx.key.clone();
    cx.settings
        .update(|c| {
            let asked = c.renamed.as_deref() == Some(key.as_str())
                || c.rename.as_ref().is_some_and(|r| r.key == key);
            if !asked {
                c.rename = Some(Rename {
                    key,
                    name: name.to_string(),
                    message: cx.address.message.clone(),
                    posting: false,
                });
            }
        })
        .map_err(io)
        .map(|_| ())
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
}
