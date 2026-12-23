//! A person's Stop reaches every turn, also one that nobody gave: work that a
//! turn left in the background ends and wakes its harness, or a subagent goes
//! on. The core knows only the turns it gave, so it asks the adapter (contract
//! 1.14, `halt`), and "Stopped" waits for its answer that no turn runs, or for
//! the observed end of the worker. No answer is never taken for one.

use super::{Core, Halt};
use crate::contract::Request;
use crate::ids::{ConversationId, SessionId};

impl Core {
    /// Asks the harness of a stopped conversation to end every turn, and lets
    /// go of it once the conversation is resumed.
    pub(crate) fn halt(&mut self, id: &ConversationId) {
        let Some(conv) = self.state.conversations.get(id) else {
            return;
        };
        let (stopped, now) = (conv.stop.is_some(), self.now);
        let Some(sid) = conv.session.clone() else {
            return;
        };
        let Some(link) = self.links.get_mut(&sid) else {
            return;
        };
        if link.halt.is_some() == stopped
            || !link.opened
            || !link.caps().halt
            || link.leaving().is_some()
        {
            return;
        }
        link.halt = stopped.then_some(Halt {
            asked: now,
            runs: None,
            over: None,
        });
        self.send(&sid, Request::Halt { on: stopped });
    }

    /// The question of a Stop that has no answer yet: something may run.
    pub(crate) fn halting(&self, id: &ConversationId) -> Option<(&SessionId, &Halt)> {
        let conv = self.state.conversations.get(id)?;
        let sid = conv.stop.as_ref().and(conv.session.as_ref())?;
        let halt = self.links.get(sid)?.halt.as_ref()?;
        halt.over.is_none().then_some((sid, halt))
    }

    pub(crate) fn on_halted(
        &mut self,
        sid: &SessionId,
        runs: Option<String>,
        background: Vec<String>,
    ) {
        let link = self.links.get_mut(sid);
        let Some(halt) = link.and_then(|l| l.halt.as_mut()) else {
            return; // It was resumed meanwhile.
        };
        let Some(why) = runs else {
            (halt.runs, halt.over) = (None, Some(background));
            return;
        };
        if halt.over.is_none() && halt.runs.replace(why.clone()).is_none() {
            let session = self.state.sessions.get(sid);
            if let Some(id) = session.map(|s| s.conversation.clone()) {
                let text = format!("Stopping: {why}. It has been asked to stop.");
                self.notice_home(&id, Vec::new(), text);
            }
        }
    }

    /// A harness that goes on past the grace, or says nothing, is ended as for
    /// a turn that was given; its observed end is then the evidence.
    pub(crate) fn halts_due(&mut self) {
        let grace = self.config.interrupt_grace_ms;
        let late: Vec<(ConversationId, SessionId)> = self
            .state
            .conversations
            .values()
            .filter(|c| self.live_turn_of(&c.id).is_none())
            .filter_map(|c| {
                let (sid, halt) = self.halting(&c.id)?;
                let late = halt.asked.plus(grace) <= self.now;
                let ends = self.links.get(sid).is_some_and(|l| l.leaving().is_some());
                (late && !ends).then(|| (c.id.clone(), sid.clone()))
            })
            .collect();
        for (id, sid) in late {
            let why = self.waits_for(&id);
            let text = format!("Not stopped yet: {why}. I end its worker, with all it runs.");
            self.notice_home(&id, Vec::new(), text);
            self.end_worker(&sid);
        }
    }

    /// What a confirmed Stop may say: no more than what is known.
    pub(crate) fn stopped_text(&self, id: &ConversationId) -> String {
        let conv = self.state.conversations.get(id);
        let sid = conv.and_then(|c| c.session.as_ref());
        let link = sid.and_then(|s| self.links.get(s)).filter(|l| l.opened);
        let left = link.and_then(|l| l.halt.as_ref()?.over.as_ref());
        if link.is_some_and(|l| !l.caps().halt) {
            let harness = conv.and_then(|c| c.harness.as_ref());
            let harness = harness.map_or("harness", |h| h.as_str());
            return format!(
                "Stopped: no turn that was asked for here runs, and none starts until you resume it. The {harness} adapter cannot say whether its harness still runs something by itself."
            );
        }
        match left.filter(|l| !l.is_empty()) {
            Some(left) => format!(
                "Stopped. No turn runs in this conversation until you resume it. Not stopped, and still running in the background: {}. Its end starts nothing here before you resume.",
                left.join("; ")
            ),
            None => "Stopped. Nothing more runs in this conversation until you resume it.".into(),
        }
    }
}
