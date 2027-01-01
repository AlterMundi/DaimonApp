//! What a turn on something heard says, for the module that says it aloud
//! (#2189): `daimon-engine-flag STORE heard-answer KEY DEDUP AFTER WAIT_MS`, by
//! the local door (door.rs).
//!
//! It is what the conversation is given, in the same order: each text, notice or
//! file is a delivery that the core wrote to the conversation's home for that
//! original, and nothing else decides here what is for a person. One is given as
//! it is written, without waiting for its surface to take it. Who asks says the
//! last piece it had, and waits once, on the core's own wake, for no longer than
//! it says: nothing is kept here of who listens. Of several heard things that
//! share a turn the first has the answer, and the others say which one it is.
//!
//! Who reads it aloud may say what was heard of each piece ([`receipt`]): the
//! core keeps it on that text and tells its model.

use std::time::{Duration, Instant};

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{AloudOutcome, Delivery, DeliveryKind, Original, Phase, ProgressText};
use daimon_engine_flag::heard::{LONGEST_WAIT_MS, given_as};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::call;

const GONE: &str = "the entry is stopping";

/// What is asked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Asked {
    /// The id under which it was given.
    dedup: String,
    /// The last piece of its answer that who asks had; 0, none.
    after: usize,
    /// How long it waits for the next one.
    wait_ms: u64,
}

/// What was heard of a piece that was read aloud.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    /// The id under which what it answers was given.
    dedup: String,
    /// Its number in the answer, from 1.
    piece: usize,
    /// How it went.
    how: AloudOutcome,
}

/// Records it, once.
pub(crate) fn receipt(handle: &HostHandle, home: &str, said: Receipt) -> Result<Value, String> {
    let home = ConversationId::new(home);
    call(handle, move |core, now| record(core, now, &home, said)).ok_or(GONE)?
}

fn record(
    core: &mut Core,
    now: Timestamp,
    home: &ConversationId,
    said: Receipt,
) -> Result<Value, String> {
    let o = given(core, home, &said.dedup).ok_or("nothing was heard here under that DEDUP")?;
    if let Some(first) = core.answered_with(o) {
        let first = given_as(first.dedup.as_deref().unwrap_or_default());
        return Err(format!("its answer is the one of {first}"));
    }
    let pieces = pieces(core, o);
    let piece = said.piece.checked_sub(1).and_then(|n| pieces.get(n));
    let id = piece.ok_or("its answer has no such piece")?.id.clone();
    let new = (core.said_aloud(now, &id, said.how)).map_err(|e| e.to_string())?;
    Ok(json!({"state": if new { "recorded" } else { "already" }}))
}

/// The next piece, that there are no more, or, at the end of the wait, how it
/// stands.
pub(crate) fn answer(handle: &HostHandle, home: &str, asked: &Asked) -> Result<Value, String> {
    let until = Instant::now() + Duration::from_millis(asked.wait_ms.min(LONGEST_WAIT_MS));
    let wake = call(handle, |core, _| core.wake()).ok_or(GONE)?;
    loop {
        let seen = wake.seen();
        let (home, dedup, after) = (ConversationId::new(home), asked.dedup.clone(), asked.after);
        let said = call(handle, move |core, _| next(core, &home, &dedup, after)).ok_or(GONE)?;
        let left = until.saturating_duration_since(Instant::now());
        if said["state"] != "not_yet" || left.is_zero() {
            return Ok(said);
        }
        wake.wait(seen, left);
    }
}

/// What was heard in the conversation under this id.
fn given<'a>(core: &'a Core, home: &ConversationId, dedup: &str) -> Option<&'a Original> {
    let key = daimon_engine_flag::heard::key(dedup);
    core.originals()
        .find(|o| o.heard().is_some() && o.dedup.as_ref() == Some(&key) && o.conversation == *home)
}

/// The pieces of its answer, in order.
fn pieces<'a>(core: &'a Core, o: &Original) -> Vec<&'a Delivery> {
    let mut pieces: Vec<&Delivery> = (core.deliveries())
        .filter(|d| d.covers.contains(&o.id) && d.destination.surface == o.return_address.surface)
        .filter(|d| d.destination.conversation == o.return_address.conversation)
        .collect();
    // The last text of the progress message is written again as the answer: it
    // was given where it was first said.
    let again: Vec<_> = (pieces.iter())
        .filter_map(|d| match &d.progress {
            Some(ProgressText::Moved { to }) => Some(to.clone()),
            _ => None,
        })
        .collect();
    pieces.retain(|d| !again.contains(&d.id));
    pieces.sort_by_key(|d| (d.created_at, crate::stream::number(&d.id.0)));
    pieces
}

fn next(core: &Core, home: &ConversationId, dedup: &str, after: usize) -> Value {
    let not_yet = |how: &str| json!({"state": "not_yet", "as": how});
    let Some(o) = given(core, home, dedup) else {
        return not_yet("not_here");
    };
    // One turn has one answer, and it is read aloud once.
    if let Some(first) = core.answered_with(o) {
        return json!({"state": "joined", "with": first.dedup.as_deref().map(given_as)});
    }
    let pieces = pieces(core, o);
    if let Some(d) = pieces.get(after) {
        let kind = match d.kind {
            DeliveryKind::Answer | DeliveryKind::Progress => "text",
            DeliveryKind::Notice => "notice",
            DeliveryKind::File => "file",
        };
        return json!({"state": "piece", "piece": after + 1, "kind": kind, "text": d.text});
    }
    let how = match &o.phase {
        Phase::Queued if core.waits_for_input(o) => return not_yet("held"),
        Phase::Queued | Phase::RetainedUnsent { .. } => return not_yet("waiting"),
        Phase::Submitting | Phase::Accepted => return not_yet("working"),
        Phase::Answered => "answered",
        Phase::Unanswered { .. } => "no_answer",
        Phase::Interrupted => "stopped",
        Phase::Resolved { .. } => "dismissed",
        Phase::Uncertain { .. } | Phase::Reconciliation { .. } => "failed",
    };
    json!({"state": "finished", "as": how, "pieces": pieces.len()})
}

#[cfg(test)]
#[path = "../tests/unit/heard.rs"]
mod tests;
