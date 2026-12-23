//! A person's Stop reaches every turn, also one that nobody gave: work that a
//! turn left in the background ends and wakes its harness, or a subagent goes
//! on. The core knows only the turns it gave, so it asks the adapter (contract
//! 1.15, `halt`), and "Stopped" waits for its answer that no turn runs, or for
//! the observed end of the worker. No answer is never taken for one, and an
//! answer holds only until the next: while the conversation is stopped the
//! adapter goes on watching, and whatever it sees is ended the same way.

use super::{Core, Found, Halt, Link};
use crate::contract::Request;
use crate::events::EventKind;
use crate::ids::{ConversationId, SessionId};
use crate::model::Turn;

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
            over: false,
            background: Vec::new(),
            held: link.background.clone().unwrap_or_default(),
        });
        self.send(&sid, Request::Halt { on: stopped });
    }

    /// The question of a Stop whose last answer, if there is one, is not that
    /// no turn runs: something may run.
    pub(crate) fn halting(&self, id: &ConversationId) -> Option<(&SessionId, &Halt)> {
        let conv = self.state.conversations.get(id)?;
        let sid = conv.stop.as_ref().and(conv.session.as_ref())?;
        let halt = self.links.get(sid)?.halt.as_ref()?;
        (!halt.over).then_some((sid, halt))
    }

    /// Every answer counts the same, whenever it comes: work that is seen
    /// after "Stopped" was said makes the Stop unconfirmed again, with its
    /// own grace.
    pub(crate) fn on_halted(
        &mut self,
        sid: &SessionId,
        runs: Option<String>,
        background: Vec<String>,
    ) {
        let now = self.now;
        let link = self.links.get_mut(sid);
        let Some(halt) = link.and_then(|l| l.halt.as_mut()) else {
            return; // It was resumed meanwhile.
        };
        halt.hold(&background);
        halt.background = background;
        let id = self.state.sessions.get(sid).map(|s| s.conversation.clone());
        let Some(what) = runs else {
            (halt.runs, halt.over) = (None, true);
            // Some of it may have ended with what was stopped.
            let goes_on = halt.background.clone();
            let gone = std::mem::replace(&mut halt.held, goes_on.clone());
            let gone: Vec<_> = gone.into_iter().filter(|t| !goes_on.contains(t)).collect();
            if let Some(id) = id.filter(|_| !gone.is_empty()) {
                self.background_gone(&id, &gone);
            }
            return;
        };
        let first = halt.runs.replace(what.clone()).is_none();
        if std::mem::take(&mut halt.over) {
            halt.asked = now;
        }
        let Some(mut conv) = id
            .as_ref()
            .and_then(|id| self.state.conversations.get(id))
            .filter(|c| c.session.as_ref() == Some(sid))
            .cloned()
        else {
            return;
        };
        let id = conv.id.clone();
        if let Some(stop) = conv.stop.as_mut().filter(|s| s.confirmed_at.is_some()) {
            stop.confirmed_at = None;
            if let Some(halt) = self.links.get_mut(sid).and_then(|l| l.halt.as_mut()) {
                halt.asked = now;
            }
            self.found.insert(id.clone(), Found { what, ended: false });
            self.put_conversation(conv);
            self.emit(EventKind::StopChanged {
                conversation: id,
                stopped: true,
            });
        } else if first && !self.found.contains_key(&id) {
            let text = format!("Stopping: {what}. It has been asked to stop.");
            self.notice_home(&id, Vec::new(), text);
        }
    }

    /// Tells the person of a stopped conversation that work in its background
    /// ended with what was stopped, before they are told that it stopped.
    pub(crate) fn background_gone(&mut self, id: &ConversationId, gone: &[String]) {
        let text = format!(
            "This ran in the background here and has ended too: {}.",
            gone.join("; ")
        );
        self.notice_home(id, Vec::new(), text);
    }

    /// A harness that goes on past the grace, or says nothing, is ended as for
    /// a turn that was given; its observed end is then the evidence. What it
    /// ran in the background ends with it, and the person is told that first.
    pub(crate) fn halts_due(&mut self) {
        let (now, grace) = (self.now, self.config.interrupt_grace_ms);
        let asked: Vec<(ConversationId, SessionId)> = self
            .state
            .conversations
            .keys()
            .filter_map(|id| Some((id.clone(), self.halting(id)?.0.clone())))
            .collect();
        for (id, sid) in asked {
            // A turn that was given has its own grace, and is looked at first.
            let given = self.live_turn_of(&id).is_some();
            let Some(link) = self.links.get_mut(&sid) else {
                continue;
            };
            let leaving = link.leaving().is_some();
            let Some(halt) = link.halt.as_mut() else {
                continue;
            };
            if given {
                halt.asked = now;
            }
            if leaving || halt.asked.plus(grace) > now {
                continue;
            }
            let held = halt.held.clone();
            link.stays_ended = true;
            if let Some(found) = self.found.get_mut(&id) {
                found.ended = true;
                if !held.is_empty() {
                    self.background_gone(&id, &held);
                }
            } else {
                let why = self.waits_for(&id);
                self.tell_worker_ends(&id, &format!("Not stopped yet: {why}"), &held);
            }
            self.end_worker(&sid);
        }
    }

    /// The same for a turn that was given and goes on past the grace of a Stop.
    pub(crate) fn tell_given_ends(&mut self, t: &Turn) {
        let conv = self.state.conversations.get(&t.conversation);
        let link = self.link(&t.session);
        if link.ending.is_none() && conv.is_some_and(|c| c.stop.is_some()) {
            let why = "The current turn goes on though it was asked to stop";
            let held = link.background.unwrap_or_default();
            self.tell_worker_ends(&t.conversation, why, &held);
        }
    }

    /// Tells, before "Stopped", that the worker is ended and what goes with it.
    pub(crate) fn tell_worker_ends(&mut self, id: &ConversationId, why: &str, held: &[String]) {
        let with = if held.is_empty() {
            "Any command it left in the background ends with it.".into()
        } else {
            format!(
                "This runs in its background and ends too: {}.",
                held.join("; ")
            )
        };
        let text = format!("{why}. I end its worker. {with}");
        self.notice_home(id, Vec::new(), text);
    }

    /// Whether the worker that just ended was ended by the Stop, and nothing
    /// needs another before the resume: a stopped conversation without a
    /// worker runs nothing.
    pub(crate) fn stays_ended(&mut self, sid: &SessionId, link: &Link) -> bool {
        let id = self.state.sessions.get(sid).map(|s| &s.conversation);
        let stays = link.stays_ended
            && id.is_some_and(|id| {
                let conv = self.state.conversations.get(id);
                conv.is_some_and(|c| c.stop.is_some()) && !self.may_run(id)
            });
        if stays {
            self.ended_by_stop.insert(sid.clone());
        }
        stays
    }

    /// What a confirmed Stop may say: no more than what is known. One that
    /// was confirmed before says only what was found since.
    pub(crate) fn stopped_text(&mut self, id: &ConversationId) -> String {
        if let Some(Found { what, ended }) = self.found.remove(id) {
            let with = if ended { " with its worker" } else { "" };
            return format!(
                "After \"Stopped\", work was found here: {what}. It ended{with}. If it wrote something, you get it when you resume."
            );
        }
        let conv = self.state.conversations.get(id);
        let sid = conv.and_then(|c| c.session.as_ref());
        let link = sid.and_then(|s| self.links.get(s)).filter(|l| l.opened);
        let left = link.and_then(|l| l.halt.as_ref()).filter(|h| h.over);
        if link.is_some_and(|l| !l.caps().halt) {
            let harness = conv.and_then(|c| c.harness.as_ref());
            let harness = harness.map_or("harness", |h| h.as_str());
            return format!(
                "Stopped: no turn that was asked for here runs, and none starts until you resume it. The {harness} adapter cannot say whether its harness still runs something by itself."
            );
        }
        match left.map(|h| &h.background).filter(|l| !l.is_empty()) {
            Some(left) => format!(
                "Stopped. No turn runs in this conversation until you resume it. Not stopped, and still running in the background: {}. If its end opens a turn here before you resume, I end that turn.",
                left.join("; ")
            ),
            None => "Stopped. Nothing more runs in this conversation until you resume it.".into(),
        }
    }
}
