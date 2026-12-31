//! What a move took off a conversation, its goal, told to its person by this
//! core: once, in its Topic, at the first turn that it has here, whoever opens
//! that turn. The text is fixed and comes with the move
//! (`handover-ID.taken-off.txt`, `scripts/topic/move_topic.py`). Nobody reads
//! an answer to know whether it was said: it is a notice of the core like any
//! other, and that it arrived is what its delivery says.
//!
//! One of the two tells it, and the record of the move (`move.json`) says
//! which, in the write that ends it: with `cleared` the opener does, as those
//! of an earlier release do when they end a move that this one began and left
//! half way. Until it ended nobody knows, and this waits.
//!
//! The file outlives the notice. Whether it is due is read again on every
//! change, and that it was queued is kept by the commit that queues it: a cut
//! on either side neither loses it nor tells it twice.

use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::ReturnAddress;
use daimon_core::{Core, CoreError};
use daimon_engine_flag::Handover;
use serde::{Deserialize, Serialize};

use crate::handover::{files, notices, write_whole};
use crate::{Config, call, ingress};

/// How the copy of this core is named, after the id of the move.
const KEPT: &str = ".taken-off.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TakenOff {
    /// The move.
    id: String,
    /// When it began: every turn since then is of this core.
    since: Timestamp,
    /// What its person reads.
    text: String,
    /// The record of the move, of its opener.
    record: PathBuf,
}

/// Who tells it.
#[derive(Debug, PartialEq, Eq)]
enum Teller {
    Core,
    Opener,
    /// The move is half way, or its record cannot be read now.
    NotKnown,
}

fn teller(taken: &TakenOff) -> Teller {
    let body = match std::fs::read(&taken.record) {
        Ok(body) => body,
        // Whoever moved it keeps none: it has nothing to tell it by.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Teller::Core,
        Err(_) => return Teller::NotKnown,
    };
    let Ok(r) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return Teller::NotKnown;
    };
    if r["id"] != taken.id.as_str() {
        return Teller::Core; // of a later move: this one ended, and was not of the opener
    }
    match (r["state"].as_str(), r["cleared"].as_bool()) {
        (Some("moved"), Some(false)) => Teller::Core,
        (Some("moved"), Some(true)) => Teller::Opener,
        _ => Teller::NotKnown,
    }
}

/// Keeps with this core what the move took off, if it took something. Before
/// the import: a conversation is never here without it.
pub(crate) fn keep(config: &Config, h: &Handover, bundle: &Path) -> Result<(), String> {
    let beside = bundle.with_extension("").with_extension("taken-off.txt");
    let text = match std::fs::read_to_string(&beside) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", beside.display())),
    };
    let kept = TakenOff {
        id: h.id.clone(),
        since: Timestamp(h.started_at),
        text,
        record: bundle.with_file_name("move.json"),
    };
    let body = serde_json::to_vec(&kept).map_err(|e| e.to_string())?;
    write_whole(&files(config).join(format!("{}{KEPT}", h.id)), &body)
}

/// What this core has to tell, or told: which of both, its store says.
fn kept(config: &Config) -> Vec<TakenOff> {
    let there = std::fs::read_dir(files(config)).into_iter().flatten();
    let of_a_move = there.flatten().map(|f| f.path()).filter(|p| {
        let name = p.file_name().and_then(|n| n.to_str());
        name.is_some_and(|n| n.ends_with(KEPT))
    });
    of_a_move
        .filter_map(|path| {
            let body = std::fs::read(&path).map_err(|e| e.to_string());
            body.and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
                .inspect_err(|e| eprintln!("daimon-entry: {}: {e}", path.display()))
                .ok()
        })
        .collect()
}

/// Queues it once the conversation had a turn here. Whether it is queued, now
/// or before.
fn tell(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    home: &ReturnAddress,
    taken: &TakenOff,
) -> Result<bool, CoreError> {
    if !core.worked_since(conv, taken.since) {
        return Ok(false);
    }
    let id = format!("d-moved-{}", taken.id);
    core.notice_once(now, &id, notices(conv, home, &id, &taken.text))?;
    Ok(true)
}

/// The loop, woken by every core change, until all of it is queued.
pub(crate) fn run(handle: &HostHandle, config: &Config) {
    let mut left = kept(config);
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    let mut seen = wake.seen();
    while !left.is_empty() {
        let mut waits = Vec::new();
        for taken in left {
            match teller(&taken) {
                Teller::Core => {}
                Teller::Opener => {
                    // For good, whatever that record says of a later move.
                    let of_this = files(config).join(format!("{}{KEPT}", taken.id));
                    if let Err(e) = std::fs::remove_file(&of_this) {
                        eprintln!("daimon-entry: {}: {e}", of_this.display());
                    }
                    continue;
                }
                Teller::NotKnown => {
                    waits.push(taken);
                    continue;
                }
            }
            let conv = ConversationId::new(&config.conversation.id);
            let (home, this) = (ingress::home(config, None), taken.clone());
            match call(handle, move |core, now| {
                tell(core, now, &conv, &home, &this)
            }) {
                Some(Ok(true)) => continue,
                Some(Ok(false)) => {}
                Some(Err(e)) => eprintln!("daimon-entry: what move {} took off: {e}", taken.id),
                None => return,
            }
            waits.push(taken);
        }
        left = waits;
        if !left.is_empty() {
            seen = wake.wait(seen, Duration::from_secs(1));
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/moved.rs"]
mod tests;
