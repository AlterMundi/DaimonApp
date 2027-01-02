//! The `history` call (contract 1.28): the core says who asks and what they
//! may see, the host reads off its thread, and the answer goes to the worker
//! that asked ([`crate::history`]).

use crate::client::Place;
use crate::contract::{ControllerRefusal, ControllerReply, HistoryAsk, PairedHuman, Request};
use crate::history::{Reader, Recall, answer};
use crate::ids::{ConversationId, HumanId, RequestId, SessionId, TurnId};
use crate::model::{Audience, Author, AuthorEvidence, Original, SessionState, Turn};

use super::{Core, Effect};

/// What a read is answered with once its reader is another.
const CHANGED: &str = "Nothing is given: while the record was read, the turn that asked ended or somebody else's words came into it, and what was read may be for one person alone. In a turn that goes on, call again: you get what that turn may read.";

/// Whether the door knew which person wrote it, where one did. The app says
/// so of each message.
pub(super) fn known_author(o: &Original) -> bool {
    if !matches!(o.author, Author::Human { .. }) {
        return true;
    }
    match o.envelope.as_ref().and_then(|e| e.author) {
        Some(evidence) => evidence == AuthorEvidence::Carried,
        None => o.surface.capabilities().known_author,
    }
}

impl Core {
    /// What a conversation may read now, and as whom, in the turn that the
    /// call names. Only the one that runs has a reader of its own.
    fn reader(
        &self,
        conversation: &ConversationId,
        sid: &SessionId,
        turn: Option<&TurnId>,
    ) -> Reader {
        let live = self.live_turn(sid);
        let named = live.as_ref().filter(|t| turn == Some(&t.id));
        let alone = named.and_then(|t| self.only_reader(t));
        let base = self.config.adapter.base_context.as_ref();
        let human = base.and_then(|b| b.human.as_deref());
        let paired = |id: &HumanId| {
            let theirs = |h: &PairedHuman| h.identifiers.iter().any(|i| i.id == id.as_str());
            self.config.shown_to.as_ref() == Some(id) || human.is_some_and(theirs)
        };
        Reader {
            conversation: conversation.clone(),
            human: human.cloned(),
            paired: alone.as_ref().is_some_and(paired),
            named: named.is_some(),
            alone,
            live: live.map(|t| t.id),
            apart: self.state.is_child(conversation),
            left_out: (self.state.conversations.get(conversation))
                .map(|c| c.left_out.clone())
                .unwrap_or_default(),
        }
    }

    /// The one person who will read what a turn writes, if nobody else will:
    /// all its messages are private to them, or the conversation is shown to
    /// them alone and the turn is on their own words or on its goal. One with
    /// anything of somebody else, or that goes on with it, has other readers.
    fn only_reader(&self, turn: &Turn) -> Option<HumanId> {
        let originals = || {
            let sent = self.on_the_way().filter(|a| a.turn == turn.id);
            let all = turn.originals.iter().chain(sent.map(|a| &a.original));
            all.map(|o| self.state.originals.get(o))
        };
        let shown_to = self.config.shown_to.as_ref();
        let of = |o: Option<&Original>| match &o?.audience {
            Audience::Human { id } => Some(id.clone()),
            Audience::Everyone if self.at_home(o?) => shown_to.cloned(),
            _ => None,
        };
        let Some(first) = originals().next() else {
            return shown_to
                .filter(|_| !self.may_act_for_another(turn))
                .cloned();
        };
        let private =
            |o: Option<&Original>| o.is_some_and(|o| matches!(o.audience, Audience::Human { .. }));
        let one = of(first)?;
        let alone = originals().all(|o| of(o).as_ref() == Some(&one));
        let theirs = originals().all(private) || !self.may_act_for_another(turn);
        (alone && theirs).then_some(one)
    }

    /// Whether the person the conversation is shown to wrote it, known by the
    /// client it came from, and its answer goes to the conversation's place.
    fn at_home(&self, o: &Original) -> bool {
        let base = self.config.adapter.base_context.as_ref();
        let described = base.is_some_and(|b| b.human.is_some());
        let theirs = match (&o.author, &self.config.shown_to) {
            (Author::Human { id }, Some(them)) => id == them || described,
            _ => false,
        };
        let (here, to) = (o.conversation.0.as_str(), &o.return_address);
        let chat = |place: &str| place.split(':').next().map(str::to_owned);
        let home = o.surface == to.surface
            && match to.surface.capabilities().place {
                Place::OfEach => to.conversation == here,
                // It answers in the topic of that person's where they wrote.
                Place::OfAll => chat(&to.conversation) == chat(here),
                Place::Unknown => false,
            };
        theirs && home && known_author(o) && self.human_authority(o)
    }

    /// The session of a worker asks. It reads its own conversation, whoever
    /// the turn is for and whatever holds it: nothing changes.
    pub(crate) fn recall(
        &mut self,
        sid: &SessionId,
        call: RequestId,
        turn: Option<&TurnId>,
        ask: HistoryAsk,
    ) {
        let serves = self.state.sessions.get(sid);
        let serves = serves.filter(|s| s.state != SessionState::Archived);
        let reason = match serves {
            None => ControllerRefusal::StaleCapability,
            Some(_) if !self.link(sid).caps().controller_tools => ControllerRefusal::NotDeclared,
            Some(s) => {
                let reader = self.reader(&s.conversation, sid, turn);
                if let Some(link) = self.links.get_mut(sid) {
                    let as_whom = turn.cloned().zip(reader.alone.clone());
                    link.recalls.insert(call.clone(), as_whom);
                }
                if let Some(store) = self.store.path() {
                    self.effects.push(Effect::Recall {
                        session: sid.clone(),
                        call,
                        recall: Box::new(Recall { store, reader, ask }),
                    });
                } else {
                    // One in memory has nobody else to read it.
                    let read = answer(self.store.connection(), &reader, &ask);
                    self.recalled(sid, call, read);
                }
                return;
            }
        };
        let reply = ControllerReply::Refused { reason };
        self.send(sid, Request::Controller { call, reply });
    }

    /// The host read it, or could not. It goes to the worker that asked and to
    /// no later one, and what it read as one person's alone only while the turn
    /// that asked is still theirs alone.
    pub fn recalled(&mut self, sid: &SessionId, call: RequestId, read: Result<String, String>) {
        let link = self.links.get_mut(sid);
        let Some(as_whom) = link.and_then(|l| l.recalls.remove(&call)) else {
            return;
        };
        let same = as_whom.is_none_or(|(turn, alone)| {
            let live = self.live_turn(sid).filter(|t| t.id == turn);
            live.and_then(|t| self.only_reader(&t)) == Some(alone)
        });
        let read = read.and_then(|text| same.then_some(text).ok_or_else(|| CHANGED.into()));
        let reply = history_reply(read);
        self.send(sid, Request::Controller { call, reply });
    }

    /// The same for a caller that is no worker, at once.
    pub(crate) fn recall_now(
        &self,
        conversation: &ConversationId,
        sid: &SessionId,
        turn: Option<&TurnId>,
        ask: &HistoryAsk,
    ) -> ControllerReply {
        let reader = self.reader(conversation, sid, turn);
        history_reply(answer(self.store.connection(), &reader, ask))
    }
}

fn history_reply(said: Result<String, String>) -> ControllerReply {
    let read = said.is_ok();
    let (Ok(text) | Err(text)) = said;
    ControllerReply::History { read, text }
}
