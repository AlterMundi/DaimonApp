//! What the person chose for this conversation with its commands (#1825):
//! the model and the effort of the next turns, the topic's name, and a
//! rename still owed to Telegram. Kept in `settings.json` in the entry's
//! directory (written whole, then renamed into place), so a restart keeps
//! them; the core's store knows nothing of them.
//!
//! The model and the effort reach the harness as adapter options
//! (`--option model=...`, `--option effort=...`, after the configured
//! ones, so they win) when its worker starts: a change asks for the worker
//! to be restarted once the conversation is at rest
//! ([`daimon_core::Core::restart_at_rest`]), and the next turn runs
//! with it, in the same native session. They are kept for each harness: one
//! chosen on a harness is never given to another the conversation moves to.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use daimon_core::model::ReturnAddress;
use serde::{Deserialize, Serialize};

/// The model and the effort chosen for one harness.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Choice {
    /// The model of the next turns; none: the configured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The reasoning effort of the next turns; none: the configured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// What was chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Chosen {
    /// The model and the effort, by the harness they were chosen for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harnesses: BTreeMap<String, Choice>,
    /// The topic's name since the last rename Telegram took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// That name, changed in Telegram's own interface, is still to be told to
    /// the other entries and the app.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub register: bool,
    /// The topic's icon since the last change known here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Icon>,
    /// A rename, or a change of icon, owed to Telegram.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename: Option<Rename>,
    /// The journal item of the last rename that was settled: the same item
    /// applied again (a lost acknowledgement) never renames twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed: Option<String>,
    /// The worker is to be restarted at rest, for a model or an effort.
    #[serde(default)]
    pub restart: bool,
}

/// A topic's icon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Icon {
    /// Its custom emoji in Telegram; empty: the default icon.
    pub id: String,
    /// The emoji it shows; none until it was looked up, empty when it is not
    /// one of Telegram's icons for topics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}

/// One rename, or change of icon, the person asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Rename {
    /// The journal item that asked it.
    pub key: String,
    /// The new name; empty for an icon.
    pub name: String,
    /// The icon asked for, as typed: an emoji, `default`, or nothing to see
    /// which there are. None: it is a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Where it was asked, and so answered.
    pub reply: ReturnAddress,
    /// The writer claimed it and the Bot API call was (perhaps) made: never
    /// made again by itself. One claimed and never answered (a restart in
    /// between) is uncertain, whatever the recorded name says (#1846).
    #[serde(default)]
    pub posting: bool,
    /// How it went, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    /// The person was told how it went.
    #[serde(default)]
    pub told: bool,
    /// The other entries of this engine know the conversation by its new
    /// name (#1778): tried again until they do, apart from the call.
    #[serde(default)]
    pub registered: bool,
}

impl Rename {
    /// A rename the person asked, not yet claimed by the writer.
    pub fn new(key: String, name: String, reply: ReturnAddress) -> Self {
        Self {
            key,
            name,
            icon: None,
            reply,
            posting: false,
            outcome: None,
            told: false,
            registered: false,
        }
    }

    /// The same for a change of icon.
    pub fn icon(key: String, icon: String, reply: ReturnAddress) -> Self {
        Self {
            icon: Some(icon),
            // Nobody else is told of an icon.
            registered: true,
            ..Self::new(key, String::new(), reply)
        }
    }
}

/// How a rename went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// Telegram took it.
    Renamed,
    /// Telegram refused it, and why.
    Refused { why: String },
    /// It was posted and no answer says whether Telegram took it.
    Uncertain,
}

impl Choice {
    /// The adapter options of a worker started now.
    pub fn options(&self) -> Vec<String> {
        let mut v = Vec::new();
        for (key, value) in [("model", &self.model), ("effort", &self.effort)] {
            if let Some(value) = value {
                v.push("--option".into());
                v.push(format!("{key}={value}"));
            }
        }
        v
    }
}

impl Chosen {
    /// What was chosen for this harness.
    pub fn of(&self, harness: &str) -> Choice {
        self.harnesses.get(harness).cloned().unwrap_or_default()
    }
}

/// The settings of this entry, shared by its threads.
#[derive(Default)]
pub(crate) struct Settings {
    path: PathBuf,
    chosen: Mutex<Chosen>,
}

impl Settings {
    /// Reads them from the entry's directory; none yet is the default. A
    /// file that cannot be read refuses the start (what the person chose
    /// is never silently dropped).
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("settings.json");
        let chosen = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("settings {}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Chosen::default(),
            Err(e) => return Err(format!("settings {}: {e}", path.display())),
        };
        Ok(Self {
            path,
            chosen: Mutex::new(chosen),
        })
    }

    /// What is chosen now.
    pub fn get(&self) -> Chosen {
        self.chosen.lock().map(|c| c.clone()).unwrap_or_default()
    }

    /// Changes them, durably: the change holds only once it is written.
    pub fn update(&self, f: impl FnOnce(&mut Chosen)) -> Result<Chosen, String> {
        let mut chosen = self.chosen.lock().map_err(|_| "settings lock poisoned")?;
        let mut next = chosen.clone();
        f(&mut next);
        if next != *chosen {
            let body = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
            let new = self.path.with_extension("json.new");
            std::fs::write(&new, body)
                .and_then(|()| std::fs::rename(&new, &self.path))
                .map_err(|e| format!("settings {}: {e}", self.path.display()))?;
            *chosen = next;
        }
        Ok(chosen.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_chosen_survives_a_restart_and_becomes_options() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let s = Settings::open(dir.path()).unwrap_or_else(|e| panic!("{e}"));
        assert!(s.get().of("h").options().is_empty());
        s.update(|c| {
            let choice = c.harnesses.entry("h".into()).or_default();
            choice.model = Some("m-large".into());
            choice.effort = Some("high".into());
        })
        .unwrap_or_else(|e| panic!("{e}"));
        let again = Settings::open(dir.path()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            again.get().of("h").options(),
            ["--option", "model=m-large", "--option", "effort=high"]
        );
        assert!(again.get().of("other").options().is_empty());
        std::fs::write(dir.path().join("settings.json"), "{").unwrap_or_else(|e| panic!("{e}"));
        assert!(Settings::open(dir.path()).is_err(), "a broken file is read");
    }
}
