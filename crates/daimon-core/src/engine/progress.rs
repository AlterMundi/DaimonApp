//! One progress message per turn (#1931). On Telegram the texts a turn
//! completes while it runs stand in one message, each added below the ones
//! before it. Each stays a delivery with its own receipt, and those with the
//! same message id are what the message holds: a restart reads it from
//! there. The answer goes out as a message of its own, and is then taken out
//! of the progress message if it was already there.

use std::collections::{BTreeMap, BTreeSet};

use super::control::settle_progress;
use super::{Core, DeliveryId, Timestamp};
use crate::error::CoreError;
use crate::ids::{OriginalId, TurnId};
use crate::model::{
    Delivery, DeliveryState, ProgressText, ReturnAddress, Surface, Turn, TurnResult, TurnState,
};
use crate::segment::Cut;

/// How long a text of a running turn waits before it is shown as progress: a
/// turn that ends within it answers with its last text, and those that come
/// together are one write.
const PROGRESS_WAITS_MS: u64 = 2_000;

/// One write of a progress message: these texts, together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressWrite {
    /// The texts it adds.
    pub deliveries: Vec<DeliveryId>,
    /// Where the message is.
    pub to: ReturnAddress,
    /// The message to edit; none begins a new one.
    pub message: Option<String>,
    /// All it holds then.
    pub text: String,
    /// The texts it is made of.
    pub made_of: MadeOf,
}

/// Where each of the texts ends that a message is made of, and how it was cut
/// out of its own ([`Delivery::cut`]): one has no mark of another's.
pub type MadeOf = Vec<(usize, Option<Cut>)>;

/// Answers that also stand in a progress message, to be taken out of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressRemoval {
    /// The texts to take out.
    pub deliveries: Vec<DeliveryId>,
    /// Where the message is.
    pub to: ReturnAddress,
    /// The message.
    pub message: String,
    /// What is left in it; none deletes it.
    pub text: Option<String>,
    /// The texts that is made of.
    pub made_of: MadeOf,
}

pub(super) fn message(d: &Delivery) -> Option<&String> {
    match &d.state {
        DeliveryState::Published { message, .. } => message.as_ref(),
        _ => None,
    }
}

/// Whether it is in the progress message, or to be added to it.
pub(super) const fn stands(d: &Delivery) -> bool {
    matches!(
        d.progress,
        Some(ProgressText::Stands | ProgressText::Tried { .. } | ProgressText::Opens)
    )
}

/// The texts one below the other; the pieces of one text as they were.
pub(super) fn joined(texts: &[&Delivery]) -> (String, MadeOf) {
    let (mut out, mut made_of) = (String::new(), Vec::new());
    for (i, d) in texts.iter().enumerate() {
        if i > 0 && texts[i - 1].said != d.said {
            out.push_str("\n\n");
            made_of.push((out.len(), None));
        }
        out.push_str(&d.text);
        made_of.push((out.len(), d.cut()));
    }
    (out, made_of)
}

impl Core {
    /// Whether this progress text is not due yet.
    #[must_use]
    pub fn progress_waits(&self, d: &Delivery, now: Timestamp) -> bool {
        stands(d)
            && now.0.saturating_sub(d.created_at.0) < PROGRESS_WAITS_MS
            && (d.turn.as_ref())
                .and_then(|t| self.state.turns.get(t))
                .is_some_and(Turn::is_live)
    }

    /// Whether it may still prove to be the turn's answer too: its newest text.
    fn may_be_last(&self, d: &Delivery, now: Timestamp) -> bool {
        self.progress_waits(d, now)
            && (d.turn.as_ref())
                .and_then(|t| self.state.turns.get(t))
                .is_some_and(|t| d.said.is_some_and(|n| n + 1 == t.messages))
    }

    /// The deliveries of a turn, never by going over all there are.
    pub(super) fn of_turn(&self, turn: &TurnId) -> impl Iterator<Item = &Delivery> {
        (self.state.idx.of_turn.get(turn).into_iter().flatten())
            .filter_map(|id| self.state.deliveries.get(id))
    }

