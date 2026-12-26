//! The `history` call (contract 1.28): the core says who asks and what they
//! may see, the host reads off its thread, and the answer goes to the worker
//! that asked ([`crate::history`]).

use crate::contract::{ControllerRefusal, ControllerReply, HistoryAsk, Request};
use crate::history::{Reader, Recall, answer};
use crate::ids::{ConversationId, HumanId, RequestId, SessionId};
use crate::model::{Audience, Author, AuthorEvidence, Original, SessionState, Surface, Turn};

use super::{Core, Effect};

impl Core {
    /// What a conversation may read now, and as whom.
    fn reader(&self, conversation: &ConversationId, sid: &SessionId) -> Reader {
        let live = self.live_turn(sid);
        let alone = live.as_ref().and_then(|t| self.only_reader(t));
        let base = self.config.adapter.base_context.as_ref();
        Reader {
            conversation: conversation.clone(),
            human: base.and_then(|b| b.human.as_deref()).cloned(),
            alone,
            live: live.map(|t| t.id),
        }
    }

    /// The one person who will read what a turn writes, if nobody else will:
    /// all its messages are private to them, or the conversation is shown to
    /// them alone and the turn is on their own words or on its goal. One with
    /// anything of somebody else, or that goes on with it, has other readers.
    fn only_reader(&self, turn: &Turn) -> Option<HumanId> {
        let originals = || {
            let all = turn.originals.iter();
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
                .filter(|_| self.acts_for(&turn.conversation, Some(turn)).is_none())
                .cloned();
        };
        let private =
            |o: Option<&Original>| o.is_some_and(|o| matches!(o.audience, Audience::Human { .. }));
        let one = of(first)?;
        let alone = originals().all(|o| of(o).as_ref() == Some(&one));
        let theirs =
            originals().all(private) || self.acts_for(&turn.conversation, Some(turn)).is_none();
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
        let evidence = o.envelope.as_ref().and_then(|e| e.author);
        let (here, to) = (o.conversation.0.as_str(), &o.return_address);
        let chat = |place: &str| place.split(':').next().map(str::to_owned);
        let home = match (o.surface, to.surface) {
            (Surface::Telegram, Surface::Telegram) => {
                evidence != Some(AuthorEvidence::Presumed) && to.conversation == here
            }
            // The app answers in the topic of that person's where they wrote.
            (Surface::Web, Surface::Web) => {
                evidence == Some(AuthorEvidence::Carried) && chat(&to.conversation) == chat(here)
            }
            _ => false,
        };
        theirs && home && self.human_authority(o)
    }

    /// The session of a worker asks. It reads its own conversation, whoever
    /// the turn is for and whatever holds it: nothing changes.
    pub(crate) fn recall(&mut self, sid: &SessionId, call: RequestId, ask: HistoryAsk) {
        let serves = self.state.sessions.get(sid);
        let serves = serves.filter(|s| s.state != SessionState::Archived);
        let reason = match serves {
            None => ControllerRefusal::StaleCapability,
            Some(_) if !self.link(sid).caps().controller_tools => ControllerRefusal::NotDeclared,
            Some(s) => {
                let reader = self.reader(&s.conversation.clone(), sid);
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

    /// The host read it, or could not.
    pub fn recalled(&mut self, sid: &SessionId, call: RequestId, read: Result<String, String>) {
        let reply = history_reply(read);
        self.send(sid, Request::Controller { call, reply });
    }

    /// The same for a caller that is no worker, at once.
    pub(crate) fn recall_now(
        &self,
        conversation: &ConversationId,
        sid: &SessionId,
        ask: &HistoryAsk,
    ) -> ControllerReply {
        let reader = self.reader(conversation, sid);
        history_reply(answer(self.store.connection(), &reader, ask))
    }
}

fn history_reply(said: Result<String, String>) -> ControllerReply {
    let read = said.is_ok();
    let (Ok(text) | Err(text)) = said;
    ControllerReply::History { read, text }
}
