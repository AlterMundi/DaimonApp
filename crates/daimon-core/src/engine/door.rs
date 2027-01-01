//! The one place where what leaves for a person is made (#1914).
//!
//! Work (a text, a file) needs its [`Provenance`] and says whether it is the
//! end of it ([`Stage`]); the core's own words are a notice
//! ([`Core::system_notice`]). Where a finished piece of work is not known to
//! be current with its project, its person is told so here, once, and nowhere
//! else: no caller decides it, and none can deliver without saying what the
//! decision needs.

use super::Core;
use super::turns::surface_texts;
use crate::events::EventKind;
use crate::ids::{ConversationId, DeliveryId, OriginalId, TurnId};
use crate::model::{
    Audience, Delivery, DeliveryKind, DeliveryState, ProgressText, ResultPart, ReturnAddress,
    SpeaksTo, Surface, TurnFile,
};
use crate::provenance::Provenance;
use crate::segment::{Cut, Piece};

/// Whether what is given ends the work it comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// It is the work's result.
    Final,
    /// The work goes on: its result comes later.
    Interim,
    /// What there is of a work that was cut: shown as progress, and nothing
    /// follows it.
    Unfinished,
}

impl Stage {
    fn kind(self) -> DeliveryKind {
        match self {
            Self::Final => DeliveryKind::Answer,
            Self::Interim | Self::Unfinished => DeliveryKind::Progress,
        }
    }
}

/// To whom, and what it answers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct To<'a> {
    pub address: &'a ReturnAddress,
    pub audience: &'a Audience,
    pub covers: &'a [OriginalId],
    /// Whom it speaks to, also where it covers nothing.
    pub whom: SpeaksTo,
}

/// A text a native session wrote outside any turn.
pub(crate) struct Late<'a> {
    pub conversation: &'a ConversationId,
    /// Its stable id: what is known by it is given once.
    pub id: &'a str,
    /// The turn whose work it may be about.
    pub turn: Option<&'a TurnId>,
}

/// A text that is not cut.
fn whole(text: String) -> Piece {
    (text, Cut::default())
}

impl Core {
    /// The deliveries of one answer to one destination: its visible parts in
    /// order, each split within the surface's length limit
    /// ([`crate::segment`]) and numbered across the whole answer, every one
    /// with the same destination, audience and coverage. They are written
    /// with the result, before anything is posted: each part gets its own
    /// receipt, and the originals they cover are settled only once every
    /// part is published (`publication_receipt`). A part delivered while the
    /// turn ran takes its place in the answer and is not sent again (#1687),
    /// save the last one when it stands in the progress message (#1931);
    /// true when one did: the whole answer may be published already, which the
    /// caller settles when every delivery of it exists.
    pub(crate) fn deliver_parts(
        &mut self,
        by: &Provenance,
        stage: Stage,
        to: &To<'_>,
        parts: &[&ResultPart],
    ) -> bool {
        let To {
            address: destination,
            audience,
            covers,
            whom,
        } = *to;
        let (turn, kind) = (by.turn(), stage.kind());
        let mut said = turn.map_or_else(Vec::new, |t| self.said(t, destination, audience));
        let last = parts.iter().rposition(|p| !p.text.trim().is_empty());
        let on = turn.and_then(|t| self.progress_goes_on(t, covers, &said));
        let pieces: Vec<(Piece, Option<Delivery>, bool, Option<u32>)> = parts
            .iter()
            .enumerate()
            .flat_map(|(i, p)| {
                let texts = surface_texts(destination.surface, &p.text);
                let sent = said
                    .iter()
                    .position(|m| m.iter().map(|d| &d.text).eq(texts.iter().map(|(t, _)| t)))
                    .map_or_else(Vec::new, |i| said.remove(i));
                let mut sent = sent;
                let apart = Some(i) == last && self.answer_apart(&mut sent);
                // One that only the outcome brought (the entry was down).
                let number = on
                    .filter(|_| last.is_some_and(|l| i < l))
                    .and_then(|n| n.checked_add(u32::try_from(i).ok()?));
                let sent = sent.into_iter().map(Some).chain(std::iter::repeat(None));
                (texts.into_iter().zip(sent))
                    .map(|(text, sent)| (text, sent, apart, number))
                    .collect::<Vec<_>>()
            })
            .collect();
        let n = u32::try_from(pieces.len()).unwrap_or(u32::MAX);
        let mut taken = false;
        for (i, (text, sent, apart, number)) in (0..n).zip(pieces) {
            let (sent, moved) = if apart { (None, sent) } else { (sent, None) };
            match sent {
                Some(mut d) if stage == Stage::Final => {
                    d.kind = kind;
                    d.covers = covers.to_vec();
                    d.speaks_to = Some(whom);
                    (d.part, d.parts) = (i, n);
                    d.cut = Some(text.1);
                    self.put_delivery(d);
                    taken = true;
                }
                Some(d) => self.put_delivery(d),
                None => {
                    let id = self.create(turn, to, (i, n), kind, text);
                    if let Some(d) = moved {
                        self.move_out(d, id);
                    } else if let Some(number) = number {
                        self.goes_on(&id, number);
                    }
                }
            }
        }
        // The harness's status follows the authored parts as a notice of its
        // own, so no reader of the answer takes it for the worker's text.
        let stopped = turn.and_then(|t| self.state.turns.get(t)?.stopped_early.clone());
        // A turn stopped at its deadline tells each original (`tell_deadline`).
        if let Some(stopped) = stopped.filter(|s| n > 0 && !s.deadline) {
            self.system_notice(turn, to, stopped.notice(true));
        }
        // An answer in the person's pause says that the rest waits.
        if stage == Stage::Final
            && n > 0
            && destination.surface != Surface::Internal
            && let Some(line) = turn.and_then(|t| self.paused_line(t))
        {
            self.system_notice(turn, to, line);
        }
        if n > 0 {
            self.warn(by, turn, stage, to, None);
        }
        taken
    }