    /// The progress texts of this one's turn at its place, in order.
    fn beside(&self, d: &Delivery) -> Vec<&Delivery> {
        let mut all: Vec<&Delivery> = (d.turn.iter())
            .flat_map(|t| self.of_turn(t))
            .filter(|x| x.audience == d.audience)
            .filter(|x| {
                (x.destination.surface, &x.destination.conversation)
                    == (d.destination.surface, &d.destination.conversation)
            })
            .filter(|x| stands(x) || matches!(x.progress, Some(ProgressText::Moved { .. })))
            .collect();
        all.sort_by_key(|x| (x.said, x.part, &x.id));
        all
    }

    /// The message of this text's turn that shows only what was being written
    /// ([`super::status_line`]): the text goes there.
    fn only_writing(&self, d: &Delivery) -> Option<&String> {
        let turn = d.turn.as_ref()?;
        let t = self.state.turns.get(turn)?;
        let at = t.status_line.as_ref()?.message.as_ref()?;
        let place = self.asked_at(t, d.destination.surface)?;
        (place.conversation == d.destination.conversation
            && !self.of_turn(turn).any(|x| message(x) == Some(at)))
        .then_some(at)
    }

    /// What this message holds of the turn's texts, in order.
    pub(super) fn in_message(&self, d: &Delivery, at: &String) -> Vec<&Delivery> {
        let mut all = self.beside(d);
        all.retain(|x| message(x) == Some(at));
        all
    }

    /// The write that shows this pending progress text, with those that
    /// follow it, save one that may be the answer: added to the turn's message where they fit,
    /// otherwise in a new one.
    #[must_use]
    pub fn progress_write(&self, id: &DeliveryId, now: Timestamp) -> Option<ProgressWrite> {
        let d = self.state.deliveries.get(id)?;
        if !stands(d) || d.state != DeliveryState::Pending {
            return None;
        }
        let all = self.beside(d);
        let limit = d.destination.surface.text_limit().unwrap_or(usize::MAX);
        let fits = |texts: &[&Delivery]| joined(texts).0.encode_utf16().count() <= limit;
        let mut to = (all.iter().rev().find_map(|x| message(x)))
            .or_else(|| self.only_writing(d))
            .filter(|_| d.progress != Some(ProgressText::Opens));
        let mut texts: Vec<&Delivery> = (all.iter().copied())
            .filter(|x| to.is_some() && message(x) == to)
            .collect();
        texts.push(d);
        if to.is_some() && !fits(&texts) {
            to = None;
            texts = vec![d];
        }
        let mut deliveries = vec![d.id.clone()];
        for x in all.iter().skip_while(|x| x.id != d.id).skip(1) {
            texts.push(x);
            let due = x.state == DeliveryState::Pending
                && stands(x)
                && x.progress != Some(ProgressText::Opens)
                && !self.may_be_last(x, now);
            if !due || !fits(&texts) {
                texts.pop();
                break;
            }
            deliveries.push(x.id.clone());
        }
        let (text, made_of) = joined(&texts);
        Some(ProgressWrite {
            deliveries,
            to: d.destination.clone(),
            message: to.cloned(),
            text,
            made_of,
        })
    }

