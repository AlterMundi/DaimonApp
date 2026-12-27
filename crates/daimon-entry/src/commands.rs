//! The person's `/model`, `/effort` (also `/think`) and `/rename`, from any
//! surface (the ingress' one command path checks who asks):
//!
//! - `/model [NAME|default]` and `/effort [LEVEL|default]`: shown, or chosen
//!   for the next turns of the harness the conversation is on (settings.rs):
//!   the worker restarts at rest with it, in the same native session. The
//!   adapter checks the choice together with the configured options first
//!   (`--check-config`), and one it would refuse is refused, the earlier
//!   settings kept (#1846). A model must be in the list the running harness
//!   gives; without one the answer says that nobody checked the name. The
//!   check runs on a thread of its own ([`Checks`]): a Stop never waits for it. The restart is arranged with the choice, in the
//!   same call, and never cuts background work of the harness: it waits for
//!   that, and the answer names it.
//! - `/rename NAME`: the topic is renamed through `editForumTopic`, by the
//!   Telegram writer (telegram.rs), which tells the person how it went, where
//!   they asked. One rename at a time: another one asked before the first is
//!   settled is refused as busy (#1846).
//! - `/icon EMOJI`, `/icon default`: the topic's icon, the same way. The emoji
//!   is one of those Telegram gives topics; `/icon` alone lists them.
//!
//! A name or an icon a person changes in Telegram's own interface comes as
//! `forum_topic_edited` ([`edited`]) and is taken as it is.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::ReturnAddress;
use daimon_core::{Core, CoreError};

use crate::settings::{Choice, Chosen, Icon, Rename, Settings};
use crate::{Config, EntryLauncher, Reports};

/// What a person chooses for the next turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choose {
    /// `/model`.
    Model,
    /// `/effort`, `/think`.
    Effort,
}

impl Choose {
    /// Its word, which is also the adapter's option.
    pub fn name(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Effort => "effort",
        }
    }

    fn of(self, choice: &mut Choice) -> &mut Option<String> {
        match self {
            Self::Model => &mut choice.model,
            Self::Effort => &mut choice.effort,
        }
    }
}

/// The longest topic name Telegram takes.
const MAX_NAME: usize = 128;
/// What resets a choice to the configured one.
const DEFAULTS: [&str; 2] = ["default", "reset"];

/// The harness the conversation is on now.
pub(crate) fn harness(core: &Core, config: &Config) -> String {
    let seen = core.observe().conversations;
    let id = config.conversation.id.as_str();
    seen.into_iter()
        .find(|c| c.id.as_str() == id)
        .and_then(|c| c.harness)
        .unwrap_or_else(|| config.conversation.harness.clone())
}

/// The most names of a harness's list that a refusal shows.
const NAMES: usize = 12;

/// How a choice was checked before it is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Checked {
    /// Nothing in it needs the adapter.
    Needless,
    /// A Stop came first: it is not made.
    Stopped,
    /// This choice, for this harness: whether the model is one of the
    /// harness's list (true too where no model was named), or why it is refused.
    Done(String, Choice, Result<bool, String>),
}

/// The check of a choice that runs now, for the journal item it is of.
#[derive(Default)]
pub(crate) struct Checks(Option<(u64, mpsc::Receiver<Checked>)>);

