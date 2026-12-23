//! The last line of a turn's progress message (#1931): that the turn works,
//! for how long, and how many tools run. It comes once the turn was quiet for
//! a while, changes seldom, and goes with the next text or with the turn.
//! What says that a message may hold one is written before the message is, so
//! a restart takes it out too.

use super::progress::{joined, message, stands};
use super::{Core, Timestamp};
use crate::error::CoreError;
use crate::ids::TurnId;
use crate::model::{Delivery, DeliveryState, ReturnAddress, StatusLine, Surface, Turn};

/// Quiet for this long, a turn gets its line.
const QUIET_MS: u64 = 10_000;
/// At most one line written in this time.
const EVERY_MS: u64 = 30_000;

/// One edit of a progress message for its last line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusWrite {
    /// The turn.
    pub turn: TurnId,
    /// Where the message is.
    pub to: ReturnAddress,
    /// The message.
    pub message: String,
    /// All it holds then.
    pub text: String,
    /// It has the line then; if not, this takes it out.
    pub shows: bool,
}

/// How an edit for the line ended, once it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusEnd {
    /// The message is as asked.
    Done,
    /// The message is gone, or takes no edit: it gets no line any more.
    Never,
}

fn elapsed(ms: u64) -> String {
    let (s, m, h) = (ms / 1_000, ms / 60_000, ms / 3_600_000);
    match (h, m) {
        (0, 0) => format!("{s} s"),
        (0, _) => format!("{m} min"),
        _ => format!("{h} h {:02} min", m % 60),
    }
}

impl Core {
    fn status_line(&self, t: &Turn, now: Timestamp) -> String {
        let state = if t.interrupt_requested.is_some() {
            "Stopping"
        } else {
            "Working"
        };
        let tools = match self.tools.get(&t.id) {
            None | Some(0) => String::new(),
            Some(1) => " · 1 tool running".into(),
            Some(n) => format!(" · {n} tools running"),
        };
        let time = elapsed(now.0.saturating_sub(t.started_at.0));
        format!("{state} · {time}{tools}")
    }

    /// Since when nobody said anything here: neither the turn, nor a person.
    fn quiet_since(&self, t: &Turn, said: &[&Delivery]) -> Timestamp {
        let written = said.iter().filter_map(|d| match &d.state {
            DeliveryState::Published { at, .. } => Some(*at),
            _ => None,
        });
        let waiting = self.state.idx.queued.get(&t.conversation);
        let heard = (t.originals.iter())
            .chain(waiting.into_iter().flatten())
            .filter_map(|o| self.state.originals.get(o))
            .map(|o| o.receipts.reception);
        written.chain(heard).max().unwrap_or(t.started_at)
    }

    /// The edits due now for the lines of the turns: to show one, to renew it
    /// or to take it out.
    #[must_use]
    pub fn status_writes(&self, surface: Surface, now: Timestamp) -> Vec<StatusWrite> {
        let mut turns = self.state.idx.lined.clone();
        turns.extend(self.state.idx.live_turns.iter().cloned());
        (turns.iter())
            .filter_map(|t| self.state.turns.get(t))
            .filter_map(|t| self.status_write(t, surface, now))
            .collect()
    }

    fn status_write(&self, t: &Turn, surface: Surface, now: Timestamp) -> Option<StatusWrite> {
        let line = t.status_line.as_ref();
        let on = line.and_then(|l| l.message.as_ref());
        let due = line.is_none_or(|l| now.0.saturating_sub(l.at.0) >= EVERY_MS);
        if on.is_none() && (t.messages == 0 || !t.is_live() || !due) {
            return None;
        }
        let mut said: Vec<&Delivery> = (self.of_turn(&t.id))
            .filter(|d| d.destination.surface == surface)
            .collect();
        said.sort_by_key(|d| (d.said, d.part, &d.id));
        // A text on its way writes the message itself.
        let writes = |d: &&Delivery| {
            stands(d)
                && matches!(
                    d.state,
                    DeliveryState::Pending | DeliveryState::Sending { .. }
                )
        };
        if said.iter().any(writes) {
            return None;
        }
        let newest = said
            .iter()
            .rev()
            .find(|d| stands(d) && message(d).is_some());
        let current = newest.filter(|_| t.is_live()).and_then(|d| message(d));
        let shows = on.is_none() || on == current;
        let at = if shows { current? } else { on? };
        let first = *said.iter().find(|d| message(d) == Some(at))?;
        let mut text = joined(&self.in_message(first, at));
        if shows {
            if !due
                || line.and_then(|l| l.never.as_ref()) == Some(at)
                || now.0.saturating_sub(self.quiet_since(t, &said).0) < QUIET_MS
            {
                return None;
            }
            text = format!("{text}\n\n{}", self.status_line(t, now));
            if surface
                .text_limit()
                .is_some_and(|n| text.encode_utf16().count() > n)
            {
                return None;
            }
        }
        Some(StatusWrite {
            turn: t.id.clone(),
            to: first.destination.clone(),
            message: at.clone(),
            text,
            shows,
        })
    }

    /// The message is about to be given its line. Committed before the
    /// surface call: from here on it may be there.
    pub fn status_writing(&mut self, now: Timestamp, w: &StatusWrite) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.set_line(&w.turn, |l| {
                l.at = now;
                l.message = Some(w.message.clone());
            });
            Ok(())
        })
    }

    /// The edit has an answer.
    pub fn status_written(
        &mut self,
        now: Timestamp,
        w: &StatusWrite,
        end: StatusEnd,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            if !w.shows || end == StatusEnd::Never {
                core.set_line(&w.turn, |l| {
                    l.message = None;
                    if end == StatusEnd::Never {
                        l.never = Some(w.message.clone());
                    }
                });
            }
            Ok(())
        })
    }

    fn set_line(&mut self, turn: &TurnId, change: impl FnOnce(&mut StatusLine)) {
        if let Some(mut t) = self.state.turns.get(turn).cloned() {
            change(t.status_line.get_or_insert_default());
            self.put_turn(t);
        }
    }

    /// This message of the turn was written without a line, or is gone.
    pub(super) fn line_gone(&mut self, turn: Option<&TurnId>, message: &str) {
        let lined = |t: &Turn| {
            (t.status_line.as_ref()).is_some_and(|l| l.message.as_deref() == Some(message))
        };
        if let Some(turn) = turn.filter(|t| self.state.turns.get(t).is_some_and(lined)) {
            self.set_line(turn, |l| l.message = None);
        }
    }
}
