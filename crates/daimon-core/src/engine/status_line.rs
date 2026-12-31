//! The last line of a turn's progress message (#1931): that the turn works,
//! for how long, and how many tools run. It comes once the turn was quiet for
//! a while, changes seldom, and goes with the next text or with the turn.
//! What says that a message may hold one is written before the message is, so
//! a restart takes it out too.
//!
//! Above that line, and with it, stands the text the turn is writing now: its
//! latest draft. A turn that writes before it completed any text gets its
//! progress message that way; the first text it completes takes the draft's
//! place there. None of it is a delivery.

use super::progress::{MadeOf, joined, message, stands};
use super::{Core, Timestamp};
use crate::error::CoreError;
use crate::ids::TurnId;
use crate::model::{Delivery, DeliveryState, ReturnAddress, StatusLine, Surface, Turn};
use crate::segment::{Cut, ending};

/// Between the texts of a message.
const GAP: &str = "\n\n";
/// Quiet for this long, a turn gets its line.
const QUIET_MS: u64 = 10_000;
/// At most one line written in this time.
const EVERY_MS: u64 = 30_000;

/// One write of a progress message for its last line and the text being
/// written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusWrite {
    /// The turn.
    pub turn: TurnId,
    /// Where the message is.
    pub to: ReturnAddress,
    /// The message to edit; none sends the turn's first one.
    pub message: Option<String>,
    /// All it holds then; empty: it is deleted.
    pub text: String,
    /// The texts it is made of.
    pub made_of: MadeOf,
    /// It has the line then; if not, this takes it out.
    pub shows: bool,
}

/// How a write for the line ended, once it is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusEnd {
    /// The message is as asked.
    Done,
    /// It is a new message, this one.
    Sent(String),
    /// The new message is proven not sent.
    Unsent,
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
        } else if t.compacting.is_some_and(|c| c.until.is_none()) {
            "Compacting"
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
        if on.is_none() && ((t.messages == 0 && t.progress.is_empty()) || !t.is_live() || !due) {
            return None;
        }
        let mut said: Vec<&Delivery> = (self.of_turn(&t.id))
            .filter(|d| d.destination.surface == surface)
            .collect();
        said.sort_by_key(|d| (d.said, d.part, &d.id));
        // A text on its way writes the message itself, and the answer of a
        // turn that ended is there before what was shown of it goes. A late
        // text that a Stop holds may wait for days: this does not.
        let writes = |d: &&Delivery| {
            (stands(d) || !t.is_live())
                && !self.late_text_waits(d)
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
        // One that holds only what is being written is the turn's too.
        let current = (newest.map_or(on, |d| message(d))).filter(|_| t.is_live());
        let shows = on.is_none() || on == current;
        let at = if shows { current } else { on };
        let first = said
            .iter()
            .find(|d| at.is_some() && message(d) == at)
            .copied();
        let (mut text, mut made_of) = match (first, at) {
            (Some(first), Some(at)) => joined(&self.in_message(first, at)),
            _ => <(String, MadeOf)>::default(),
        };
        if shows {
            let writing = self.being_written(t, &said);
            let never = line.and_then(|l| l.never.as_ref());
            let refused = match at {
                Some(at) => never == Some(at),
                // Only what is being written brings a message, once.
                None => never.is_some() || writing.is_none() || !self.config.progress_message,
            };
            if !due || refused || now.0.saturating_sub(self.quiet_since(t, &said).0) < QUIET_MS {
                return None;
            }
            let line = self.status_line(t, now);
            let limit = surface.text_limit().unwrap_or(usize::MAX);
            let units = |s: &str| s.encode_utf16().count();
            let room = limit.saturating_sub(units(&text) + units(&line) + 2 * GAP.len());
            let writing = writing.map(|w| {
                let end = ending(&w, room, "… ");
                // Only its end: which marks are pairs is not known.
                let cut = (end == w).then(Cut::default);
                (end, cut)
            });
            for (piece, cut) in writing.into_iter().chain([(line, Some(Cut::default()))]) {
                if piece.is_empty() {
                    continue;
                }
                if !text.is_empty() {
                    text.push_str(GAP);
                    made_of.push((text.len(), None));
                }
                text.push_str(&piece);
                made_of.push((text.len(), cut));
            }
            if units(&text) > limit {
                return None;
            }
        }
        Some(StatusWrite {
            turn: t.id.clone(),
            to: match (first, at) {
                (Some(first), _) => first.destination.clone(),
                (None, Some(_)) => self.asked_at(t, surface)?,
                // Whose message its model has not read yet hears none of it.
                (None, None) => (self.listeners(t).into_iter())
                    .find_map(|(to, _, _)| (to.surface == surface).then_some(to))?,
            },
            message: at.cloned(),
            text,
            made_of,
            shows,
        })
    }

    /// What the turn is writing now, while it may speak: its latest draft,
    /// without the text it completed before, which some harnesses repeat.
    fn being_written(&self, t: &Turn, said: &[&Delivery]) -> Option<String> {
        let draft = t.progress.last().filter(|_| self.may_speak(t))?;
        let draft = crate::declaration::draft(draft);
        let last = said.iter().filter_map(|d| d.said).max();
        let mut before: Vec<&Delivery> = said.to_vec();
        before.retain(|d| last.is_some() && d.said == last);
        before.dedup_by_key(|d| d.part);
        let rest = draft.strip_prefix(&joined(&before).0).unwrap_or(&draft);
        let rest = rest.trim();
        (!rest.is_empty()).then(|| rest.to_string())
    }

    /// Where the first person of this turn on this surface asked.
    pub(super) fn asked_at(&self, t: &Turn, surface: Surface) -> Option<ReturnAddress> {
        (t.originals.iter().chain(&t.read))
            .filter_map(|o| self.state.originals.get(o))
            .find(|o| o.author.is_human() && o.return_address.surface == surface)
            .map(|o| o.return_address.clone())
    }

    /// The message is about to be given its line, or sent. Committed before
    /// the surface call: from here on it may be there. One that was sent and
    /// never answered cannot be named, so no other is sent for this.
    pub fn status_writing(&mut self, now: Timestamp, w: &StatusWrite) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.set_line(&w.turn, |l| {
                l.at = now;
                l.message.clone_from(&w.message);
                if w.message.is_none() {
                    l.never = Some(String::new());
                }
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
        if w.shows && end == StatusEnd::Done {
            return Ok(());
        }
        self.run(now, |core| {
            core.set_line(&w.turn, |l| match end {
                StatusEnd::Sent(message) => (l.message, l.never) = (Some(message), None),
                StatusEnd::Unsent => l.never = None,
                StatusEnd::Never => {
                    l.message = None;
                    l.never = Some(w.message.clone().unwrap_or_default());
                }
                StatusEnd::Done => l.message = None,
            });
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
