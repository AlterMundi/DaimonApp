//! The person's pause of everything on this host (`/stop all`). The Gateway
//! wrote one row in the store that every entry shares; this one reads it on
//! each pass of its ingress, and before it serves anything, gives it to the
//! core, and says beside the row how its conversation stands. Its date ends it
//! in the core, also where nobody reads the row again.

use std::time::{Duration, Instant};

use daimon_core::engine::{PauseRow, Paused};
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{ConversationKey, Pause, PauseSpan, PauseState};

use crate::{Config, Flag, call, now};

/// What this process did with the rows.
#[derive(Default)]
pub(crate) struct Seen {
    /// When this process has to see it over, whatever the clock says then.
    ends: Option<(String, Instant)>,
    /// The last row that is over here: nothing is asked of the core for it, or
    /// for the ones before.
    over: u64,
    /// The last answer written: of which pause, and what.
    said: Option<(String, PauseState, String)>,
}

impl Seen {
    /// Whether it still holds, also by the time this process saw go by: a
    /// clock that is set back gives it no more.
    fn holds(&mut self, row: &Pause, now: u64, seen: Instant) -> bool {
        if !row.holds(now) {
            return false;
        }
        let known = self.ends.take().filter(|(id, _)| *id == row.id);
        let left = Duration::from_millis(row.until - now);
        let (_, end) = self
            .ends
            .insert(known.unwrap_or_else(|| (row.id.clone(), seen + left)));
        seen < *end
    }
}

/// The rows after the `n`th, the oldest first, also those that are over: this
/// entry may not have run while they stood. None where they could not be read,
/// and what the core has stands.
fn rows(flag: &Flag, n: u64) -> Vec<PauseSpan> {
    match flag.with(|s| s.pauses_after(n)) {
        Some(Ok(rows)) => rows,
        failed => {
            eprintln!("daimon-entry: whether everything is paused could not be read: {failed:?}");
            Vec::new()
        }
    }
}

/// Gives the core the rows, the newest of which may still hold, and says how
/// the conversation stands.
fn apply(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    (rows, holds): (&[PauseSpan], bool),
) -> Result<Option<(PauseState, String)>, CoreError> {
    let given = rows.iter().enumerate().map(|(i, row)| {
        // Over also by the time this process saw go by, whatever its date says.
        let last = i + 1 == rows.len();
        let end = Timestamp(row.end);
        PauseRow {
            order: row.pause.id.clone(),
            at: Timestamp(row.pause.at),
            since: Timestamp(row.pause.since),
            end: if last && holds { end } else { end.min(now) },
        }
    });
    core.take_pauses(now, conv, &given.collect::<Vec<_>>())?;
    Ok(core.pause_state(conv).map(|p| match p {
        Paused::Stopping(what) => (PauseState::Stopping, what),
        Paused::Stopped { mute: true, .. } => (PauseState::Mute, String::new()),
        Paused::Stopped { background, .. } => (PauseState::Stopped, background.join(", ")),
        Paused::Answering { background } => (PauseState::Answering, background.join(", ")),
        Paused::Lifted => (PauseState::Lifted, String::new()),
    }))
}

/// Before the core is served: nothing that waited begins ahead of the rows,
/// and nothing has expired in the time that they stood.
pub(crate) fn before_serving(core: &mut Core, config: &Config, flag: &Flag) {
    let conv = ConversationId::new(&config.conversation.id);
    let rows = rows(flag, 0);
    let holds = rows.last().is_some_and(|newest| newest.pause.holds(now()));
    if let Err(e) = apply(core, Timestamp::now(), &conv, (&rows, holds)) {
        eprintln!("daimon-entry: the pause of everything was not applied at start: {e}");
    }
}

/// One pass: the rows applied, and the answer beside the newest.
pub(crate) fn pass(handle: &HostHandle, config: &Config, flag: &Flag, seen: &mut Seen) {
    let rows = rows(flag, seen.over);
    let Some(PauseSpan { n, pause: row, .. }) = rows.last().cloned() else {
        return;
    };
    let holds = seen.holds(&row, now(), Instant::now());
    let conv = ConversationId::new(&config.conversation.id);
    let before = rows
        .iter()
        .rev()
        .nth(1)
        .map_or(seen.over, |before| before.n);
    let state = match call(handle, move |core, now| {
        apply(core, now, &conv, (&rows, holds))
    }) {
        Some(Ok(state)) => state,
        Some(Err(e)) => {
            eprintln!("daimon-entry: the pause of everything waits: {e}");
            return;
        }
        None => return,
    };
    seen.over = if holds { before } else { n };
    if !holds {
        return;
    }
    let Some((state, detail)) = state else {
        return;
    };
    let said = (row.id, state, detail);
    if seen.said.as_ref() == Some(&said) {
        return;
    }
    let key = ConversationKey::new(&config.conversation.id);
    match flag.with(|s| s.answer_pause(&said.0, &key, (said.1, &said.2), now())) {
        Some(Ok(())) => seen.said = Some(said),
        failed => eprintln!("daimon-entry: how it stands in the pause was not written: {failed:?}"),
    }
}

#[cfg(test)]
#[path = "../tests/unit/pause.rs"]
mod tests;
