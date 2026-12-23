//! Words on time (#1687). A message the harness completes while its turn runs
//! is delivered at once to the people who wrote in that turn, each at their
//! own address and audience; the end of the turn delivers only the rest
//! (`Core::deliver_parts`). Work that goes on without any words for a person
//! is told to them once, by the system.

use super::Core;
use super::turns::{authorized, surface_texts};
use crate::contract::SteerAck;
use crate::ids::{AttemptId, OriginalId, SessionId, TurnId};
use crate::model::{
    AttemptState, AttemptVia, Audience, Delivery, DeliveryKind, Original, Phase, ProgressText,
    ResultPart, ReturnAddress, Surface, Turn, TurnState,
};

/// The notice for a correction the turn's answer was written before.
const NOT_READ: &str = "[System: the answer was written before your message was read, so it has no answer. The conversation goes on: ask again if you still need it.]";

/// The notice for a message that work goes on for without words.
const NO_WORDS: &str =
    "[System: your message arrived and is being worked on, but there is no answer to it yet.]";

impl Core {
    /// The running turn of this session, while it may still speak: not once
    /// it was asked to stop (by a Stop, a hold or its deadline). Its outcome
    /// then says what is left to tell.
    fn speaking(&self, sid: &SessionId, turn: &TurnId) -> Option<Turn> {
        let t = self.state.turns.get(turn)?;
        (&t.session == sid && self.may_speak(t)).then(|| t.clone())
    }

    /// The same for what is only shown: a stopped turn shows no draft.
    pub(crate) fn may_speak(&self, t: &Turn) -> bool {
        t.state == TurnState::Running
            && t.interrupt_requested.is_none()
            && !self.held(&t.conversation, &t.session)
            && self
                .state
                .conversations
                .get(&t.conversation)
                .is_some_and(|c| c.stop.is_none())
    }

    /// Where the people of a turn read it: one entry per destination and
    /// audience, with their originals. What modules, conversations and
    /// returns of consultations asked is not told before the turn ends. A
    /// steer counts from the moment its model read it, where the adapter
    /// tells that (#1795): before, the turn's words were written without it.
    fn listeners(&self, turn: &Turn) -> Vec<(ReturnAddress, Audience, Vec<OriginalId>)> {
        let mut out: Vec<(ReturnAddress, Audience, Vec<OriginalId>)> = Vec::new();
        for o in turn
            .originals
            .iter()
            .filter(|o| !turn.unread.contains(o))
            .chain(turn.read.iter().filter(|o| !turn.originals.contains(o)))
            .filter_map(|o| self.state.originals.get(o))
            .filter(|o| o.author.is_human() && o.return_address.surface != Surface::Internal)
            .filter(|o| matches!(o.phase, Phase::Submitting | Phase::Accepted))
        {
            let a = &o.return_address;
            match out.iter_mut().find(|(to, audience, _)| {
                (to.surface, &to.conversation) == (a.surface, &a.conversation)
                    && audience == &o.audience
            }) {
                Some((_, _, covers)) => covers.push(o.id.clone()),
                None => out.push((a.clone(), o.audience.clone(), vec![o.id.clone()])),
            }
        }
        out
    }

    /// What this turn already told these originals, in words or by a notice
    /// (`words`: in words only).
    pub(crate) fn told(&self, turn: &TurnId, original: &OriginalId, words: bool) -> bool {
        self.state.deliveries.values().any(|d| {
            d.turn.as_ref() == Some(turn)
                && d.covers.contains(original)
                && (d.said.is_some() || (!words && d.kind == DeliveryKind::Notice))
        })
    }

    /// Whether this original was sent while the turn ran.
    pub(crate) fn steered(&self, turn: &TurnId, original: &OriginalId) -> bool {
        (self.state.attempts.values())
            .any(|a| &a.turn == turn && &a.original == original && a.via == AttemptVia::Steer)
    }

    /// The running turn of this attempt, in this session.
    fn attempt_turn(&self, sid: &SessionId, attempt: &AttemptId) -> Option<(Turn, OriginalId)> {
        let a = self.state.attempts.get(attempt)?;
        let t = self.state.turns.get(&a.turn)?;
        (&t.session == sid && t.state == TurnState::Running)
            .then(|| (t.clone(), a.original.clone()))
    }

