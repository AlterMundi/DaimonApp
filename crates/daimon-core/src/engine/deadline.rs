//! The turn deadline and what is left of a turn after it (#1680). The
//! deadline measures silence: any evidence of work from the adapter starts it
//! again, up to a much larger limit for the whole turn. A turn it stops tells
//! its human what happened, with what it had written. Text the native session
//! writes outside any turn is published to the address and the audience of
//! the request that started the work, once, and starts nothing; where that
//! request is not certain it is kept, unpublished.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::time::Duration;

use super::Core;
use super::door::{Late, Stage, To};
use super::queue::admission;
use super::turns::authorized;
use crate::contract::{AdapterEvent, SteerAck};
use crate::ids::{ConversationId, Listened, OriginalId, SessionId, Timestamp, TurnId};
use crate::model::{
    Audience, Author, ConsultationState, Delivery, EarlyStop, InterruptReason, KeptText,
    ObligationState, Original, Phase, ResultPart, ReturnAddress, Session, SpeaksTo, Surface,
    TimeOver, Turn, TurnClock, TurnState,
};
use crate::provenance::{Born, Provenance};

/// A place to tell something: the destination and its audience, and the
/// original it is for where each has its own.
type Place = (Surface, String, Audience, Option<OriginalId>);

impl Core {
    /// The date a turn that shows work now is asked to stop, if it falls
    /// silent and the host is not held ([`Core::time_is_over`]).
    pub(crate) fn turn_deadline(&self) -> Timestamp {
        self.now.plus(self.config.turn_deadline_ms)
    }

    /// The host listened to its workers for that long since the last call:
    /// the only thing the listened clock runs on. A time in which the host
    /// was itself held (its disk stalled, the machine slept) is not told, so
    /// it is nobody's silence.
    pub fn host_listened(&mut self, time: Duration) {
        let ms = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        self.listened.0 = self.listened.0.saturating_add(ms);
    }

    /// How long the host has listened since then.
    pub(crate) fn listened_since(&self, at: Listened) -> u64 {
        self.listened.0.saturating_sub(at.0)
    }

    /// A live turn with no moments on the listened clock was last written by
    /// an earlier release, whose dates do not say what was listened: its time
    /// begins whole now. So a version change never cuts a turn, which may
    /// last up to once more its limit for it. Stored with the commit of the
    /// open.
    pub(crate) fn adopt_turns(&mut self) {
        let turns = self.state.turns.values();
        let unknown: Vec<Turn> = turns
            .filter(|t| t.is_live() && t.clock == TurnClock::default())
            .cloned()
            .collect();
        for mut t in unknown {
            t.clock = TurnClock::at(self.listened);
            if let Some((at, _)) = t.interrupt_requested {
                t.clock.stopped = Some(self.listened);
                t.clock.over = self.dated_over(&t, at);
            }
            self.put_turn(t);
        }
    }

    /// Why an earlier release asked a turn to stop at its deadline, where its
    /// row proves it; it only names the cause. That release waited until the
    /// earlier of its last work plus the silence and its start plus the limit,
    /// and kept that date from then on, unless it lost the worker or was
    /// opened again: then the turn is recovering, and the date is a new one
    /// that proves nothing (the clock may have been set back meanwhile).
    fn dated_over(&self, t: &Turn, at: Timestamp) -> Option<TimeOver> {
        let limit = t.started_at.plus(self.turn_max());
        if at < limit {
            return Some(TimeOver::Silence);
        }
        if t.state != TurnState::Running {
            return None;
        }
        match t.deadline.cmp(&limit) {
            Ordering::Less => Some(TimeOver::Silence),
            Ordering::Equal => Some(TimeOver::Limit),
            Ordering::Greater => None,
        }
    }

    /// Which time of a turn is over now: its silence, or else its limit.
    pub(crate) fn over(&self, t: &Turn) -> TimeOver {
        if self.listened_since(t.clock.worked) >= self.config.turn_deadline_ms {
            TimeOver::Silence
        } else {
            TimeOver::Limit
        }
    }

    /// Whether the time of a turn is over: to get ready, or else its silence
    /// or its limit, all of them time the host listened.
    pub(crate) fn time_is_over(&self, t: &Turn) -> bool {
        if t.state == TurnState::Preparing {
            return self.listened_since(t.clock.started) >= self.config.prepare_deadline_ms;
        }
        self.listened_since(t.clock.worked) >= self.config.turn_deadline_ms
            || self.listened_since(t.clock.started) >= self.turn_max()
    }