    /// The files of a result for one destination. `given`: some of them were
    /// given there before, which is no less of a result.
    pub(crate) fn deliver_all(
        &mut self,
        by: &Provenance,
        stage: Stage,
        to: &To<'_>,
        files: Vec<TurnFile>,
        given: bool,
    ) {
        if files.is_empty() && !given {
            return;
        }
        for file in files {
            let name = file.name.clone();
            let id = self.create(by.turn(), to, (0, 1), DeliveryKind::File, whole(name));
            if let Some(mut d) = self.state.deliveries.get(&id).cloned() {
                d.file = Some(file);
                self.put_delivery(d);
            }
        }
        self.warn(by, by.turn(), stage, to, None);
    }

    /// A message the harness completed while its turn goes on.
    pub(crate) fn deliver_message(
        &mut self,
        by: &Provenance,
        to: &To<'_>,
        number: u32,
        texts: Vec<Piece>,
        progress: Option<&ProgressText>,
    ) {
        let n = u32::try_from(texts.len()).unwrap_or(u32::MAX);
        for (i, text) in (0..n).zip(texts) {
            let id = self.create(by.turn(), to, (i, n), Stage::Interim.kind(), text);
            if let Some(mut d) = self.state.deliveries.get(&id).cloned() {
                d.said = Some(number);
                d.progress = progress.cloned();
                self.put_delivery(d);
            }
        }
    }

    /// A text no turn wrote, by its stable id.
    pub(crate) fn deliver_late(
        &mut self,
        by: &Provenance,
        to: &To<'_>,
        late: &Late<'_>,
        text: &str,
    ) {
        let texts = surface_texts(to.address.surface, text);
        let n = u32::try_from(texts.len()).unwrap_or(u32::MAX);
        for (i, text) in (0..n).zip(texts) {
            let id = self.create(late.turn, to, (i, n), Stage::Final.kind(), text);
            self.mark_late(&id, late);
        }
        self.warn(by, late.turn, Stage::Final, to, Some(late));
    }

    /// The core's own words about the work of a turn, or of none.
    pub(crate) fn system_notice(
        &mut self,
        turn: Option<&TurnId>,
        to: &To<'_>,
        text: String,
    ) -> DeliveryId {
        // A `<daimon-result>` declaration is evidence for the requesting
        // side (an internal return keeps it); it never reaches a person.
        let text = if to.address.surface == Surface::Internal {
            text
        } else {
            crate::declaration::strip(&text)
        };
        self.create(turn, to, (0, 1), DeliveryKind::Notice, whole(text))
    }

    pub(crate) fn mark_late(&mut self, delivery: &DeliveryId, late: &Late<'_>) {
        if let Some(mut d) = self.state.deliveries.get(delivery).cloned() {
            d.conversation = Some(late.conversation.clone());
            d.late = Some(late.id.to_string());
            self.put_delivery(d);
        }
    }

    /// Tells a person, once for each piece of work and destination, that a
    /// result is not known to be current with its project.
    fn warn(
        &mut self,
        by: &Provenance,
        turn: Option<&TurnId>,
        stage: Stage,
        to: &To<'_>,
        late: Option<&Late<'_>>,
    ) {
        let Some(warning) = by.warning().filter(|_| stage != Stage::Interim) else {
            return;
        };
        if to.address.surface == Surface::Internal {
            return;
        }
        // Told in parts where it is longer than a message: its first is known.
        let told = self.state.deliveries.values().any(|d| {
            d.turn.as_ref() == turn
                && d.late.as_deref() == late.map(|l| l.id)
                && d.kind == DeliveryKind::Notice
                && d.part == 0
                && !d.text.is_empty()
                && warning.starts_with(&d.text)
                && (d.destination.surface, &d.destination.conversation)
                    == (to.address.surface, &to.address.conversation)
                && &d.audience == to.audience
        });
        if told {
            return;
        }
        let (address, covers) = (to.address.clone(), to.covers.to_vec());
        for id in self.notice(None, address, covers, warning.to_string()) {
            if let Some(mut d) = self.state.deliveries.get(&id).cloned() {
                d.turn = turn.cloned();
                d.audience = to.audience.clone();
                d.speaks_to = Some(to.whom);
                self.put_delivery(d);
            }
            if let Some(late) = late {
                self.mark_late(&id, late);
            }
        }
    }