    /// These texts are being handed to the surface in one write. An edit may
    /// be repeated, a new message may not: what a restart or a lost answer
    /// finds here tells which it was. Committed before the surface call.
    pub fn progress_sending(
        &mut self,
        now: Timestamp,
        ids: &[DeliveryId],
        edits: Option<&str>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            for id in ids {
                core.delivery_transition(now, id, |d, now| match d.state {
                    DeliveryState::Pending => Some(DeliveryState::Sending {
                        since: now,
                        edits: edits.map(str::to_string),
                    }),
                    _ => None,
                })?;
            }
            Ok(())
        })
    }

    /// They stand in this message now.
    pub fn progress_published(
        &mut self,
        now: Timestamp,
        ids: &[DeliveryId],
        message: Option<&str>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            if let (Some(first), Some(message)) = (ids.first(), message) {
                let turn = (core.state.deliveries.get(first)).and_then(|d| d.turn.clone());
                core.line_gone(turn.as_ref(), message);
            }
            (ids.iter())
                .try_for_each(|id| core.delivery_published(now, id, message.map(str::to_string)))
        })
    }

    /// They were not written, or nobody knows whether an edit was: owed again.
    pub fn progress_unsent(&mut self, now: Timestamp, ids: &[DeliveryId]) -> Result<(), CoreError> {
        self.run(now, |core| {
            (ids.iter()).try_for_each(|id| core.delivery_unsent(now, id))
        })
    }

    /// Their new message may have arrived.
    pub fn progress_unacknowledged(
        &mut self,
        now: Timestamp,
        ids: &[DeliveryId],
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            (ids.iter()).try_for_each(|id| core.delivery_unacknowledged(now, id))
        })
    }

    /// The message to edit is gone from the surface: all it held is owed
    /// again, and goes out whole in one new message.
    pub fn progress_gone(
        &mut self,
        now: Timestamp,
        ids: &[DeliveryId],
        gone: &str,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.not_added(now, ids, false)?;
            let Some(first) = ids.first().and_then(|id| core.state.deliveries.get(id)) else {
                return Ok(());
            };
            let turn = first.turn.clone();
            let held: Vec<Delivery> = (core.beside(first).into_iter())
                .filter(|x| message(x).is_some_and(|m| m == gone))
                .cloned()
                .collect();
            for mut x in held {
                if stands(&x) {
                    x.progress = Some(ProgressText::Stands);
                    x.state = DeliveryState::Pending;
                } else {
                    x.progress = Some(ProgressText::Gone);
                }
                core.put_delivery(x);
            }
            core.line_gone(turn.as_ref(), gone);
            Ok(())
        })
    }

    /// The surface does not take the edit: these texts begin a new message.
    pub fn progress_refused(
        &mut self,
        now: Timestamp,
        ids: &[DeliveryId],
    ) -> Result<(), CoreError> {
        self.run(now, |core| core.not_added(now, ids, true))
    }

    /// These texts are proven not to be in the message they were to be added
    /// to: owed again, the first of them in a new message if it `opens` one.
    fn not_added(
        &mut self,
        now: Timestamp,
        ids: &[DeliveryId],
        opens: bool,
    ) -> Result<(), CoreError> {
        for (n, id) in ids.iter().enumerate() {
            self.delivery_unsent(now, id)?;
            let Some(mut d) = self.state.deliveries.get(id).cloned() else {
                continue;
            };
            if stands(&d) {
                d.progress = Some(if opens && n == 0 {
                    ProgressText::Opens
                } else {
                    ProgressText::Stands
                });
            } else {
                d.progress = Some(ProgressText::Gone);
            }
            self.put_delivery(d);
        }
        Ok(())
    }

    /// The answer of a completed turn is a message of its own: what a text
    /// that is its last part becomes, once the turn ends. True when a new
    /// delivery has to carry it.
    pub(crate) fn answer_apart(&mut self, pieces: &mut [Delivery]) -> bool {
        let completed = pieces
            .first()
            .and_then(|d| d.turn.as_ref())
            .is_some_and(|t| {
                matches!(
                    self.state.turns.get(t).map(|t| &t.state),
                    Some(TurnState::Finished {
                        result: TurnResult::Completed { .. },
                        ..
                    })
                )
            });
        // One nobody can tell arrived is never sent again by itself, and one
        // whose message is not known cannot be taken out of it.
        let unsure = pieces.iter().any(|d| {
            matches!(
                d.state,
                DeliveryState::Uncertain { .. }
                    | DeliveryState::Resolved { .. }
                    | DeliveryState::Published { message: None, .. }
            )
        });
        if !completed || unsure || !pieces.iter().all(stands) {
            return false;
        }
        let tried = |d: &Delivery| matches!(d.progress, Some(ProgressText::Tried { .. }));
        if pieces
            .iter()
            .all(|d| d.state == DeliveryState::Pending && !tried(d))
        {
            // Not shown yet.
            for d in pieces {
                d.progress = None;
            }
            return false;
        }
        true
    }

    /// The number the first text gets that a turn with a progress message
    /// completed and only its outcome brought: it goes on there. None when a
    /// message sent meanwhile has no answer yet, which nobody can tell apart
    /// then: each is a message of its own.
    pub(crate) fn progress_goes_on(
        &self,
        turn: &TurnId,
        covers: &[OriginalId],
        said: &[Vec<Delivery>],
    ) -> Option<u32> {
        let owed = (covers.iter()).any(|o| self.steered(turn, o) && !self.told(turn, o, true));
        let last = said.last()?.first()?.said?;
        (!owed && said.iter().flatten().any(stands)).then(|| last.saturating_add(1))
    }

    /// This text of an outcome stands in the turn's progress message.
    pub(crate) fn goes_on(&mut self, id: &DeliveryId, number: u32) {
        if let Some(mut d) = self.state.deliveries.get(id).cloned() {
            d.said = Some(number);
            d.progress = Some(ProgressText::Stands);
            self.put_delivery(d);
        }
    }

    /// This text is the answer, which `to` carries now.
    pub(crate) fn move_out(&mut self, mut d: Delivery, to: DeliveryId) {
        let was = match d.progress.take() {
            // Perhaps there: taken out like one that is.
            Some(ProgressText::Tried { message }) if d.state == DeliveryState::Pending => {
                DeliveryState::Sending {
                    since: self.now,
                    edits: Some(message),
                }
            }
            _ => d.state.clone(),
        };
        d.progress = Some(ProgressText::Moved { to });
        settle_progress(&mut d, was, self.now);
        self.put_delivery(d);
    }

    /// Keeps [`Core::to_take_out`] with a delivery that changed: a text that
    /// moved, or the answer that carries it.
    pub(super) fn see_taken_out(&mut self, id: &DeliveryId) {
        let mut texts: Vec<DeliveryId> = (self.state.idx.moved.get(id).into_iter().flatten())
            .cloned()
            .collect();
        texts.push(id.clone());
        for text in texts {
            let due = (self.state.deliveries.get(&text)).is_some_and(|d| {
                message(d).is_some()
                    && matches!(&d.progress, Some(ProgressText::Moved { to })
                        if (self.state.deliveries.get(to))
                            .is_some_and(|a| matches!(a.state, DeliveryState::Published { .. })))
            });
            if due {
                self.to_take_out.insert(text);
            } else {
                self.to_take_out.remove(&text);
            }
        }
    }

    /// The same for all there are, when the core opens.
    pub(super) fn see_all_taken_out(&mut self) {
        self.to_take_out.clear();
        let answers: Vec<DeliveryId> = self.state.idx.moved.keys().cloned().collect();
        for answer in answers {
            self.see_taken_out(&answer);
        }
    }

    /// A person settled an answer that may not have arrived: what the
    /// progress message holds of it stays there.
    pub(super) fn stays_in_progress(&mut self, answer: &DeliveryId) {
        let texts = self.state.idx.moved.get(answer).cloned();
        for id in texts.into_iter().flatten() {
            if let Some(mut d) = self.state.deliveries.get(&id).cloned() {
                d.progress = Some(ProgressText::Stands);
                self.put_delivery(d);
            }
        }
    }

    /// The answers to take out of a progress message, now that their own
    /// message is published.
    #[must_use]
    pub fn progress_removals(&self, surface: Surface) -> Vec<ProgressRemoval> {
        let mut out: BTreeMap<(String, String), ProgressRemoval> = BTreeMap::new();
        let mut seen: BTreeSet<&DeliveryId> = BTreeSet::new();
        for d in (self.to_take_out.iter()).filter_map(|id| self.state.deliveries.get(id)) {
            let Some(m) = message(d).filter(|_| d.destination.surface == surface) else {
                continue;
            };
            if seen.contains(&d.id) {
                continue;
            }
            let (moved, left): (Vec<&Delivery>, Vec<&Delivery>) = (self.beside(d).into_iter())
                .filter(|x| message(x) == Some(m))
                .partition(|x| self.to_take_out.contains(&x.id));
            seen.extend(moved.iter().map(|x| &x.id));
            let (text, made_of) = joined(&left);
            out.insert(
                (d.destination.conversation.clone(), m.clone()),
                ProgressRemoval {
                    deliveries: moved.iter().map(|x| x.id.clone()).collect(),
                    to: d.destination.clone(),
                    message: m.clone(),
                    text: (!left.is_empty()).then_some(text),
                    made_of,
                },
            );
        }
        out.into_values().collect()
    }

    /// They stand in no progress message any more.
    pub fn progress_removed(
        &mut self,
        now: Timestamp,
        ids: &[DeliveryId],
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            for id in ids {
                if let Some(mut d) = core.state.deliveries.get(id).cloned() {
                    if let Some(m) = message(&d).cloned() {
                        core.line_gone(d.turn.as_ref(), &m);
                    }
                    d.progress = Some(ProgressText::Gone);
                    core.put_delivery(d);
                }
            }
            Ok(())
        })
    }
}
