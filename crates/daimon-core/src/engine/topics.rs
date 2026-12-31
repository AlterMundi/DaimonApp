//! Topics a conversation asks the core to create on its own surface (#1778).
//!
//! A conversation of this core creates a topic through its controller, with
//! no human original: the creation is recorded at once, and the surface's
//! writer (the entry) posts it, records the new topic as this core's before
//! anything can be written there, and reports how it ended. The posting
//! follows a delivery's rule: `creating` is durable before the post, and a
//! post whose answer was lost is never repeated; it is `uncertain`, and the
//! conversation is told. However it ends, the conversation is told with an
//! input of the core, so the turn that follows sees the new topic.

use crate::contract::{ControllerRefusal, ControllerReply};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConversationId, OriginalId, Timestamp, TopicCreationId, TurnId};
use crate::model::{
    Audience, Author, Conversation, InputKind, Original, Phase, Receipts, ReturnAddress, Surface,
    TopicCreation, TopicCreationState,
};

use super::Core;

/// Why a creation a Stop withdrew was not created.
const WITHDRAWN: &str = "the conversation was stopped before it was posted";

/// The longest topic name Telegram takes.
pub(crate) const MAX_TOPIC_NAME: usize = 128;

/// Whether a topic name is acceptable: not empty, not longer than Telegram
/// takes, no control characters.
pub(crate) fn valid_topic_name(name: &str) -> bool {
    let n = name.chars().count();
    !name.trim().is_empty() && n <= MAX_TOPIC_NAME && !name.chars().any(char::is_control)
}

fn state_name(s: &TopicCreationState) -> &'static str {
    match s {
        TopicCreationState::Requested => "requested",
        TopicCreationState::Creating { .. } => "creating",
        TopicCreationState::Posted { .. } => "posted",
        TopicCreationState::Created { .. } => "created",
        TopicCreationState::Failed { .. } => "failed",
        TopicCreationState::Uncertain { .. } => "uncertain",
    }
}

impl Core {
    /// A controller call asked for a topic. The same call (by turn and call
    /// id) asked again is answered with the same creation.
    pub(crate) fn request_topic(
        &mut self,
        conv: &Conversation,
        turn: Option<&TurnId>,
        call: Option<&str>,
        name: String,
    ) -> ControllerReply {
        if !valid_topic_name(&name) {
            return ControllerReply::Refused {
                reason: ControllerRefusal::InvalidArguments,
            };
        }
        let call_key = match (turn, call) {
            (Some(t), Some(c)) => Some(format!("{}/{c}", t.0)),
            _ => None,
        };
        if let Some(key) = &call_key
            && let Some(existing) = self
                .state
                .topics
                .values()
                .find(|t| t.conversation == conv.id && &t.call == key)
        {
            return ControllerReply::Ok {
                goal: None,
                consultation: None,
                topic: Some(existing.id.clone()),
                note: None,
            };
        }
        let id = TopicCreationId::new(self.next_id("tc"));
        // Its own configured surface; never where someone wrote last, and
        // made there even if no human has written yet.
        let surface = conv
            .home_surface
            .or_else(|| self.home_address(&conv.id).map(|a| a.surface))
            .unwrap_or(Surface::Internal);
        self.put_topic(TopicCreation {
            id: id.clone(),
            conversation: conv.id.clone(),
            surface,
            name,
            call: call_key.unwrap_or_else(|| id.0.clone()),
            turn: turn.cloned(),
            state: TopicCreationState::Requested,
            created_at: self.now,
            told: false,
            told_unowned: false,
            stopped_while_posting: false,
        });
        self.emit(EventKind::Topic {
            topic: id.clone(),
            state: "requested".into(),
        });
        ControllerReply::Ok {
            goal: None,
            consultation: None,
            topic: Some(id),
            note: None,
        }
    }