impl Checks {
    /// How the choice of this item was checked. `None`: not known yet, asked
    /// again on the next pass. `stop`: a Stop waits behind it.
    #[allow(clippy::too_many_arguments)]
    pub fn of(
        &mut self,
        seq: u64,
        harness: impl FnOnce() -> Option<String>,
        config: &Config,
        reports: &Arc<Reports>,
        settings: &Arc<Settings>,
        (what, args): (Choose, &str),
        stop: bool,
    ) -> Option<Checked> {
        let runs = self.0.as_ref().filter(|(of, _)| *of == seq);
        let got = if let Some((_, answer)) = runs {
            match answer.recv_timeout(Duration::from_millis(50)) {
                Err(mpsc::RecvTimeoutError::Timeout) if stop => Checked::Stopped,
                Err(mpsc::RecvTimeoutError::Timeout) => return None,
                Ok(got) => got,
                // The next pass checks it again.
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.0 = None;
                    return None;
                }
            }
        } else {
            let harness = harness()?;
            let kept = settings.get().of(&harness);
            let Ok(Plan::Set { next, value, both }) = plan(&kept, what, args) else {
                return Some(Checked::Needless);
            };
            if both || next == kept {
                return Some(Checked::Needless);
            }
            if stop {
                return Some(Checked::Stopped);
            }
            let named = value.filter(|_| what == Choose::Model);
            let launcher = EntryLauncher::of(config, settings);
            let (reports, (tx, rx)) = (reports.clone(), mpsc::channel());
            std::thread::spawn(move || {
                let done = launcher.and_then(|l| {
                    let model = l.check_choice(&harness, &next)?;
                    named.map_or(Ok(true), |name| {
                        let configured = l.configured(&harness, "model") == Some(name.as_str());
                        let list = reports.of(&harness, "models.json");
                        listed(&name, model.as_deref(), configured, list.as_ref())
                    })
                });
                let _ = tx.send(Checked::Done(harness, next, done));
            });
            self.0 = Some((seq, rx));
            return None;
        };
        self.0 = None;
        Some(got)
    }
}

/// Whether the harness's own list has the model `name` stands for (`model`:
/// what a family of the registry is now). `false`: there is no list.
fn listed(
    name: &str,
    model: Option<&str>,
    configured: bool,
    list: Option<&serde_json::Value>,
) -> Result<bool, String> {
    let list = list.and_then(|l| l["models"].as_array());
    let names: Vec<&str> = list
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str())
        .collect();
    if configured || names.contains(&model.unwrap_or(name)) {
        return Ok(true);
    }
    if names.is_empty() {
        return Ok(false);
    }
    let more = if names.len() > NAMES { ", ..." } else { "" };
    let shown = names[..names.len().min(NAMES)].join(", ");
    Err(format!(
        "{name} is not in the list of models of this harness ({shown}{more})"
    ))
}

/// What a `/model` or an `/effort` asks.
enum Plan {
    /// What it is now.
    Show,
    /// This choice; `both`: the two configured ones again.
    Set {
        next: Choice,
        value: Option<String>,
        both: bool,
    },
}

