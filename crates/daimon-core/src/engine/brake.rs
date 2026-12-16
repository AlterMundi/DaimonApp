//! The loop brake (#1636): no conversation runs on by itself without end,
//! whatever its harness. The core counts, per conversation, only the turns
//! nobody outside asked for; time is never counted, so a wait that runs no
//! turn is never cut. At the bound the conversation pauses, with its reason
//! stored and shown, and nothing queued is dropped.

use super::Core;
use crate::events::EventKind;
use crate::ids::{ConversationId, OriginalId};
use crate::model::{
    Author, Automatic, Brake, Conversation, GoalStatus, LoopPause, Original, Turn, TurnKind,
};

/// The return of a consultation, in the consulting conversation's queue.
pub(crate) fn is_return(o: &Original) -> bool {
    o.consultation.is_some() && o.obligation.is_none()
}

impl Core {
    /// Something from outside arrived: a human, a module's event, a writer
    /// in the native session. The count starts again and a pause is lifted.
    /// A message from another conversation is not outside evidence.
    pub(crate) fn outside_input(&mut self, conversation: &ConversationId, author: &Author) {
        if matches!(author, Author::Conversation { .. } | Author::Core) {
            return;
        }
        self.set_automatic(conversation, Automatic::default());
    }

    /// A consultation returned. A new answer is a new result, so
    /// continuations count again from zero; one that repeats the previous
    /// return is not. The rounds of consultations stay counted: only
    /// something from outside ends a chain that feeds itself.
    pub(crate) fn returned(&mut self, conversation: &ConversationId, id: &OriginalId) {
        let Some(new) = self.state.originals.get(id) else {
            return;
        };
        let repeated = self
            .state
            .originals
            .values()
            .filter(|o| &o.conversation == conversation && is_return(o) && &o.id != id)
            .max_by(|a, b| super::queue::admission(a).cmp(&super::queue::admission(b)))
            .is_some_and(|previous| previous.text == new.text);
        let Some(conv) = self.state.conversations.get(conversation) else {
            return;
        };
        if repeated || self.chain_spent(conv) {
            return;
        }
        let consult_rounds = conv.automatic.consult_rounds;
        self.set_automatic(
            conversation,
            Automatic {
                consult_rounds,
                ..Automatic::default()
            },
        );
    }

    /// Writes a count with no pause, and lifts the goal's brake with it.
    fn set_automatic(&mut self, conversation: &ConversationId, automatic: Automatic) {
        if let Some(mut c) = self.state.conversations.get(conversation).cloned()
            && c.automatic != automatic
        {
            c.automatic = automatic;
            self.put_conversation(c);
        }
        if let Some(mut g) = self.state.goals.get(conversation).cloned()
            && g.braked.take().is_some()
        {
            self.put_goal(g);
        }
    }

    /// Counts a continuation the core allowed.
    pub(crate) fn count_continuation(&mut self, conversation: &ConversationId) {
        if let Some(mut c) = self.state.conversations.get(conversation).cloned() {
            c.automatic.continuations += 1;
            self.put_conversation(c);
        }
    }

    /// Counts a round of consultations: the first one opened by a turn that
    /// is itself a continuation or the answer to a return.
    pub(crate) fn count_consult_round(&mut self, turn: &Turn) {
        let automatic = matches!(turn.kind, TurnKind::Continuation { .. })
            || turn
                .originals
                .iter()
                .filter_map(|o| self.state.originals.get(o))
                .any(is_return);
        if !automatic || !turn.consultations.is_empty() {
            return;
        }
        if let Some(mut c) = self.state.conversations.get(&turn.conversation).cloned() {
            c.automatic.consult_rounds += 1;
            self.put_conversation(c);
        }
    }

    /// The conversation consulted on its own up to the bound: its returns
    /// wait in the queue.
    pub(crate) fn chain_spent(&self, conv: &Conversation) -> bool {
        conv.automatic.consult_rounds >= self.config.automatic_limit
    }

    /// No further continuation until something new arrives.
    pub(crate) fn loop_braked(&self, conv: &Conversation) -> bool {
        conv.automatic.paused.is_some()
            || conv.automatic.continuations >= self.config.automatic_limit
            || self.chain_spent(conv)
    }

    /// Pauses if the core's own bound is what stops the conversation.
    pub(crate) fn pause_spent(&mut self, conversation: &ConversationId) {
        let limit = self.config.automatic_limit;
        let spent = self
            .state
            .conversations
            .get(conversation)
            .is_some_and(|c| c.automatic.continuations >= limit || self.chain_spent(c));
        if !spent {
            return;
        }
        self.pause_loop(
            conversation,
            &format!("{limit} automatic turns with no human message and no new external result"),
        );
    }

    /// Records the pause and its reason, once, and shows it at the
    /// conversation's home. The goal keeps its status.
    pub(crate) fn pause_loop(&mut self, conversation: &ConversationId, reason: &str) {
        let Some(mut c) = self.state.conversations.get(conversation).cloned() else {
            return;
        };
        if c.automatic.paused.is_some() {
            return;
        }
        c.automatic.paused = Some(LoopPause {
            reason: reason.to_string(),
            at: self.now,
        });
        self.put_conversation(c);
        if let Some(mut g) = self.state.goals.get(conversation).cloned()
            && g.status == GoalStatus::Active
        {
            g.braked = Some(Brake {
                revision: g.revision,
                reason: reason.to_string(),
                at: self.now,
            });
            self.put_goal(g);
        }
        self.emit(EventKind::ContinuationDecided {
            conversation: conversation.clone(),
            decision: format!("braked: {reason}"),
        });
        if let Some(address) = self.home_address(conversation) {
            self.notice(
                address,
                Vec::new(),
                format!("Paused: {reason}. Nothing queued is lost and no goal is marked complete; send any message to go on."),
            );
        }
    }
}
