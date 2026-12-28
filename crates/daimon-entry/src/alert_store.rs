//! Where the alerts' state is kept (`crate::alerts::State`), so that a kind of
//! alert that is new never keeps an earlier entry from starting, nor from
//! taking a conversation back.
//!
//! An entry reads `alerts.json` whole and refuses to start with a kind it does
//! not know there. So that file holds only the four kinds that every entry
//! knows ([`everywhere`]), and any other goes to `alerts-later.json`, which an
//! entry from before that file does not look at: what is in it, also a
//! delivery still owed, waits there for the next entry that does. An entry
//! that finds there a kind it does not know delivers what is owed of it (a
//! delivery is whole as it was written) and keeps its episode as it is: only
//! an entry that knows the kind can tell that it ended.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Config;
use crate::alerts::{Kind, Pending, State};

/// The kinds that every entry reads in `alerts.json`. It never grows.
fn everywhere(kind: &str) -> bool {
    ["topic_turns", "identity", "loop_brake", "goal_recovery"].contains(&kind)
}

/// Either file, with no kind assumed.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    active: BTreeMap<String, Value>,
    #[serde(default)]
    outbox: Vec<Pending>,
    #[serde(flatten)]
    rest: BTreeMap<String, Value>,
}

fn paths(config: &Config) -> (PathBuf, PathBuf) {
    (
        config.dir.join("alerts.json"),
        config.dir.join("alerts-later.json"),
    )
}

/// None yet is the default. One that cannot be read refuses the start (an
/// open incident is never forgotten).
fn read(path: &Path) -> Result<Stored, String> {
    let failed = |e: String| format!("alerts state {}: {e}", path.display());
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| failed(e.to_string())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Stored::default()),
        Err(e) => Err(failed(e.to_string())),
    }
}

pub(crate) fn load(config: &Config) -> Result<State, String> {
    let (known, later) = paths(config);
    let (mut all, later) = (read(&known)?, read(&later)?);
    let mut unknown = BTreeMap::new();
    for (kind, episode) in later.active {
        if serde_json::from_value::<Kind>(Value::from(kind.as_str())).is_ok() {
            all.active.insert(kind, episode);
        } else {
            unknown.insert(kind, episode);
        }
    }
    for owed in later.outbox {
        // In both files only if the entry ended between writing one and the other.
        let same = |p: &Pending| p.incident == owed.incident && p.stage == owed.stage;
        if !all.outbox.iter().any(same) {
            all.outbox.push(owed);
        }
    }
    let state = serde_json::to_value(&all).and_then(serde_json::from_value::<State>);
    let mut state = state.map_err(|e| format!("alerts state {}: {e}", known.display()))?;
    state.unknown = unknown;
    Ok(state)
}

pub(crate) fn save(config: &Config, state: &State) -> Result<(), String> {
    let body = serde_json::to_value(state).and_then(serde_json::from_value::<Stored>);
    let mut known = body.map_err(|e| e.to_string())?;
    let mut later = Stored::default();
    let episodes = std::mem::take(&mut known.active);
    (known.active, later.active) = episodes.into_iter().partition(|(k, _)| everywhere(k));
    later.active.extend(state.unknown.clone());
    let owed = std::mem::take(&mut known.outbox);
    (known.outbox, later.outbox) = owed.into_iter().partition(|p| everywhere(&p.kind));
    let (known_path, later_path) = paths(config);
    if !(later.active.is_empty() && later.outbox.is_empty()) || later_path.exists() {
        write(&later_path, &later)?;
    }
    write(&known_path, &known)
}

/// Written whole and synced, then renamed into place; not at all when it is
/// the same.
fn write(path: &Path, stored: &Stored) -> Result<(), String> {
    let body = serde_json::to_vec_pretty(stored).map_err(|e| e.to_string())?;
    if std::fs::read(path).is_ok_and(|before| before == body) {
        return Ok(());
    }
    let new = path.with_extension("json.new");
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&new)?;
        f.write_all(&body)?;
        f.sync_all()?;
        std::fs::rename(&new, path)?;
        if let Some(dir) = path.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    };
    write().map_err(|e| e.to_string())
}

/// Takes away what an episode that is written was opened for. Synced: it does
/// not come back after the episode ended.
pub(crate) fn taken(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)?;
    path.parent()
        .map_or(Ok(()), |dir| std::fs::File::open(dir)?.sync_all())
}

/// The kinds in `alerts.json` that an earlier entry may not know: a build
/// from before `alerts-later.json` left them there. An entry moves them as it
/// starts.
pub(crate) fn misplaced(config: &Config) -> Result<Vec<String>, String> {
    let stored = read(&paths(config).0)?;
    let kinds = stored.active.into_keys();
    let mut kinds: Vec<String> = kinds
        .chain(stored.outbox.into_iter().map(|p| p.kind))
        .collect();
    kinds.retain(|k| !everywhere(k));
    kinds.sort();
    kinds.dedup();
    Ok(kinds)
}

/// The deliveries still owed that only an entry that reads
/// `alerts-later.json` makes.
pub(crate) fn waiting(config: &Config) -> Result<Vec<Pending>, String> {
    Ok(read(&paths(config).1)?.outbox)
}

#[cfg(test)]
#[path = "../tests/unit/alert_store.rs"]
mod tests;
