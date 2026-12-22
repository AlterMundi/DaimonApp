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
//! the paired human and how it is named, the display name): the adapter kit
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

use daimon_core::contract::BaseContext;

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
    Ok(())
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
        paired_human: Some(format!("human:{}", config.human)),
        human_name: config.human_name.clone(),
        display_name: config.display_name.clone(),
    }
}

#[cfg(test)]
#[path = "../tests/unit/body.rs"]
mod tests;
