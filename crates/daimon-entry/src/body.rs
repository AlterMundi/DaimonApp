//! The body's base context: what every harness this entry starts is told
//! after the standing identity, on open and on resume, whatever the task.
//!
//! The old engine gave its SDK sessions the being's embodiment orientation
//! (`bodyGuidanceFile`), the engine and harness they ran on, where earlier
//! sessions could be read and the owner's DMK writer (`sharedDmkWriter`).
//! Here the entry gives the orientation, as text right after the standing
//! identity (per entry: `body_orientation`, for `CompAII` its `EMBODIMENT.md`),
//! the being's doctrine after it (`doctrine`), and the facts only it knows
//! ([`BaseContext`]: the engine, the conversation's title, the DMK writer,
//! the paired human and, from the owner's `human_identity` file, who they
//! are by each client's identifier, the display name): the adapter kit
//! composes from them and its own facts (harness, model, workspace, the
//! workspace's `CONTINUITY.md`) one short block for every harness alike.
//!
//! The orientation and doctrine files are read again whenever the standing identity is
//! (identity.rs): a session takes a new revision when its harness next
//! starts. A revision that is not valid after the start keeps the last valid
//! one, and says so on the entry's error output.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use daimon_core::contract::{BaseContext, ClientIdentifier, PairedHuman};

use crate::Config;

/// What the harness is told of the engine that serves it.
pub(crate) const ENGINE: &str = "the new core: daimon-entry, the production entry of the Daimon core (not the old Daimon Gateway)";

/// The last valid orientation of each file, served while it is not valid.
static KEPT: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

/// A start with an orientation, a doctrine or a DMK writer that is not valid
/// is refused:
/// the owner named them, and a session without them would be told less than
/// the owner meant without anyone seeing it.
pub(crate) fn check(config: &Config) -> Result<(), String> {
    // What follows the identity never stands in for it: without a standing
    // identity the harness keeps its own base, and the being's name.
    if config.standing_identity.is_none()
        && let Some((what, _)) = owner_files(config).next()
    {
        return Err(format!(
            "a {what} is configured without a standing identity: it only follows one"
        ));
    }
    for (what, file) in owner_files(config).filter(|(_, file)| !is_own_text(config, file)) {
        let text = crate::identity::owned_file(file)
            .map_err(|e| format!("the {what} {} is not valid: {e}", file.display()))?;
        keep(file, text);
    }
    if let Some(writer) = &config.dmk_writer {
        writer_valid(writer)?;
    }
    // The labels come from the owner's registry alone; what keeps one from
    // being derived is said, never refused: the body runs without a label.
    for said in crate::labels::derive(config).said {
        eprintln!("daimon-entry: {said}");
    }
    if let Some(file) = &config.human_identity {
        let human = described(file)?;
        let client = if config.app_home.is_some() {
            "web"
        } else {
            "telegram"
        };
        let given = (human.identifiers.iter()).any(|c| c.client == client && c.id == config.human);
        if !given {
            eprintln!(
                "daimon-entry: the human identity {} does not give the paired human's {client} identifier {}: their {client} messages are said to be from someone not known",
                file.display(),
                config.human
            );
        }
    }
    Ok(())
}

/// Who the paired human is: the owner's description, else the entry's own
/// paired identifier on every client it takes a person's message from (as
/// the entry authenticated them before), unnamed.
fn paired(config: &Config) -> Option<Box<PairedHuman>> {
    let Some(file) = &config.human_identity else {
        let identifiers = ["telegram", "web", "matrix"]
            .into_iter()
            .filter(|client| *client != "telegram" || config.app_home.is_none())
            .map(|client| ClientIdentifier {
                client: client.into(),
                id: config.human.clone(),
            })
            .collect();
        return Some(Box::new(PairedHuman {
            name: None,
            identifiers,
        }));
    };
    // The description check validated, read once: never read again to a
    // different answer.
    match described(file) {
        Ok(human) => Some(Box::new(human)),
        Err(e) => {
            eprintln!("daimon-entry: {e}; nobody is told apart as the paired human");
            None
        }
    }
}

/// What the paired human is called, if the owner said it.
pub(crate) fn name_of_human(config: &Config) -> Option<String> {
    let file = config.human_identity.as_ref()?;
    described(file).ok()?.name
}

/// How a publication names the paired human: `human:CLIENT:ID`.
pub(crate) fn references(config: &Config) -> Vec<String> {
    let human = paired(config).map(|human| human.identifiers);
    let known = human.into_iter().flatten();
    known
        .map(|c| format!("human:{}:{}", c.client, c.id))
        .collect()
}

