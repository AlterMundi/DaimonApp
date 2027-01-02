//! What a move took off a conversation from before the core, its
//! goal, told to its person by this core: once, in its Topic, at the first turn
//! that it has here, whoever opens that turn. The text is fixed and came with
//! the move (`handover/ID.taken-off.json`). Nobody reads an answer to know
//! whether it was said: it is a notice of the core like any other, and that it
//! arrived is what its delivery says.
//!
//! The file outlives the notice. Whether it is due is read again on every
//! change, and that it was queued is kept by the commit that queues it: a cut
//! on either side neither loses it nor tells it twice.

use std::time::Duration;

use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, DeliveryId, Timestamp};
use daimon_core::model::{Audience, Delivery, DeliveryKind, DeliveryState, ReturnAddress};
use daimon_core::{Core, CoreError};
use serde::{Deserialize, Serialize};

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
}

/// What this core has to tell, or told: which of both, its store says.
fn kept(config: &Config) -> Vec<TakenOff> {
    let there = std::fs::read_dir(config.dir.join("handover"))
        .into_iter()
        .flatten();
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

/// Room for a part's number ("12/34" and a blank line).
const PART_LABEL: usize = 24;

/// A text for the person at `home`, pending until this core publishes it,
/// under an id of the move. One over the surface's limit is in ordered parts,
/// as any answer is: the first under that id, the next ones under it with
/// `-p000002`, `-p000003`... (a fixed width: parts are published in the order
/// of their ids).
fn notices(
    conversation: &ConversationId,
    home: &ReturnAddress,
    first: &str,
    text: &str,
) -> Vec<Delivery> {
    // Several parts carry their number: one sent again later can be placed.
    let limit = home.surface.text_limit().unwrap_or(usize::MAX);
    let mut texts = daimon_core::segment::segments(text, limit);
    if texts.len() > 1 {
        texts = daimon_core::segment::segments(text, limit - PART_LABEL);
        let of = texts.len();
        for (i, t) in texts.iter_mut().enumerate() {
            *t = format!("{}/{of}\n\n{t}", i + 1);
        }
    }
    let parts = u32::try_from(texts.len()).unwrap_or(u32::MAX);
    let created_at = Timestamp::now();
    (0u32..)
        .zip(texts)
        .map(|(part, text)| Delivery {
            id: DeliveryId::new(if part == 0 {
                first.to_owned()
            } else {
                format!("{first}-p{:06}", part + 1)
            }),
            conversation: Some(conversation.clone()),
            turn: None,
            covers: Vec::new(),
            destination: home.clone(),
            audience: Audience::Everyone,
            part,
            parts,
            kind: DeliveryKind::Notice,
            text,
            file: None,
            state: DeliveryState::Pending,
            created_at,
            late: None,
            said: None,
            progress: None,
            quiet: false,
            speaks_to: None,
            cut: None,
            aloud: None,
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