fn plan(kept: &Choice, kind: Choose, args: &str) -> Result<Plan, CoreError> {
    let what = kind.name();
    let lower = args.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    // `/model reset all` (or `/effort reset all`): both configured ones
    // again, together, never refused: the way out of any choice.
    let both = matches!(words.as_slice(), [d, "all"] if DEFAULTS.contains(d));
    if args.is_empty() {
        return Ok(Plan::Show);
    }
    let value = if both || DEFAULTS.contains(&lower.as_str()) {
        None
    } else {
        let value = if kind == Choose::Effort {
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
    let mut next = kept.clone();
    if both {
        next = Choice::default();
    } else {
        kind.of(&mut next).clone_from(&value);
    }
    Ok(Plan::Set { next, value, both })
}

/// Applies a `/model` or an `/effort` and answers it at `reply`. A store or
/// I/O failure is returned (the item is applied again); any other refusal is
/// told to the person.
#[allow(clippy::too_many_arguments)]
pub(crate) fn choose(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    config: &Config,
    settings: &Arc<Settings>,
    what: Choose,
    args: &str,
    checked: &Checked,
    reply: ReturnAddress,
) -> Result<(), CoreError> {
    let text = match chosen(core, now, conv, config, settings, (what, args), checked) {
        Ok(text) => text,
        Err(e @ (CoreError::Store(_) | CoreError::Io(_))) => return Err(e),
        Err(e) => format!("Nothing was changed: {e}"),
    };
    core.notify(now, reply, text).map(|_id| ())
}

/// Shows, sets or resets the model or the effort. A new value is checked
/// by the adapter with the rest of the configuration; once kept, the worker's
/// restart at rest is arranged at once.
fn chosen(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    config: &Config,
    settings: &Arc<Settings>,
    (kind, args): (Choose, &str),
    checked: &Checked,
) -> Result<String, CoreError> {
    let harness = harness(core, config);
    let (mut kept, what) = (settings.get(), kind.name());
    let chosen = kept.of(&harness);
    let current = kind.of(&mut chosen.clone()).clone();
    let Plan::Set { next, value, both } = plan(&chosen, kind, args)? else {
        let adapters = config.harness_adapters().unwrap_or_default();
        let configured = adapters.get(&harness).and_then(|a| a.option(what));
        let shown = current.or_else(|| configured.map(str::to_string));
        return Ok(match shown {
            Some(v) => format!("The {what} is {v}."),
            None => format!("The {what} is the harness's default."),
        });
    };
    let told = match &value {
        _ if both => "The model and the effort are the configured ones again".to_string(),
        Some(v) => format!("The {what} is now {v}"),
        None => format!("The {what} is the configured one again"),
    };
    let from = |waits: Option<String>| match waits {
        Some(w) => format!("{told}, once this ends: {w}. Until then turns run as before."),
        None => format!("{told}, from the next turn on."),
    };
    if next == chosen {
        // Kept before, and perhaps not arranged (a commit that failed after
        // the settings were written, #1846 r2): arranged now, again.
        let waits = if kept.restart {
            core.restart_at_rest(now, conv)?
        } else {
            None
        };
        return Ok(from(waits));
    }
    // What the next worker would get, model and effort together, configured
    // ones included, is checked by the adapter (a partial reset too); both
    // configured ones together are always taken back.
    let mut vouched = true;
    if !both {
        let refused = |why: &str| Err(CoreError::Rejected(why.into()));
        let done = match checked {
            Checked::Done(of, what, done) if *of == harness && *what == next => done,
            Checked::Stopped => return refused("a Stop came before it was checked; send it again"),
            _ => return refused("the conversation changed while it was checked; send it again"),
        };
        vouched = done.clone().map_err(|why| {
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
    kept = settings
        .update(|c: &mut Chosen| {
            if next == Choice::default() {
                c.harnesses.remove(&harness);
            } else {
                c.harnesses.insert(harness.clone(), next);
            }
            c.restart = true;
        })
        .map_err(io)?;
    debug_assert!(kept.restart);
    // Arranged now, before any later item is applied (#1846).
    let told = from(core.restart_at_rest(now, conv)?);
    Ok(if vouched {
        told
    } else {
        format!("{told} This harness has given no list of its models: nobody checked that name.")
    })
}

/// A settings file that could not be written: the item is applied again.
fn io(e: String) -> CoreError {
    CoreError::Io(std::io::Error::other(e))
}

/// Asks the Telegram writer to rename the topic, answered at `reply`. `Some`:
/// why it is not, for the person (no name, or another rename not settled
/// yet, #1846).
pub(crate) fn rename(
    settings: &Settings,
    key: &str,
    name: &str,
    reply: ReturnAddress,
) -> Result<Option<String>, CoreError> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Ok(Some(format!(
            "Nothing was changed: /rename takes the new name, of 1 to {MAX_NAME} characters."
        )));
    }
    let busy = owe(settings, Rename::new(key.into(), name.to_string(), reply))?;
    Ok(
        busy.map(|other| {
            format!("Not renamed: {other}. Send /rename again once that is answered.")
        }),
    )
}

/// `/icon`: owed to Telegram as a rename is.
pub(crate) fn icon(
    settings: &Settings,
    key: &str,
    icon: &str,
    reply: ReturnAddress,
) -> Result<Option<String>, CoreError> {
    let icon = icon.trim().to_string();
    let busy = owe(settings, Rename::icon(key.into(), icon, reply))?;
    Ok(busy.map(|other| {
        format!("The icon was not changed: {other}. Send /icon again once that is answered.")
    }))
}

/// Leaves this change of the topic to the writer, once; what is still being
/// changed when there is another.
fn owe(settings: &Settings, change: Rename) -> Result<Option<String>, CoreError> {
    let mut busy = None;
    settings
        .update(|c| {
            if c.renamed.as_ref() == Some(&change.key) {
                return;
            }
            match &c.rename {
                Some(r) if r.key == change.key => {}
                Some(r) if r.icon.is_some() => {
                    busy = Some("the topic's icon is still being changed".to_string());
                }
                Some(r) => {
                    busy = Some(format!(
                        "the topic is still being renamed to \"{}\"",
                        r.name
                    ));
                }
                None => c.rename = Some(change),
            }
        })
        .map_err(io)?;
    Ok(busy)
}

/// The person changed the topic in Telegram's own interface: its name, which
/// the writer tells the other entries and the app, its icon, or both.
pub(crate) fn edited(
    settings: &Settings,
    name: Option<String>,
    icon: Option<String>,
) -> Result<(), CoreError> {
    settings
        .update(|c| {
            if name.is_some() {
                c.name = name;
                c.register = true;
            }
            if let Some(id) = icon {
                let emoji = id.is_empty().then(String::new);
                c.icon = Some(Icon { id, emoji });
            }
        })
        .map(|_| ())
        .map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name the running harness does not list is refused before anything is
    /// kept; the configured one is always taken back, a family counts as the
    /// model it is now, and without a list nobody vouches for the name.
    #[test]
    fn a_model_is_one_of_the_harness_s_own_list() {
        let list = serde_json::json!({"models": ["opus", "m-6"]});
        let some = Some(&list);
        assert_eq!(listed("opus", Some("opus"), false, some), Ok(true));
        assert_eq!(listed("anthropic:opus", Some("m-6"), false, some), Ok(true));
        assert_eq!(listed("m-old", Some("m-old"), true, some), Ok(true));
        let why = listed("opsu", Some("opsu"), false, some);
        assert_eq!(
            why,
            Err("opsu is not in the list of models of this harness (opus, m-6)".into())
        );
        for none in [None, Some(&serde_json::json!({"models": []}))] {
            assert_eq!(listed("opsu", None, false, none), Ok(false));
        }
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
            Some(crate::human(&config)),
            None,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let _ = core.take_effects();
        let settings = Arc::new(Settings::open(dir.path()).unwrap_or_else(|e| panic!("{e}")));
        let reply = ReturnAddress {
            surface: daimon_core::model::Surface::Telegram,
            conversation: "100:8".into(),
            message: None,
        };
        let next = Choice {
            model: Some("m-large".into()),
            effort: None,
        };
        let checked = Checked::Done("h".into(), next, Ok(true));
        let model = |c: &mut Core, n| {
            let args = "m-large";
            choose(
                c,
                n,
                &conv,
                &config,
                &settings,
                Choose::Model,
                args,
                &checked,
                reply.clone(),
            )
        };

        core.inject_commit_failures(1);
        let failed = core.apply_once(Timestamp(1_003), "journal:7", model);
        assert!(failed.is_err(), "the injected commit failure is returned");
        let kept = settings.get();
        assert_eq!(kept.of("h").model.as_deref(), Some("m-large"));
        assert!(kept.restart, "a failed commit lost the restart intent");

        // Applied again: the value is unchanged, the restart is arranged
        // again in a committed call, and the intent is still owed until the
        // ingress clears it after that commit.
        let again = core.apply_once(Timestamp(1_004), "journal:7", model);
        assert!(matches!(again, Ok(Some(()))), "{again:?}");
        assert!(settings.get().restart);
    }
}
