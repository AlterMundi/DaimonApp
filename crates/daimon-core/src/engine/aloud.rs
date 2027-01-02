//! What was heard of an answer that was read aloud (#2189): whoever reads it
//! says, for each text, whether it was said whole, not at all, or cut. It is a
//! receipt on that text, and nobody's words: it opens no turn and counts in no
//! limit. The next thing the model reads in the conversation begins with the
//! receipts that came since, once and in the order of the texts. What has no
//! receipt is not known, and is never told as heard.

use std::fmt::Write as _;

use super::Core;
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{AttemptId, ConversationId, DeliveryId, Timestamp, TurnId};
use crate::model::{Aloud, AloudOutcome, AttemptState, Delivery, Turn};

/// What of a text is quoted to name it.
const QUOTED: usize = 80;

fn bare(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn same(a: &AloudOutcome, b: &AloudOutcome) -> bool {
    match (a, b) {
        (AloudOutcome::Cut { text: a }, AloudOutcome::Cut { text: b }) => bare(a) == bare(b),
        _ => a == b,
    }
}

/// Its beginning, in one line.
fn start(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let more = if line.chars().count() > QUOTED {
        "…"
    } else {
        ""
    };
    let start: String = line.chars().take(QUOTED).collect();
    format!("\"{start}{more}\"")
}

/// Its end, in one line.
fn end(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let skipped = line.chars().count().saturating_sub(QUOTED);
    let more = if skipped > 0 { "…" } else { "" };
    let end: String = line.chars().skip(skipped).collect();
    format!("\"{more}{end}\"")
}

impl Core {
    /// Records what was heard of a text that was read aloud; false where that
    /// was recorded already.
    ///
    /// # Errors
    /// No such delivery, another outcome was recorded, or what was heard before
    /// the cut is not its beginning.
    pub fn said_aloud(
        &mut self,
        now: Timestamp,
        id: &DeliveryId,
        outcome: AloudOutcome,
    ) -> Result<bool, CoreError> {
        let d = self.state.deliveries.get(id).cloned();
        let mut d = d.ok_or_else(|| CoreError::UnknownDelivery(id.clone()))?;
        let refused = |why: &str| Err(CoreError::Rejected(why.into()));
        if let AloudOutcome::Cut { text } = &outcome {
            let heard = bare(text);
            if heard.is_empty() || !bare(&d.text).starts_with(&heard) {
                return refused("what was heard is not the beginning of that piece");
            }
        }
        if let Some(was) = &d.aloud {
            return if same(&was.outcome, &outcome) {
                Ok(false)
            } else {
                refused("that piece has another outcome already")
            };
        }
        self.run(now, |core| {
            d.aloud = Some(Aloud {
                outcome,
                at: core.now,
                told: None,
            });
            let state = super::control::delivery_state(&d.state).into();
            core.put_delivery(d);
            core.emit(EventKind::Delivery {
                delivery: id.clone(),
                state,
                by: None,
                reason: None,
            });
            Ok(true)
        })
    }

    /// The receipts of a conversation that its model has not read, for what it
    /// reads now: the beginning of a turn, or of what joins one (`attempt`).
    pub(super) fn aloud_note(
        &mut self,
        conv: &ConversationId,
        turn: &TurnId,
        attempt: Option<&AttemptId>,
    ) -> Option<String> {
        let here = |d: &&Delivery| {
            let of = d.covers.first().and_then(|o| self.state.originals.get(o));
            of.is_some_and(|o| &o.conversation == conv)
        };
        let untold = |a: &Aloud| a.told.as_ref().is_none_or(|t| self.never_read(t));
        let mut news: Vec<Delivery> = (self.state.deliveries.values())
            .filter(|d| d.aloud.as_ref().is_some_and(untold))
            .filter(here)
            .cloned()
            .collect();
        if news.is_empty() {
            return None;
        }
        news.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        let mut note = String::from(
            "[core: what was heard of your answers as they were read aloud here. What is not in a list like this one is not known to have been heard.",
        );
        for mut d in news {
            let Some(aloud) = d.aloud.as_mut() else {
                continue;
            };
            aloud.told = Some((turn.clone(), attempt.cloned()));
            let how = match &aloud.outcome {
                AloudOutcome::Spoken => "said whole".into(),
                AloudOutcome::NotSpoken => "not said".into(),
                AloudOutcome::Cut { text } => format!(
                    "cut, approximately after {} (estimated by time, not transcribed)",
                    end(text)
                ),
            };
            let _ = write!(note, "\n- {}: {how}", start(&d.text));
            self.put_delivery(d);
        }
        note.push(']');
        Some(note)
    }

    /// Whether what carried a receipt proved not to be read, or nobody knows.
    pub(super) fn never_read(&self, (turn, attempt): &(TurnId, Option<AttemptId>)) -> bool {
        let over = !(self.state.turns.get(turn)).is_some_and(Turn::is_live);
        let joined = attempt.as_ref().and_then(|a| self.state.attempts.get(a));
        self.told_nothing(turn)
            || joined.is_some_and(|a| match a.state {
                AttemptState::NotSent => true,
                AttemptState::Incorporated => false,
                _ => over,
            })
    }
}