    /// The paired human's `/topic [NAME]`: the same creation, asked by them,
    /// and said at once where they asked. How it ends comes to the
    /// conversation as any other does. Called once per command.
    pub fn human_topic(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        name: &str,
        reply: ReturnAddress,
    ) -> Result<(), CoreError> {
        reply.surface.admitted()?;
        let conv = self
            .state
            .conversations
            .get(conversation)
            .cloned()
            .ok_or_else(|| CoreError::Rejected(format!("no conversation {conversation}")))?;
        let name = match name.trim() {
            "" => "New topic",
            name => name,
        };
        let text = if conv.stop.is_some() {
            "This conversation is stopped, and nothing starts from it: send /resume first. No topic was created.".into()
        } else if !valid_topic_name(name) {
            format!(
                "A topic's name has at most {MAX_TOPIC_NAME} characters, in one line. No topic was created."
            )
        } else {
            self.run(now, |core| {
                core.request_topic(&conv, None, None, name.to_owned());
                Ok(())
            })?;
            format!(
                "Creating the topic \"{name}\": a conversation of its own. Write in it once you see it."
            )
        };
        self.notify(now, reply, text)
    }

    /// The creations a surface's writer has to post, oldest first.
    pub fn pending_topic_creations(&self, surface: Surface) -> Vec<TopicCreation> {
        let mut out: Vec<TopicCreation> = self
            .state
            .topics
            .values()
            .filter(|t| t.surface == surface && t.state == TopicCreationState::Requested)
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        out
    }

    /// Every creation, oldest first (for observation).
    pub fn topic_creations(&self) -> Vec<TopicCreation> {
        let mut out: Vec<TopicCreation> = self.state.topics.values().cloned().collect();
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        out
    }

    /// The creation is being posted. Must be committed before the post.
    /// Refused once its conversation is stopped: nothing it asked for
    /// starts after a Stop.
    pub fn topic_creating(
        &mut self,
        now: Timestamp,
        id: &TopicCreationId,
    ) -> Result<(), CoreError> {
        let stopped = self
            .state
            .topics
            .get(id)
            .and_then(|t| self.state.conversations.get(&t.conversation))
            .is_some_and(|c| c.stop.is_some());
        if stopped {
            return Err(CoreError::TopicTransition(id.clone()));
        }
        self.topic_transition(now, id, |s, now| match s {
            TopicCreationState::Requested => Some(TopicCreationState::Creating { since: now }),
            _ => None,
        })
    }

