//! The `history` call (contract 1.28): the core says who asks and what they
//! may see, the host reads off its thread, and the answer goes to the worker
//! that asked ([`crate::history`]).

use crate::contract::{ControllerRefusal, ControllerReply, HistoryAsk, Request};
use crate::history::{Reader, Recall, answer};
use crate::ids::{ConversationId, RequestId, SessionId};
use crate::model::{Audience, SessionState};

use super::{Core, Effect};

impl Core {
    /// What a conversation may read now, and as whom.
    fn reader(&self, conversation: &ConversationId, sid: &SessionId) -> Reader {
        let live = self.live_turn(sid);
        let originals = live.iter().flat_map(|t| &t.originals);
        let mut readers = originals
            .filter_map(|o| self.state.originals.get(o))
            .map(|o| match &o.audience {
                Audience::Human { id } => Some(id),
                _ => None,
            });
        let first = readers.next().flatten();
        let alone = first.filter(|id| readers.all(|r| r == Some(*id))).cloned();
        let base = self.config.adapter.base_context.as_ref();
        Reader {
            conversation: conversation.clone(),
            human: base.and_then(|b| b.human.as_deref()).cloned(),
            alone,
            live: live.map(|t| t.id),
        }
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
