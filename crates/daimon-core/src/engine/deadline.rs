//! The turn deadline and what is left of a turn after it (#1680). The
//! deadline measures silence: any evidence of work from the adapter starts it
//! again, up to a much larger limit for the whole turn. A turn it stops tells
//! its human what happened, with what it had written. Text the native session
//! writes outside any turn is published to the address and the audience of
//! the request that started the work, once, and starts nothing.

use std::collections::BTreeMap;

use super::Core;
use super::turns::{authorized, surface_texts};
use crate::contract::{AdapterEvent, SteerAck};
use crate::ids::{OriginalId, SessionId, Timestamp, TurnId};
use crate::model::{
    Audience, ConsultationState, Delivery, DeliveryKind, EarlyStop, InterruptReason,
    ObligationState, Original, Phase, ResultPart, ReturnAddress, Session, Surface, Turn,
};

impl Core {
    /// When a turn that started then, and shows work now, is asked to stop.
    pub(crate) fn turn_deadline(&self, started: Timestamp) -> Timestamp {
        let silence = self.config.turn_deadline_ms;
        self.now
            .plus(silence)
            .min(started.plus(self.config.turn_max_ms.max(silence)))
    }

    /// An event that shows its turn at work moves the deadline. Kept in
    /// memory, like a draft: a turn never runs across a restart. An
    /// interrupt already requested stands.
    pub(crate) fn saw_work(&mut self, sid: &SessionId, event: &AdapterEvent) {
        let turn = match event {
            AdapterEvent::Prepared { turn }
            | AdapterEvent::Accepted { turn, .. }
            | AdapterEvent::Progress { turn, .. }
            | AdapterEvent::Work { turn, .. }
            | AdapterEvent::ControllerCall {
                turn: Some(turn), ..
            } => turn,
            AdapterEvent::Steered {
                attempt,
                ack: SteerAck::Incorporated,
            } => match self.state.attempts.get(attempt) {
                Some(a) => &a.turn,
                None => return,
            },
            _ => return,
        };
        let Some(mut t) = self
            .state
            .turns
            .get(turn)
            .filter(|t| t.is_live() && &t.session == sid && t.interrupt_requested.is_none())
            .cloned()
        else {
            return;
        };
        t.deadline = self.turn_deadline(t.started_at);
        self.put_turn_volatile(t);
    }

    /// The status of a turn the deadline asked to stop; `None` when a human
    /// or a hold did, or nobody.
    pub(crate) fn past_deadline(&self, turn: &Turn) -> Option<EarlyStop> {
        let Some((at, InterruptReason::Deadline)) = turn.interrupt_requested else {
            return None;
        };
        let silence = self.config.turn_deadline_ms;
        let max = self.config.turn_max_ms.max(silence);
        let reason = if max > silence && turn.started_at.plus(max) <= at {
            format!("the turn reached the limit of {}", span(max))
        } else {
            format!("the turn showed no sign of work for {}", span(silence))
        };
        Some(EarlyStop {
            reason,
            can_continue: true,
            deadline: true,
        })
    }

    /// Where the originals of a stopped turn are told: one entry per
    /// address and audience, with the originals it is for. The return of a
    /// consultation stands for the human original waiting for it.
    fn told_at(
        &self,
        originals: &[OriginalId],
    ) -> BTreeMap<(Surface, String, Audience), (ReturnAddress, Vec<OriginalId>)> {
        let mut groups = BTreeMap::new();
        for o in originals.iter().filter_map(|o| self.state.originals.get(o)) {
            let a = &o.return_address;
            let (_, covers) = groups
                .entry((a.surface, a.conversation.clone(), o.audience.clone()))
                .or_insert_with(|| (a.clone(), Vec::new()));
            covers.push(o.id.clone());
            covers.extend(o.refers_to.clone());
        }
        groups
    }

    /// The deadline stopped this turn: every original it ran for gets what
    /// was written so far and one notice, at its own address and for its own
    /// audience; a consulting conversation gets them as the return.
    pub(crate) fn tell_deadline(
        &mut self,
        turn: &Turn,
        exposed: &[OriginalId],
        parts: &[ResultPart],
        stopped: &EarlyStop,
    ) {
        let mut own = Vec::new();
        for oid in exposed {
            let request = self
                .state
                .originals
                .get(oid)
                .and_then(|o| o.consultation.clone())
                .filter(|cid| {
                    self.state
                        .consultations
                        .get(cid)
                        .is_some_and(|c| &c.request == oid)
                });
            match request {
                Some(cid) => self.consultation_return(&cid, parts, Some(stopped.clone())),
                None => own.push(oid.clone()),
            }
            // The human original a return stands for ends with it.
            let human = self.original(oid).ok().and_then(|o| o.refers_to);
            if let Some(mut h) = human.and_then(|h| self.original(&h).ok()) {
                if let Some(ob) = h.obligation.as_mut() {
                    ob.state = ObligationState::Released;
                }
                let id = h.id.clone();
                self.put_original(h);
                self.force_phase(&id, Phase::Interrupted);
            }
        }
        let mut groups = self.told_at(&own);
        if turn.originals.is_empty()
            && let Some(home) = self.home_address(&turn.conversation)
        {
            // A goal continuation.
            groups.insert(
                (home.surface, home.conversation.clone(), Audience::Everyone),
                (home, Vec::new()),
            );
        }
        for ((_, _, audience), (address, covers)) in groups {
            let visible: Vec<&ResultPart> =
                parts.iter().filter(|p| authorized(p, &audience)).collect();
            if visible.is_empty() {
                self.create_delivery(
                    Some(turn.id.clone()),
                    covers,
                    address,
                    audience,
                    0,
                    1,
                    DeliveryKind::Notice,
                    stopped.notice(false),
                );
            } else {
                // Still consulting: the return brings the answer.
                let kind = if covers.iter().any(|o| self.consulting(o)) {
                    DeliveryKind::Progress
                } else {
                    DeliveryKind::Answer
                };
                // The notice follows the parts (see `deliver_parts`).
                self.deliver_parts(Some(&turn.id), &covers, &address, &audience, kind, &visible);
            }
        }
    }

