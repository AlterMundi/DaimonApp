//! One progress message per turn (#1931). On Telegram the texts a turn
//! completes while it runs stand in one message, each added below the ones
//! before it. Each stays a delivery with its own receipt, and those with the
//! same message id are what the message holds: a restart reads it from
//! there. The answer goes out as a message of its own, and is then taken out
//! of the progress message if it was already there.

use std::collections::{BTreeMap, BTreeSet};

use super::{Core, DeliveryId, Timestamp};
use crate::error::CoreError;
use crate::model::{
    Delivery, DeliveryState, ProgressText, ResolveAction, ReturnAddress, Surface, TurnResult,
    TurnState,
};

/// How long the newest text of a running turn waits before it is shown as
/// progress: a turn that ends within it answers with that text. 98 in 100
/// turns of the test conversations ended within 0.7 s of their last text.
const MAY_BE_LAST_MS: u64 = 700;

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
}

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
}

fn message(d: &Delivery) -> Option<&String> {
    match &d.state {
        DeliveryState::Published { message, .. } => message.as_ref(),
        _ => None,
    }
}

/// The texts one below the other; the pieces of one text as they were.
fn joined(texts: &[&Delivery]) -> String {
    let mut out = String::new();
    for (i, d) in texts.iter().enumerate() {
        if i > 0 && texts[i - 1].said != d.said {
            out.push_str("\n\n");
        }
        out.push_str(&d.text);
    }
    out
}

impl Core {
    /// Whether this may still prove to be the turn's answer: its newest text,
    /// just completed.
    #[must_use]
    pub fn may_be_last(&self, d: &Delivery, now: Timestamp) -> bool {
        d.progress == Some(ProgressText::Stands)
            && now.0.saturating_sub(d.created_at.0) < MAY_BE_LAST_MS
            && (d.turn.as_ref())
                .and_then(|t| self.state.turns.get(t))
                .is_some_and(|t| t.is_live() && d.said.is_some_and(|n| n + 1 == t.messages))
    }

    /// The progress texts of this one's turn at its place, in order.
    fn beside(&self, d: &Delivery) -> Vec<&Delivery> {
        let mut all: Vec<&Delivery> = (self.state.deliveries.values())
            .filter(|x| x.turn == d.turn && x.audience == d.audience)
            .filter(|x| {
                (x.destination.surface, &x.destination.conversation)
                    == (d.destination.surface, &d.destination.conversation)
            })
            .filter(|x| {
                matches!(
                    x.progress,
                    Some(ProgressText::Stands | ProgressText::Moved { .. })
                )
            })
            .collect();
        all.sort_by_key(|x| (x.said, x.part, &x.id));
        all
    }

