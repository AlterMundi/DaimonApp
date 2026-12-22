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

use daimon_core::contract::{BaseContext, ClientIdentifier, EmbodimentLabel, PairedHuman};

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
    for (what, file) in owner_files(config) {
        let text = crate::identity::owned_file(file)
            .map_err(|e| format!("the {what} {} is not valid: {e}", file.display()))?;
        keep(file, text);
    }
    if let Some(writer) = &config.dmk_writer {
        writer_valid(writer)?;
    }
    if let Some(label) = &config.embodiment_label {
        label_valid(label)?;
    }
    if let Some(file) = &config.human_identity {
        let human = described(file)?;
        let telegram = human
            .identifiers
            .iter()
            .any(|c| c.client == "telegram" && c.id == config.human);
        if !telegram {
            eprintln!(
                "daimon-entry: the human identity {} does not give the paired human's telegram identifier {}: their Telegram messages are said to be from someone not known",
                file.display(),
                config.human
            );
        }
    }
    Ok(())
}

/// The parts of an embodiment label as daimon-matrix `embodiment-labels.md`
/// writes one, `<being>.<harness>@<host>`: the being's registry name, a host
/// and harness names without whitespace, `.` or `@`, at most 128 bytes.
fn label_valid(label: &EmbodimentLabel) -> Result<(), String> {
    let being_ok = {
        let b = &label.being;
        let mut chars = b.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && b.len() <= 31
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let part_ok = |p: &str| !p.is_empty() && !p.chars().any(|c| c.is_whitespace() || c == '@');
    let harness_ok = |h: &str| part_ok(h) && !h.contains('.');
    let longest = label
        .harnesses
        .values()
        .map(String::len)
        .max()
        .unwrap_or(0)
        .max(16);
    let valid = being_ok
        && part_ok(&label.host)
        && label
            .harnesses
            .iter()
            .all(|(k, v)| harness_ok(k) && harness_ok(v))
        && label.being.len() + longest + label.host.len() + 2 <= 128;
    if valid {
        Ok(())
    } else {
        Err(format!(
            "the embodiment label {label:?} does not make <being>.<harness>@<host>"
        ))
    }
}

/// Who the paired human is: the owner's description, else the entry's own
/// paired identifier on every client it takes a person's message from (as
/// the entry authenticated them before), unnamed.
fn paired(config: &Config) -> Option<Box<PairedHuman>> {
    let Some(file) = &config.human_identity else {
        let identifiers = ["telegram", "web", "matrix"]
            .into_iter()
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
        .chain(owner_files(config).filter_map(|(what, file)| served(what, file)))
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
        embodiment: config.embodiment_label.clone(),
    }
}

#[cfg(test)]
#[path = "../tests/unit/body.rs"]
mod tests;