    /// An answer that incorporates this attempt now, and whose model did not
    /// read it before (#1795).
    pub(crate) fn unread_after(&self, attempt: &AttemptId, ack: SteerAck) -> bool {
        let Some(a) = self.state.attempts.get(attempt) else {
            return false;
        };
        let fresh = !matches!(a.state, AttemptState::Incorporated | AttemptState::NotSent);
        let read = (self.state.turns.get(&a.turn)).is_some_and(|t| t.read.contains(&a.original));
        ack == SteerAck::Incorporated && fresh && !read
    }

    /// The harness took a steer that its model has not read yet: the turn's
    /// words do not answer it until it does (#1795).
    /// Also where the answer comes after the turn's end: that answer then
    /// does not answer it (#1795 review r6). Called before the answer is
    /// applied.
    pub(crate) fn taken_unread(&mut self, sid: &SessionId, attempt: &AttemptId) {
        let Some(a) = self.state.attempts.get(attempt) else {
            return;
        };
        let oid = a.original.clone();
        let Some(mut t) = self.state.turns.get(&a.turn).cloned() else {
            return;
        };
        if &t.session == sid && !t.unread.contains(&oid) {
            t.unread.push(oid);
            self.put_turn(t);
        }
    }

    /// Whether this result answers this original: one that the harness took
    /// unread, or whose model read it, is answered only by a part written
    /// after that read (#1795 review r6). A part delivered while the turn
    /// ran is of the moment it was completed; one that was not delivered
    /// then came at the end.
    pub(crate) fn answers_it(&self, turn: &Turn, parts: &[ResultPart], o: &Original) -> bool {
        if turn.unread.contains(&o.id) {
            return false;
        }
        let Some(mark) = (turn.heard.iter())
            .find(|(h, _)| h == &o.id)
            .map(|(_, m)| *m)
        else {
            return true;
        };
        let mut before: Vec<Vec<String>> = self
            .said(&turn.id, &o.return_address, &o.audience)
            .into_iter()
            .filter(|m| m.first().and_then(|d| d.said).is_some_and(|n| n < mark))
            .map(|m| m.into_iter().map(|d| d.text).collect())
            .collect();
        parts
            .iter()
            .filter(|p| authorized(p, &o.audience))
            .any(|p| {
                let texts = surface_texts(o.return_address.surface, &p.text);
                if texts.iter().all(|t| t.trim().is_empty()) {
                    return false;
                }
                match before.iter().position(|m| *m == texts) {
                    Some(i) => {
                        before.remove(i);
                        false
                    }
                    None => true,
                }
            })
    }

    /// A correction no part of the result answered: written before its model
    /// read it. Its obligation stays open and visible, as for a result with
    /// nothing for its audience.
    pub(crate) fn not_read_in_time(&mut self, o: &Original, turn: &TurnId) {
        self.force_phase(&o.id, Phase::Unanswered { turn: turn.clone() });
        if o.author.is_human() {
            self.notice(
                Some(&o.conversation),
                o.return_address.clone(),
                vec![o.id.clone()],
                NOT_READ.into(),
            );
        }
    }

    /// The model read a steer, before or after its answer: from now the
    /// turn's words and notices answer its original (#1795).
    pub(crate) fn steer_read(&mut self, sid: &SessionId, attempt: &AttemptId) {
        let Some(state) = self.state.attempts.get(attempt).map(|a| a.state) else {
            return;
        };
        let Some((mut t, oid)) = self.attempt_turn(sid, attempt) else {
            return;
        };
        let changed = match state {
            AttemptState::Incorporated => {
                let before = t.unread.len();
                t.unread.retain(|o| o != &oid);
                t.unread.len() != before
            }
            AttemptState::NotSent => false,
            _ if t.read.contains(&oid) || t.originals.contains(&oid) => false,
            _ => {
                t.read.push(oid.clone());
                true
            }
        };
        if changed {
            // Only what the turn completes from now may answer it.
            if !t.heard.iter().any(|(h, _)| h == &oid) {
                t.heard.push((oid, t.messages));
            }
            self.put_turn(t);
        }
    }