    /// The creations a surface's writer created whose owner it has still to
    /// record, oldest first. Only the record is retried, never the post.
    pub fn pending_topic_assignments(&self, surface: Surface) -> Vec<TopicCreation> {
        let mut out: Vec<TopicCreation> = self
            .state
            .topics
            .values()
            .filter(|t| {
                t.surface == surface && matches!(t.state, TopicCreationState::Posted { .. })
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        out
    }

    /// The surface confirmed the topic: it exists, with this identity,
    /// whatever happens to the record of its owner. Committed before that
    /// record is made.
    pub fn topic_posted(
        &mut self,
        now: Timestamp,
        id: &TopicCreationId,
        thread: String,
    ) -> Result<(), CoreError> {
        self.topic_transition(now, id, |s, now| match s {
            TopicCreationState::Creating { .. } => Some(TopicCreationState::Posted {
                thread,
                at: now,
                assign_error: None,
            }),
            _ => None,
        })
    }

    /// The record of a created topic's owner failed: it stays created, with
    /// its identity, and the record is retried. The conversation is told
    /// once.
    pub fn topic_assign_failed(
        &mut self,
        now: Timestamp,
        id: &TopicCreationId,
        reason: String,
    ) -> Result<(), CoreError> {
        self.topic_transition(now, id, |s, _| match s {
            TopicCreationState::Posted { thread, at, .. } => Some(TopicCreationState::Posted {
                thread: thread.clone(),
                at: *at,
                assign_error: Some(reason),
            }),
            _ => None,
        })
    }

    /// The surface created the topic and this core owns it. After
    /// [`Core::topic_posted`], with the same thread.
    pub fn topic_created(
        &mut self,
        now: Timestamp,
        id: &TopicCreationId,
        thread: String,
    ) -> Result<(), CoreError> {
        self.topic_transition(now, id, |s, now| match s {
            TopicCreationState::Creating { .. } => {
                Some(TopicCreationState::Created { thread, at: now })
            }
            TopicCreationState::Posted { thread: posted, .. } if *posted == thread => {
                Some(TopicCreationState::Created { thread, at: now })
            }
            _ => None,
        })
    }

    /// The surface refused the creation: nothing was created.
    pub fn topic_failed(
        &mut self,
        now: Timestamp,
        id: &TopicCreationId,
        reason: String,
    ) -> Result<(), CoreError> {
        let mut reason = reason;
        reason.insert_str(0, "the surface refused it (");
        reason.push(')');
        self.topic_transition(now, id, |s, _| match s {
            TopicCreationState::Creating { .. } => Some(TopicCreationState::Failed { reason }),
            _ => None,
        })
    }

    /// Known not posted (no connection, a rate limit): asked again later;
    /// withdrawn instead when a Stop came while it was being posted (review
    /// of #1779, round 2), whatever came after the Stop.
    pub fn topic_unsent(&mut self, now: Timestamp, id: &TopicCreationId) -> Result<(), CoreError> {
        let stopped = self
            .state
            .topics
            .get(id)
            .is_some_and(|t| t.stopped_while_posting);
        self.topic_transition(now, id, |s, _| match s {
            TopicCreationState::Creating { .. } if stopped => Some(TopicCreationState::Failed {
                reason: WITHDRAWN.into(),
            }),
            TopicCreationState::Creating { .. } => Some(TopicCreationState::Requested),
            _ => None,
        })
    }

    /// Posted and the answer was lost: it may exist; never posted again.
    pub fn topic_unacknowledged(
        &mut self,
        now: Timestamp,
        id: &TopicCreationId,
    ) -> Result<(), CoreError> {
        self.topic_transition(now, id, |s, now| match s {
            TopicCreationState::Creating { .. } => {
                Some(TopicCreationState::Uncertain { since: now })
            }
            _ => None,
        })
    }

    fn topic_transition(
        &mut self,
        now: Timestamp,
        id: &TopicCreationId,
        f: impl FnOnce(&TopicCreationState, Timestamp) -> Option<TopicCreationState>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let mut t = core
                .state
                .topics
                .get(id)
                .cloned()
                .ok_or_else(|| CoreError::TopicTransition(id.clone()))?;
            t.state =
                f(&t.state, core.now).ok_or_else(|| CoreError::TopicTransition(id.clone()))?;
            core.emit(EventKind::Topic {
                topic: id.clone(),
                state: state_name(&t.state).into(),
            });
            core.put_topic(t.clone());
            if t.state.is_terminal() {
                core.tell_topic(&t);
            } else if matches!(
                t.state,
                TopicCreationState::Posted {
                    assign_error: Some(_),
                    ..
                }
            ) {
                core.tell_topic_unowned(&t);
            }
            Ok(())
        })
    }

    /// A Stop withdraws, in its own write, the creations of the stopped
    /// conversation that were not posted yet: they never start, and the
    /// conversation is told. One being posted goes on to its answer, marked:
    /// an answer proving it was never posted withdraws it then (review of
    /// #1779, round 2); a confirmed or uncertain one keeps its outcome.
    pub(crate) fn withdraw_topics(&mut self, conversation: &ConversationId) {
        let posting: Vec<TopicCreation> = self
            .state
            .topics
            .values()
            .filter(|t| &t.conversation == conversation && !t.stopped_while_posting)
            .filter(|t| matches!(t.state, TopicCreationState::Creating { .. }))
            .cloned()
            .collect();
        for mut t in posting {
            t.stopped_while_posting = true;
            self.put_topic(t);
        }
        let requested: Vec<TopicCreation> = self
            .state
            .topics
            .values()
            .filter(|t| &t.conversation == conversation && t.state == TopicCreationState::Requested)
            .cloned()
            .collect();
        for mut t in requested {
            t.state = TopicCreationState::Failed {
                reason: WITHDRAWN.into(),
            };
            self.emit(EventKind::Topic {
                topic: t.id.clone(),
                state: state_name(&t.state).into(),
            });
            self.put_topic(t.clone());
            self.tell_topic(&t);
        }
    }