    fn consulting(&self, oid: &OriginalId) -> bool {
        self.state
            .originals
            .get(oid)
            .and_then(|o| o.obligation.as_ref())
            .is_some_and(|ob| match &ob.state {
                ObligationState::AwaitingConsultation { consultation } => self
                    .state
                    .consultations
                    .get(consultation)
                    .is_some_and(|c| c.state == ConsultationState::Open),
                _ => false,
            })
    }

    /// The worker of a turn stopped at its deadline never reported what the
    /// turn wrote: the latest draft is all there is of it. A draft names no
    /// audience, so it is shown only where the whole turn has one.
    pub(crate) fn deliver_last_draft(&mut self, turn: &Turn, exposed: &[OriginalId]) {
        let Some(draft) = turn.progress.last().filter(|d| !d.trim().is_empty()) else {
            return;
        };
        let groups = self.told_at(exposed);
        if groups.len() != 1 {
            return;
        }
        let part = ResultPart {
            text: draft.clone(),
            audience: None,
        };
        for ((_, _, audience), (address, covers)) in groups {
            self.deliver_parts(
                Some(&turn.id),
                &covers,
                &address,
                &audience,
                DeliveryKind::Progress,
                &[&part],
            );
        }
    }

    /// Text the native session wrote outside any turn: published once, as
    /// its own, to the address and the audience of the request that started
    /// the work.
    pub(crate) fn late_text(
        &mut self,
        session: &Session,
        id: &str,
        turn: Option<&TurnId>,
        text: &str,
    ) {
        let known = self
            .state
            .deliveries
            .values()
            .any(|d| d.late.as_deref() == Some(id));
        if known || text.trim().is_empty() {
            return;
        }
        let conversation = &session.conversation;
        let origin = turn
            .and_then(|t| self.state.turns.get(t))
            .filter(|t| &t.conversation == conversation)
            .or_else(|| self.likely_origin(session))
            .map(|t| t.id.clone());
        let request = origin.as_ref().and_then(|t| self.narrowest_original(t));
        let Some((address, audience)) = request
            .map(|o| (o.return_address.clone(), o.audience.clone()))
            .or_else(|| {
                let home = self.home_address(conversation)?;
                Some((home, Audience::Everyone))
            })
        else {
            return;
        };
        self.count_late_text(conversation);
        let texts = surface_texts(address.surface, text);
        let n = u32::try_from(texts.len()).unwrap_or(u32::MAX);
        for (i, text) in (0..n).zip(texts) {
            let delivery = self.create_delivery(
                origin.clone(),
                Vec::new(),
                address.clone(),
                audience.clone(),
                i,
                n,
                DeliveryKind::Answer,
                text,
            );
            if let Some(mut d) = self.state.deliveries.get(&delivery).cloned() {
                d.conversation = Some(conversation.clone());
                d.late = Some(id.to_string());
                self.put_delivery(d);
            }
        }
    }

    /// The turn an unattributed late text is taken to come from: the
    /// session's latest private one, so that nothing private is shown wider
    /// than it was asked; its latest when none is private.
    fn likely_origin(&self, session: &Session) -> Option<&Turn> {
        self.state
            .turns
            .values()
            .filter(|t| t.session == session.id)
            .max_by_key(|t| {
                let private = self
                    .narrowest_original(&t.id)
                    .is_some_and(|o| o.audience != Audience::Everyone);
                (private, t.started_at)
            })
    }

    /// The turn's latest original, a private one first.
    fn narrowest_original(&self, turn: &TurnId) -> Option<&Original> {
        self.state
            .turns
            .get(turn)?
            .originals
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .max_by_key(|o| (o.audience != Audience::Everyone, o.receipts.reception))
    }

    /// A late text waits while its conversation is stopped or paused by the
    /// loop brake. A handover moves nothing unpublished, so it goes out then.
    pub(crate) fn late_text_waits(&self, d: &Delivery) -> bool {
        d.late.is_some()
            && d.conversation.as_ref().is_some_and(|id| {
                self.state
                    .conversations
                    .get(id)
                    .is_some_and(|c| c.stop.is_some() || c.automatic.paused.is_some())
                    && self.handover_holds(id).is_empty()
            })
    }
}

/// A duration as a person reads it.
fn span(ms: u64) -> String {
    let (n, unit) = match ms {
        7_200_000.. => (ms / 3_600_000, "hour"),
        60_000.. => (ms / 60_000, "minute"),
        _ => (ms.div_ceil(1_000), "second"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}