    /// Queues the core's own words to an address, about no turn.
    /// `conversation`: the one it is about, so that a handover waits for it (it may cover no original).
    /// About given originals, it is for their audience (one per turn), so a
    /// private one stays private. An item between conversations has no human
    /// audience of its own. One longer than a message of its surface holds is
    /// written as ordered parts, as a turn's text is: it is always deliverable.
    #[allow(clippy::needless_pass_by_value)] // each caller hands over what it made for it
    pub(crate) fn notice(
        &mut self,
        conversation: Option<&ConversationId>,
        address: ReturnAddress,
        covers: Vec<OriginalId>,
        text: String,
    ) -> Vec<DeliveryId> {
        // A person's words passed on to a project's conversation were
        // written elsewhere: what becomes of them is told there.
        if address.surface == Surface::Internal
            && let Some(child) = conversation.filter(|c| self.state.is_child(c))
        {
            self.notice_home(&child.clone(), Vec::new(), text);
            return Vec::new();
        }
        let texts = match address.surface.text_limit() {
            Some(limit) => crate::segment::pieces(&text, limit),
            None => vec![whole(text)],
        };
        let speaks_to = match conversation {
            Some(c) if covers.is_empty() => self.home_speaks_to(c),
            _ => self.speaks_to(&covers),
        };
        let parts = u32::try_from(texts.len()).unwrap_or(u32::MAX);
        (0..)
            .zip(texts)
            .map(|(part, text)| {
                let to = (&address, &covers[..], speaks_to);
                self.notice_part(conversation, to, text, (part, parts))
            })
            .collect()
    }

    fn notice_part(
        &mut self,
        conversation: Option<&ConversationId>,
        (address, covers, speaks_to): (&ReturnAddress, &[OriginalId], SpeaksTo),
        (text, cut): Piece,
        (part, parts): (u32, u32),
    ) -> DeliveryId {
        let id = crate::ids::DeliveryId::new(self.next_id("d"));
        let internal = address.surface == Surface::Internal;
        let audience = covers
            .first()
            .and_then(|o| self.state.originals.get(o))
            .map(|o| o.audience.clone())
            .filter(|a| !matches!(a, Audience::Conversation { .. }))
            .unwrap_or(Audience::Everyone);
        self.put_delivery(Delivery {
            id: id.clone(),
            conversation: conversation.cloned(),
            turn: None,
            covers: covers.to_vec(),
            destination: address.clone(),
            audience,
            part,
            parts,
            kind: DeliveryKind::Notice,
            text,
            file: None,
            state: if internal {
                DeliveryState::Published {
                    message: None,
                    at: self.now,
                }
            } else {
                DeliveryState::Pending
            },
            created_at: self.now,
            late: None,
            said: None,
            progress: None,
            quiet: false,
            speaks_to: Some(speaks_to),
            cut: Some(cut),
            aloud: None,
        });
        self.emit(EventKind::Delivery {
            delivery: id.clone(),
            state: "pending".into(),
            by: None,
            reason: None,
        });
        id
    }

    /// Makes a delivery of a turn. Deliveries are made only in this module: what
    /// leaves goes through its functions.
    fn create(
        &mut self,
        turn: Option<&TurnId>,
        to: &To<'_>,
        (part, parts): (u32, u32),
        kind: DeliveryKind,
        (text, cut): Piece,
    ) -> DeliveryId {
        let destination = to.address.clone();
        let id = DeliveryId::new(self.next_id("d"));
        let internal = destination.surface == Surface::Internal;
        self.put_delivery(Delivery {
            id: id.clone(),
            conversation: None,
            turn: turn.cloned(),
            covers: to.covers.to_vec(),
            destination,
            audience: to.audience.clone(),
            part,
            parts,
            kind,
            text,
            file: None,
            state: if internal {
                DeliveryState::Published {
                    message: None,
                    at: self.now,
                }
            } else {
                DeliveryState::Pending
            },
            created_at: self.now,
            late: None,
            said: None,
            progress: None,
            quiet: false,
            speaks_to: Some(to.whom),
            cut: Some(cut),
            aloud: None,
        });
        self.emit(EventKind::Delivery {
            delivery: id.clone(),
            state: if internal { "published" } else { "pending" }.into(),
            by: None,
            reason: None,
        });
        if internal && kind == DeliveryKind::Answer {
            for oid in to.covers {
                self.publication_receipt(oid);
            }
        }
        id
    }
}