    /// At open: a creation posted by the last process without an answer may
    /// exist; it is never posted again.
    pub(crate) fn recover_topics(&mut self) {
        let creating: Vec<TopicCreation> = self
            .state
            .topics
            .values()
            .filter(|t| matches!(t.state, TopicCreationState::Creating { .. }))
            .cloned()
            .collect();
        for mut t in creating {
            t.state = TopicCreationState::Uncertain { since: self.now };
            self.emit(EventKind::Topic {
                topic: t.id.clone(),
                state: "uncertain".into(),
            });
            self.put_topic(t.clone());
            self.tell_topic(&t);
        }
    }

    /// Tells the asking conversation, once, that its topic was created but
    /// its owner is not recorded yet (it is retried).
    fn tell_topic_unowned(&mut self, t: &TopicCreation) {
        let TopicCreationState::Posted {
            thread,
            assign_error: Some(error),
            ..
        } = &t.state
        else {
            return;
        };
        if t.told_unowned || !self.state.conversations.contains_key(&t.conversation) {
            return;
        }
        let chat = t.conversation.0.split_once(':').map_or("", |(c, _)| c);
        let text = format!(
            "[core] The topic \"{}\" was created (conversation {chat}:{thread}, thread {thread}), but \
             its owner could not be recorded as the new core yet ({error}). It is not created again; \
             the record is retried, and you are told when it is done.",
            t.name
        );
        self.tell_conversation(&t.conversation, text);
        let mut told = t.clone();
        told.told_unowned = true;
        self.put_topic(told);
    }

    /// Tells the asking conversation how its creation ended, once, as an
    /// input of the core.
    fn tell_topic(&mut self, t: &TopicCreation) {
        if t.told || !self.state.conversations.contains_key(&t.conversation) {
            return;
        }
        let text = match &t.state {
            TopicCreationState::Created { thread, .. } => {
                let chat = t.conversation.0.split_once(':').map_or("", |(c, _)| c);
                format!(
                    "[core] The topic \"{}\" was created: conversation {chat}:{thread} (thread {thread}). \
                     It belongs to the new core from its first moment. What is written or asked there opens \
                     it by itself where the host has that switched on; elsewhere its entry is a host step \
                     (state, units, door).",
                    t.name
                )
            }
            TopicCreationState::Failed { reason } => {
                format!("[core] The topic \"{}\" was not created: {reason}.", t.name)
            }
            TopicCreationState::Uncertain { .. } => format!(
                "[core] It is not known whether the topic \"{}\" was created: the surface's answer was lost. \
                 It is not asked again by itself; look before asking for it again.",
                t.name
            ),
            _ => return,
        };
        self.tell_conversation(&t.conversation, text);
        let mut told = t.clone();
        told.told = true;
        self.put_topic(told);
    }

    /// Whether this core serves the conversation.
    pub fn serves_conversation(&self, conversation: &ConversationId) -> bool {
        self.state.conversations.contains_key(conversation)
    }

    /// A message of the core's embedder to a conversation, as its input: it
    /// wakes a turn.
    pub fn tell_daimon(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        text: String,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.tell_conversation(conversation, text);
            Ok(())
        })
    }

    /// Queues a message of the core to a conversation, as its input.
    fn tell_conversation(&mut self, conversation: &ConversationId, text: String) {
        let return_address = self.home_address(conversation).unwrap_or(ReturnAddress {
            surface: Surface::Internal,
            conversation: conversation.0.clone(),
            message: None,
        });
        let speaks_to = self.home_speaks_to(conversation);
        let oid = OriginalId::new(self.next_id("o"));
        self.put_original(Original {
            id: oid.clone(),
            conversation: conversation.clone(),
            author: Author::Core,
            surface: Surface::Internal,
            kind: InputKind::Text,
            text,
            attachments: Vec::new(),
            return_address,
            audience: Audience::Everyone,
            receipts: Receipts {
                reception: self.now,
                incorporation: None,
                publication: None,
                shown: None,
            },
            obligation: None,
            refers_to: None,
            consultation: None,
            phase: Phase::Queued,
            attempts: Vec::new(),
            declined_by: Vec::new(),
            wake: crate::model::WakeClass::Evidence,
            dedup: None,
            envelope: None,
            commission: None,
            again: None,
            speaks_to: Some(speaks_to),
            project: None,
        });
        self.emit(EventKind::OriginalReceived {
            original: oid,
            conversation: conversation.clone(),
        });
    }
}