    /// The limit of a whole turn, never below that of its silence.
    fn turn_max(&self) -> u64 {
        self.config.turn_max_ms.max(self.config.turn_deadline_ms)
    }

    /// An event that shows its turn at work moves the deadline. Kept in
    /// memory, like a draft: after a restart the silence counts anew. An
    /// interrupt already requested stands.
    pub(crate) fn saw_work(&mut self, sid: &SessionId, event: &AdapterEvent) {
        let turn = match event {
            AdapterEvent::Prepared { turn }
            | AdapterEvent::Accepted { turn, .. }
            | AdapterEvent::Progress { turn, .. }
            | AdapterEvent::Message { turn, .. }
            | AdapterEvent::Silent { turn }
            | AdapterEvent::Work { turn, .. }
            | AdapterEvent::ControllerCall {
                turn: Some(turn), ..
            } => turn,
            AdapterEvent::Steered {
                attempt,
                ack: SteerAck::Incorporated,
                ..
            }
            | AdapterEvent::SteerRead { attempt } => match self.state.attempts.get(attempt) {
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
        t.deadline = self.turn_deadline();
        t.clock.worked = self.listened;
        self.put_turn_volatile(t);
    }

    /// The status of a turn the deadline asked to stop; `None` when a human
    /// or a hold did, or nobody.
    pub(crate) fn past_deadline(&self, turn: &Turn) -> Option<EarlyStop> {
        let Some((_, InterruptReason::Deadline)) = turn.interrupt_requested else {
            return None;
        };
        let reason = match turn.clock.over {
            Some(TimeOver::Limit) => {
                format!("the turn reached the limit of {}", span(self.turn_max()))
            }
            Some(TimeOver::Silence) => {
                let silence = span(self.config.turn_deadline_ms);
                format!("the turn showed no sign of work for {silence}")
            }
            None => "the turn reached a time limit".into(),
        };
        Some(EarlyStop {
            reason,
            can_continue: true,
            deadline: true,
        })
    }

    /// Where the originals of a stopped turn are told: one entry per
    /// destination and audience, or per original (`each`), with the
    /// originals it is for. The return of a consultation stands for the
    /// human original waiting for it.
    fn told_at(
        &self,
        originals: &[OriginalId],
        each: bool,
    ) -> BTreeMap<Place, (ReturnAddress, Vec<OriginalId>)> {
        let mut groups = BTreeMap::new();
        for o in originals.iter().filter_map(|o| self.state.originals.get(o)) {
            let a = &o.return_address;
            let about = o.refers_to.as_ref().unwrap_or(&o.id);
            let (_, covers) = groups
                .entry((
                    a.surface,
                    a.conversation.clone(),
                    o.audience.clone(),
                    each.then(|| about.clone()),
                ))
                .or_insert_with(|| (a.clone(), Vec::new()));
            for id in std::iter::once(&o.id).chain(&o.refers_to) {
                if !covers.contains(id) {
                    covers.push(id.clone());
                }
            }
        }
        groups
    }

    /// The deadline stopped this turn: what it wrote so far goes once to each
    /// destination and audience, then every original it ran for gets one
    /// notice at its own full address; a consulting conversation gets both as
    /// the return.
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
                .and_then(|o| self.requested(o));
            match request {
                Some(cid) => {
                    let (state, lines) = self.said_of(&cid, oid, turn, parts);
                    self.answered_for(&cid, turn.for_another);
                    self.consultation_return(
                        &cid,
                        turn,
                        parts,
                        Some(stopped.clone()),
                        state,
                        &lines,
                    );
                }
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
        let mut answers = self.told_at(&own, false);
        let mut notices = self.told_at(&own, true);
        if turn.originals.is_empty()
            && let Some(home) = self.home_address(&turn.conversation)
        {
            // A goal continuation.
            let place = (
                home.surface,
                home.conversation.clone(),
                Audience::Everyone,
                None,
            );
            answers.insert(place.clone(), (home.clone(), Vec::new()));
            notices.insert(place, (home, Vec::new()));
        }
        let written = |audience: &Audience| -> Vec<&ResultPart> {
            parts
                .iter()
                .filter(|p| !p.text.trim().is_empty() && authorized(p, audience))
                .collect()
        };
        for ((_, _, audience, _), (address, covers)) in answers {
            // Still consulting: the return brings the answer.
            let stage = if covers.iter().any(|o| self.consulting(o)) {
                Stage::Interim
            } else {
                Stage::Final
            };
            let to = To {
                address: &address,
                audience: &audience,
                covers: &covers,
                whom: self.answers_whom(turn, &covers),
            };
            let by = Provenance::of(Born::Turn(turn));
            let published = self.deliver_parts(&by, stage, &to, &written(&audience));
            for oid in covers.iter().filter(|_| published) {
                self.publication_receipt(oid);
            }
        }
        if !notices.is_empty() && self.owes_cut(turn) {
            return;
        }
        for ((_, _, audience, _), (address, covers)) in notices {
            let wrote = !written(&audience).is_empty();
            let to = To {
                address: &address,
                audience: &audience,
                covers: &covers,
                whom: self.answers_whom(turn, &covers),
            };
            self.system_notice(Some(&turn.id), &to, stopped.notice(wrote));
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
        let groups = self.told_at(exposed, false);
        if groups.len() != 1 {
            return;
        }
        let part = ResultPart {
            text: draft.clone(),
            audience: None,
        };
        for ((_, _, audience, _), (address, covers)) in groups {
            let to = To {
                address: &address,
                audience: &audience,
                covers: &covers,
                whom: self.answers_whom(turn, &covers),
            };
            let by = Provenance::of(Born::Turn(turn));
            self.deliver_parts(&by, Stage::Unfinished, &to, &[&part]);
        }
    }

    /// Text the native session wrote outside any turn: published once, as
    /// its own, to the request that started the work; kept on the
    /// conversation until that request is certain.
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
        let Some(mut conv) = self.state.conversations.get(conversation).cloned() else {
            return;
        };
        let kept = conv.kept_texts.iter().position(|k| k.id == id);
        let to = self.asked_from(conversation, turn);
        match (kept, &to) {
            (Some(_), None) => return,
            (Some(i), Some(_)) => {
                conv.kept_texts.remove(i);
                self.put_conversation(conv);
            }
            (None, None) => {
                conv.kept_texts.push(KeptText {
                    id: id.to_string(),
                    turn: turn.cloned(),
                    text: text.to_string(),
                    at: self.now,
                });
                self.put_conversation(conv);
                self.count_late_text(conversation);
                self.tell_kept(conversation);
            }
            (None, Some(_)) => self.count_late_text(conversation),
        }
        let Some((address, audience)) = to else {
            return;
        };
        // Whatever turn it is about, none wrote it.
        let about = turn
            .and_then(|t| self.state.turns.get(t)?.project.as_ref())
            .map(|p| p.id.clone())
            .or_else(|| self.project_of(conversation));
        let by = Provenance::of(Born::Apart {
            project: about.as_deref(),
            why: "it was written outside any turn",
        });
        let to = To {
            address: &address,
            audience: &audience,
            covers: &[],
            // Of a turn that goes on nobody can say yet all that it takes.
            whom: (turn.and_then(|t| self.state.turns.get(t)))
                .filter(|t| !t.is_live())
                .map_or(SpeaksTo::Unknown, |t| self.turn_speaks_to(t)),
        };
        let late = Late {
            conversation,
            id,
            turn,
        };
        self.deliver_late(&by, &to, &late, text);
    }

    /// Tells the conversation's human, once per conversation, that a text
    /// was kept and where to read it.
    fn tell_kept(&mut self, conversation: &ConversationId) {
        self.tell_apart(
            conversation,
            &format!("kept:{conversation}"),
            "[A background report was kept and not sent: I cannot tell for certain which request it belongs to. Read it in `kept_texts` of this conversation, at GET /v1/observe of the daimon's entry. Later ones are added there without another notice.]".into(),
        );
    }

    /// Tells a conversation's human, once for each `id`, of something that
    /// ran apart from their requests; it waits like a late text. The delivery
    /// is the record that it was told: with no safe address there is none.
    pub(super) fn tell_apart(&mut self, conversation: &ConversationId, id: &str, text: String) {
        let told = |d: &Delivery| d.late.as_deref() == Some(id);
        if self.state.deliveries.values().any(told) {
            return;
        }
        let Some((address, audience)) = self.kept_told_at(conversation) else {
            return;
        };
        let to = To {
            address: &address,
            audience: &audience,
            covers: &[],
            whom: self.home_speaks_to(conversation),
        };
        let delivery = self.system_notice(None, &to, text);
        let late = Late {
            conversation,
            id,
            turn: None,
        };
        self.mark_late(&delivery, &late);
    }

    /// Where that notice is safe. With something private here the report may
    /// be about it, so it goes only to that human, and only if nobody else
    /// wrote here: to anyone else it would reveal that private work ran. Nobody
    /// writes to a project's conversation: it is told where they are.
    fn kept_told_at(&self, conversation: &ConversationId) -> Option<(ReturnAddress, Audience)> {
        let of = |c: ConversationId| {
            let all = self.state.originals.values();
            all.filter(move |o| o.conversation == c)
        };
        let private = |o: &&Original| matches!(o.audience, Audience::Human { .. });
        let at = self.address_of(conversation);
        if &at != conversation && of(conversation.clone()).any(|o| private(&o)) {
            return None;
        }
        let here = || of(at.clone());
        let Some(private) = here().find(private) else {
            return Some((self.home_address(&at)?, Audience::Everyone));
        };
        let Audience::Human { id: only } = &private.audience else {
            return None;
        };
        let alone = here().all(|o| {
            !matches!(&o.audience, Audience::Human { id } if id != only)
                && !matches!(&o.author, Author::Human { id } if id != only)
        });
        let last = here()
            .filter(|o| alone && o.author.is_human() && o.audience == private.audience)
            .max_by(|a, b| admission(a).cmp(&admission(b)))?;
        let address = ReturnAddress {
            message: None,
            ..last.return_address.clone()
        };
        Some((address, last.audience.clone()))
    }

    /// Where a goal continuation answers: where what it wrote was delivered,
    /// or the conversation's home if all its humans write from one place.
    fn continuation_at(&self, turn: &Turn) -> Option<(ReturnAddress, Audience)> {
        let home = self.home_address(&turn.conversation)?;
        let mut answered = self
            .state
            .deliveries
            .values()
            .filter(|d| d.turn.as_ref() == Some(&turn.id) && d.late.is_none());
        if let Some(first) = answered.next() {
            let (to, audience) = (&first.destination, &first.audience);
            return answered
                .all(|d| &d.destination == to && &d.audience == audience)
                .then(|| (to.clone(), audience.clone()));
        }
        self.state
            .originals
            .values()
            .filter(|o| o.conversation == turn.conversation && o.author.is_human())
            .all(|o| {
                let a = &o.return_address;
                (a.surface, &a.conversation) == (home.surface, &home.conversation)
            })
            .then_some((home, Audience::Everyone))
    }

    /// The one address and audience this turn was asked from, or answers to
    /// as a goal continuation; `None` when the turn is unknown or they are
    /// not certain. Two messages of one place name neither.
    fn asked_from(
        &self,
        conversation: &ConversationId,
        turn: Option<&TurnId>,
    ) -> Option<(ReturnAddress, Audience)> {
        let turn = self.state.turns.get(turn?)?;
        if &turn.conversation != conversation {
            return None;
        }
        let Some(first) = turn.originals.first() else {
            return self.continuation_at(turn);
        };
        let first = self.state.originals.get(first)?;
        let mut address = first.return_address.clone();
        for o in &turn.originals {
            let o = self.state.originals.get(o)?;
            let a = &o.return_address;
            if (a.surface, &a.conversation, &o.audience)
                != (address.surface, &address.conversation, &first.audience)
            {
                return None;
            }
            if a.message != address.message {
                address.message = None;
            }
        }
        (address.surface != Surface::Internal).then(|| (address, first.audience.clone()))
    }

    /// A late text waits while its conversation is stopped or paused by the
    /// loop brake. A handover does not lift that: it waits for it too.
    #[must_use]
    pub fn late_text_waits(&self, d: &Delivery) -> bool {
        d.late.is_some()
            && d.conversation
                .as_ref()
                .and_then(|id| self.state.conversations.get(&self.address_of(id)))
                .is_some_and(|c| c.stop.is_some() || c.automatic.paused.is_some())
    }
}

/// A duration as a person reads it.
pub(super) fn span(ms: u64) -> String {
    let (n, unit) = match ms {
        7_200_000.. => (ms / 3_600_000, "hour"),
        60_000.. => (ms / 60_000, "minute"),
        _ => (ms.div_ceil(1_000), "second"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}