    /// The write that shows this pending progress text, with those that
    /// follow it and are due too: added to the turn's message where they fit,
    /// otherwise in a new one.
    #[must_use]
    pub fn progress_write(&self, id: &DeliveryId, now: Timestamp) -> Option<ProgressWrite> {
        let d = self.state.deliveries.get(id)?;
        if d.progress != Some(ProgressText::Stands) || d.state != DeliveryState::Pending {
            return None;
        }
        let all = self.beside(d);
        let limit = d.destination.surface.text_limit().unwrap_or(usize::MAX);
        let fits = |texts: &[&Delivery]| joined(texts).encode_utf16().count() <= limit;
        let mut to = message(
            all.iter()
                .rev()
                .find(|x| message(x).is_some())
                .unwrap_or(&d),
        );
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
                && x.progress == Some(ProgressText::Stands)
                && !self.may_be_last(x, now);
            if !due || !fits(&texts) {
                texts.pop();
                break;
            }
            deliveries.push(x.id.clone());
        }
        Some(ProgressWrite {
            deliveries,
            to: d.destination.clone(),
            message: to.cloned(),
            text: joined(&texts),
        })
    }

    /// These texts are being handed to the surface in one write. An edit may
    /// be repeated, a new message may not: what a restart or a lost answer
    /// finds here tells which it was. Committed before the surface call.
    pub fn progress_sending(
        &mut self,
        now: Timestamp,
        ids: &[DeliveryId],
        edits: bool,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            for id in ids {
                core.delivery_transition(now, id, |d, now| match d.state {
                    DeliveryState::Pending => Some(DeliveryState::Sending { since: now, edits }),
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
        message: Option<String>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            (ids.iter()).try_for_each(|id| core.delivery_published(now, id, message.clone()))
        })
    }

    /// They were not written: owed again.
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
            for id in ids {
                core.delivery_unsent(now, id)?;
            }
            let Some(first) = ids.first().and_then(|id| core.state.deliveries.get(id)) else {
                return Ok(());
            };
            let held: Vec<Delivery> = (core.beside(first).into_iter())
                .filter(|x| message(x).is_some_and(|m| m == gone))
                .cloned()
                .collect();
            for mut x in held {
                if x.progress == Some(ProgressText::Stands) {
                    x.state = DeliveryState::Pending;
                } else {
                    x.progress = Some(ProgressText::Gone);
                }
                core.put_delivery(x);
            }
            Ok(())
        })
    }

    /// The surface does not take the edit: these texts are owed as messages
    /// of their own.
    pub fn progress_apart(&mut self, now: Timestamp, ids: &[DeliveryId]) -> Result<(), CoreError> {
        self.run(now, |core| {
            for id in ids {
                core.delivery_unsent(now, id)?;
                if let Some(mut d) = core.state.deliveries.get(id).cloned()
                    && d.progress == Some(ProgressText::Stands)
                {
                    d.progress = None;
                    core.put_delivery(d);
                }
            }
            Ok(())
        })
    }

    /// The answer of a completed turn is a message of its own: what a text
    /// that is its last part becomes, once the turn ends. True when a new
    /// delivery has to carry it.
    pub(crate) fn answer_apart(&mut self, pieces: &mut [Delivery]) -> bool {
        let stands = |d: &Delivery| d.progress == Some(ProgressText::Stands);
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
        if pieces.iter().all(|d| d.state == DeliveryState::Pending) {
            // Not shown yet.
            for d in pieces {
                d.progress = None;
            }
            return false;
        }
        true
    }

    /// This text is the answer, which `to` carries now.
    pub(crate) fn move_out(&mut self, mut d: Delivery, to: DeliveryId) {
        if d.state == DeliveryState::Pending {
            d.state = DeliveryState::Resolved {
                action: ResolveAction::Dismissed,
            };
            d.progress = Some(ProgressText::Gone);
        } else {
            d.progress = Some(ProgressText::Moved { to });
        }
        self.put_delivery(d);
    }

    /// The answers to take out of a progress message, now that their own
    /// message is published.
    #[must_use]
    pub fn progress_removals(&self, surface: Surface) -> Vec<ProgressRemoval> {
        let mut out: BTreeMap<(String, String), ProgressRemoval> = BTreeMap::new();
        let mut seen: BTreeSet<&DeliveryId> = BTreeSet::new();
        for d in (self.state.idx.moved.iter()).filter_map(|id| self.state.deliveries.get(id)) {
            let Some(m) = message(d).filter(|_| d.destination.surface == surface) else {
                continue;
            };
            if seen.contains(&d.id) {
                continue;
            }
            let (moved, left): (Vec<&Delivery>, Vec<&Delivery>) = (self.beside(d).into_iter())
                .filter(|x| message(x) == Some(m))
                .partition(|x| x.progress != Some(ProgressText::Stands));
            seen.extend(moved.iter().map(|x| &x.id));
            let answered = moved.iter().all(|x| match &x.progress {
                Some(ProgressText::Moved { to }) => (self.state.deliveries.get(to))
                    .is_some_and(|a| matches!(a.state, DeliveryState::Published { .. })),
                _ => true,
            });
            if !answered {
                continue;
            }
            out.insert(
                (d.destination.conversation.clone(), m.clone()),
                ProgressRemoval {
                    deliveries: moved.iter().map(|x| x.id.clone()).collect(),
                    to: d.destination.clone(),
                    message: m.clone(),
                    text: (!left.is_empty()).then(|| joined(&left)),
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
                    d.progress = Some(ProgressText::Gone);
                    core.put_delivery(d);
                }
            }
            Ok(())
        })
    }
}