/// Each described human, read once and kept: the start validates it, and
/// every session is told that same description.
static DESCRIBED: Mutex<Option<HashMap<PathBuf, Result<PairedHuman, String>>>> = Mutex::new(None);

fn described(file: &Path) -> Result<PairedHuman, String> {
    let Ok(mut kept) = DESCRIBED.lock() else {
        return human(file);
    };
    kept.get_or_insert_default()
        .entry(file.into())
        .or_insert_with(|| human(file))
        .clone()
}

/// The owner's description of the paired human: a regular file only its
/// owner can write, naming them and each client's identifier of them.
fn human(file: &Path) -> Result<PairedHuman, String> {
    let invalid = |e: String| format!("the human identity {} is not valid: {e}", file.display());
    let text = crate::identity::owned_file(file).map_err(invalid)?;
    let human: PairedHuman = serde_json::from_str(&text).map_err(|e| invalid(e.to_string()))?;
    let blank = human.name.as_deref().is_none_or(|n| n.trim().is_empty())
        || human
            .identifiers
            .iter()
            .any(|c| c.client.trim().is_empty() || c.id.trim().is_empty());
    if blank {
        return Err(invalid("a name, client or identifier is empty".into()));
    }
    Ok(human)
}

fn keep(file: &Path, text: String) {
    if let Ok(mut kept) = KEPT.lock() {
        kept.get_or_insert_default().insert(file.into(), text);
    }
}

fn kept(file: &Path) -> Option<String> {
    KEPT.lock().ok()?.as_ref()?.get(file).cloned()
}

fn writer_valid(writer: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let meta = std::fs::metadata(writer).ok();
    let executable = meta.is_some_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if !writer.is_absolute() || !executable {
        return Err(format!(
            "the DMK writer {} is not an absolute path to an executable file",
            writer.display()
        ));
    }
    Ok(())
}

/// The owner's files given after the standing identity, in their order: the
/// body's orientation, then the being's doctrine.
fn owner_files(config: &Config) -> impl Iterator<Item = (&'static str, &PathBuf)> {
    let orientation = config
        .body_orientation
        .iter()
        .map(|f| ("body orientation", f));
    orientation.chain(config.doctrine.iter().map(|f| ("doctrine", f)))
}

/// Whether the being's own text, given after the identity (identity.rs), is
/// this same file: what a configuration names as `doctrine` is given once.
fn is_own_text(config: &Config, file: &Path) -> bool {
    let own = config.standing_identity.as_deref();
    let own = own.and_then(|i| std::fs::canonicalize(crate::identity::own_text(i)).ok());
    own.is_some() && own == std::fs::canonicalize(file).ok()
}

/// The owner's files the being's own text is given with (identity.rs): those, and
/// a role's own duties.
pub(crate) fn beside(config: &Config) -> Vec<PathBuf> {
    let duties = config.role.iter().filter_map(|r| r.duties.clone());
    let files = owner_files(config).map(|(_, file)| file.clone());
    let files = files.filter(|file| !is_own_text(config, file));
    files.chain(duties).collect()
}

/// One of them as it is served now: the file, or its last valid revision.
fn served(what: &str, file: &Path) -> Option<String> {
    match crate::identity::owned_file(file) {
        Ok(text) => {
            keep(file, text.clone());
            Some(text)
        }
        Err(e) => {
            let kept = kept(file);
            eprintln!(
                "daimon-entry: the {what} {} is not valid: {e}; {}",
                file.display(),
                if kept.is_some() {
                    "the last valid revision is served"
                } else {
                    "none is served"
                }
            );
            kept
        }
    }
}

/// The standing identity followed by the body's orientation and the
/// being's doctrine: the identity always first, and nothing without it.
pub(crate) fn oriented(config: &Config, identity: Option<String>) -> Option<String> {
    // No identity, none of what follows it: never composed as identity.
    let identity = identity?;
    let parts: Vec<String> = std::iter::once(identity)
        .chain(
            owner_files(config)
                .filter(|(_, file)| !is_own_text(config, file))
                .filter_map(|(what, file)| served(what, file)),
        )
        .map(|text| text.trim_end().to_string())
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// What the entry tells every adapter of the body.
pub(crate) fn base_context(config: &Config) -> BaseContext {
    BaseContext {
        engine: ENGINE.into(),
        conversation_name: Some(config.conversation.name.clone()),
        dmk_writer: config.dmk_writer.as_ref().map(|w| w.display().to_string()),
        human: paired(config),
        display_name: config.display_name.clone(),
        labels: crate::labels::derive(config).labels,
    }
}

#[cfg(test)]
#[path = "../tests/unit/body.rs"]
mod tests;
