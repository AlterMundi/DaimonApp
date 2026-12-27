//! The person's pause of everything on this host (`/stop all`). The Gateway
//! wrote one row in the store that every entry shares; this one reads the
//! newest on each pass of its ingress, and before it serves anything, gives it
//! to the core, and says beside the row how its conversation stands. Its date
//! ends it in the core, also where nobody reads the row again. How long it
//! stood the core asks of the same store, each time that a date comes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use daimon_core::engine::{PauseRow, Paused};
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Order, Timestamp};
use daimon_core::{Core, CoreError};
use daimon_engine_flag::{ConversationKey, Pause, PauseState};

use crate::{Config, Flag, call, now};

/// What this process did with the rows.
#[derive(Default)]
pub(crate) struct Seen {
    /// When this process has to see it over, whatever the clock says then.
    ends: Option<(String, Instant)>,
    /// The last row that is over here: nothing is asked of the core for it.
    over: Option<String>,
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

/// The newest row, over or not; none where it could not be read, and what the
/// core has stands.
fn newest(flag: &Flag) -> Option<Pause> {
    match flag.with(|s| s.pause()) {
        Some(Ok(row)) => row,
        failed => {
            eprintln!("daimon-entry: whether everything is paused could not be read: {failed:?}");
            None
        }
    }
}

fn order(row: &Pause) -> Order {
    Order::telegram(Timestamp(row.at), row.number)
}

/// Whether the row holds a conversation that the person `resumed` last then:
/// what an earlier release, which reads no row, would not know.
pub(crate) fn holds(row: &Pause, resumed: Option<Order>) -> bool {
    row.holds(now()) && resumed < Some(order(row))
}

/// Gives the core the row, if it `holds`, and says how the conversation stands.
fn apply(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    (row, holds): (&Pause, bool),
) -> Result<Option<(PauseState, String)>, CoreError> {
    let row = PauseRow {
        order: order(row),
        since: Timestamp(row.since),
        until: Timestamp(row.until),
    };
    core.set_pause(now, conv, holds.then_some(row))?;
    Ok(core.pause_state(conv).map(|p| match p {
        Paused::Stopping(what) => (PauseState::Stopping, what),
        Paused::Stopped { mute: true, .. } => (PauseState::Mute, String::new()),
        Paused::Stopped { background, .. } => (PauseState::Stopped, background.join(", ")),
        Paused::Answering { background } => (PauseState::Answering, background.join(", ")),
        Paused::Lifted => (PauseState::Lifted, String::new()),
    }))
}

/// Before the core is served: nothing that waited begins ahead of the row,
/// and nothing has expired in the time that any of them stood.
pub(crate) fn before_serving(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    flag: &Arc<Flag>,
) {
    let asked = flag.clone();
    core.ask_paused(Box::new(move |id, from, to| {
        let key = ConversationKey::new(id.as_str());
        asked.with(|s| s.paused_ms(&key, from.0, to.0))?.ok()
    }));
    if let Some(row) = newest(flag)
        && let Err(e) = apply(core, now, conv, (&row, row.holds(now.0)))
    {
        eprintln!("daimon-entry: the pause of everything was not applied at start: {e}");
    }
}

/// One pass: the row applied, and the answer beside it.
pub(crate) fn pass(handle: &HostHandle, config: &Config, flag: &Flag, seen: &mut Seen) {
    let Some(row) = newest(flag).filter(|row| seen.over.as_ref() != Some(&row.id)) else {
        return;
    };
    let holds = seen.holds(&row, now(), Instant::now());
    let (conv, given) = (ConversationId::new(&config.conversation.id), row.clone());
    let state = match call(handle, move |core, now| {
        apply(core, now, &conv, (&given, holds))
    }) {
        Some(Ok(state)) => state,
        Some(Err(e)) => {
            eprintln!("daimon-entry: the pause of everything waits: {e}");
            return;
        }
        None => return,
    };
    if !holds {
        seen.over = Some(row.id);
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