    /// The messages this turn delivered to a place while it ran, in order,
    /// each with its pieces.
    pub(crate) fn said(
        &self,
        turn: &TurnId,
        to: &ReturnAddress,
        audience: &Audience,
    ) -> Vec<Vec<Delivery>> {
        let mut all: Vec<&Delivery> = self
            .state
            .deliveries
            .values()
            .filter(|d| d.turn.as_ref() == Some(turn) && d.said.is_some())
            .filter(|d| {
                (d.destination.surface, &d.destination.conversation)
                    == (to.surface, &to.conversation)
                    && &d.audience == audience
            })
            .collect();
        all.sort_by(|a, b| (a.said, a.part, &a.id).cmp(&(b.said, b.part, &b.id)));
        all.chunk_by(|a, b| a.said == b.said)
            .map(|m| m.iter().map(|d| (*d).clone()).collect())
            .collect()
    }

    /// The harness completed a message of a running turn. It becomes a
    /// delivery in this same commit. Where nobody waits for it, or the
    /// adapter names the audience of each part only in the outcome, it stays
    /// a draft and the end of the turn delivers it.
    pub(crate) fn message(&mut self, sid: &SessionId, tid: &TurnId, number: u32, text: String) {
        if let Some(mut t) = (self.state.turns.get(tid).cloned())
            .filter(|t| &t.session == sid && t.messages <= number)
        {
            t.messages = number.saturating_add(1);
            self.put_turn_volatile(t);
        }
        let known = |core: &Self| {
            core.state
                .deliveries
                .values()
                .any(|d| d.turn.as_ref() == Some(tid) && d.said == Some(number))
        };
        let listeners = match self.speaking(sid, tid) {
            Some(turn) if !self.link(sid).caps().part_audiences => self.listeners(&turn),
            _ => Vec::new(),
        };
        if listeners.is_empty() {
            return self.draft(sid, tid, text);
        }
        if known(self) {
            return;
        }
        for (mut to, audience, covers) in listeners {
            // It replies to the first of them that no words answered yet (a
            // notice of the system is no answer).
            let first = covers.iter().find(|o| !self.told(tid, o, true));
            if let Some(o) = first.and_then(|o| self.state.originals.get(o)) {
                to.message.clone_from(&o.return_address.message);
            }
            // What answers a message sent during the turn is a message of its
            // own; any other text stands in the turn's progress message
            // (#1931).
            let progress = (self.config.progress_message
                && to.surface == Surface::Telegram
                && !first.is_some_and(|o| self.steered(tid, o)))
            .then_some(ProgressText::Stands);
            let texts = surface_texts(to.surface, &text);
            if texts.iter().all(|t| t.trim().is_empty()) {
                continue;
            }
            let n = u32::try_from(texts.len()).unwrap_or(u32::MAX);
            for (i, text) in (0..n).zip(texts) {
                let id = self.create_delivery(
                    Some(tid.clone()),
                    covers.clone(),
                    to.clone(),
                    audience.clone(),
                    i,
                    n,
                    DeliveryKind::Progress,
                    text,
                );
                if let Some(mut d) = self.state.deliveries.get(&id).cloned() {
                    d.said = Some(number);
                    d.progress.clone_from(&progress);
                    self.put_delivery(d);
                }
            }
        }
        // It is no draft any more.
        if let Some(mut t) = self.state.turns.get(tid).cloned() {
            t.progress.clear();
            self.put_turn_volatile(t);
        }
    }

    /// Work goes on for a person who had no words: one notice of the system
    /// for each message that this turn told nothing yet.
    pub(crate) fn silent(&mut self, sid: &SessionId, tid: &TurnId) {
        let Some(turn) = self.speaking(sid, tid) else {
            return;
        };
        for (mut to, audience, mut covers) in self.listeners(&turn) {
            covers.retain(|o| !self.told(tid, o, false));
            let Some(o) = covers.first().and_then(|o| self.state.originals.get(o)) else {
                continue;
            };
            to.message.clone_from(&o.return_address.message);
            self.create_delivery(
                Some(tid.clone()),
                covers,
                to,
                audience,
                0,
                1,
                DeliveryKind::Notice,
                NO_WORDS.into(),
            );
        }
    }
}
