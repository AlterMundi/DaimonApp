//! The body's base context: what every harness this entry starts is told
//! after the standing identity, on open and on resume, whatever the task.
//!
//! The old engine gave its SDK sessions the being's embodiment orientation
//! (`bodyGuidanceFile`), the engine and harness they ran on, where earlier
//! sessions could be read and the owner's DMK writer (`sharedDmkWriter`).
//! Here the entry gives the orientation, as text right after the standing
//! identity (per entry: `body_orientation`, for `CompAII` its `EMBODIMENT.md`),
//! and the facts only it knows ([`BaseContext`]): the adapter kit composes
//! from them and its own facts (harness, model, workspace) one short block
//! for every harness alike.
//!
//! The orientation file is read again whenever the standing identity is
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

/// A start with an orientation or a DMK writer that is not valid is refused:
/// the owner named them, and a session without them would be told less than
/// the owner meant without anyone seeing it.
pub(crate) fn check(config: &Config) -> Result<(), String> {
    if let Some(file) = &config.body_orientation {
        let text = crate::identity::owned_file(file)
            .map_err(|e| format!("the body orientation {} is not valid: {e}", file.display()))?;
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

/// The orientation to serve now: the file, or the last valid revision.
fn orientation(config: &Config) -> Option<String> {
    let file = config.body_orientation.as_ref()?;
    match crate::identity::owned_file(file) {
        Ok(text) => {
            keep(file, text.clone());
            Some(text)
        }
        Err(e) => {
            let kept = kept(file);
            eprintln!(
                "daimon-entry: the body orientation {} is not valid: {e}; {}",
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

/// The standing identity followed by the body's orientation: the identity
/// always first.
pub(crate) fn oriented(config: &Config, identity: Option<String>) -> Option<String> {
    match (identity, orientation(config)) {
        (Some(identity), Some(o)) => Some(format!("{}\n\n{}", identity.trim_end(), o.trim_end())),
        (identity, o) => identity.or(o),
    }
}

/// What the entry tells every adapter of the body.
pub(crate) fn base_context(config: &Config) -> BaseContext {
    BaseContext {
        engine: ENGINE.into(),
        conversation_name: Some(config.conversation.name.clone()),
        dmk_writer: config.dmk_writer.as_ref().map(|w| w.display().to_string()),
    }
}

#[cfg(test)]
#[path = "../tests/unit/body.rs"]
mod tests;
