//! A person's Stop reaches every turn, also one that nobody gave: work that a
//! turn left in the background ends and wakes its harness, or a subagent goes
//! on. The core knows only the turns it gave, so it asks the adapter (contract
//! 1.15, `halt`), and "Stopped" waits for its answer that no turn runs, or for
//! the observed end of the worker. No answer is never taken for one, and an
//! answer holds only until the next: while the conversation is stopped the
//! adapter goes on watching, and whatever it sees is ended the same way.

use super::{Core, Found, Halt, Link};
use crate::contract::Request;
use crate::ids::{ConversationId, SessionId};
use crate::model::{Author, StopRecord, Turn};

/// Its human was told that it stopped, and nothing since.
fn told_before(stop: &StopRecord) -> bool {
    stop.said || stop.confirmed_at.is_some()
}

impl Core {
    /// Whether the human was told that this conversation stopped: a project's
    /// own (#1784) stops with the one they wrote in.
    fn told_stopped(&self, id: &ConversationId) -> bool {
        self.stop_of(id).is_some_and(told_before)
    }

    /// The words, with the project whose conversation it was.
    pub(crate) fn of_project(&self, id: &ConversationId, what: String) -> String {
        match self.project_of(id).filter(|_| self.state.is_child(id)) {
            Some(project) => format!("project {project}: {what}"),
            None => what,
        }
    }

    /// Asks the harness of a stopped conversation to end every turn, and lets
    /// go of it once the conversation is resumed.
    pub(crate) fn halt(&mut self, id: &ConversationId) {
        let Some(conv) = self.state.conversations.get(id) else {
            return;
        };
        let (stopped, now) = (self.must_rest(id), self.listened);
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
        // Let go of with the number it was asked with.
        let order = link.halt.as_ref().map_or(self.halt_order + 1, |h| h.order);
        self.halt_order = self.halt_order.max(order);
        link.halt = stopped.then_some(Halt {
            order,
            asked: now,
            runs: None,
            over: false,
            background: Vec::new(),
            held: link.background.clone().unwrap_or_default(),
        });
        self.send(&sid, Request::Halt { order, on: stopped });
    }

    /// The question of a Stop whose last answer, if there is one, is not that
    /// no turn runs: something may run.
    pub(crate) fn halting(&self, id: &ConversationId) -> Option<(&SessionId, &Halt)> {
        let conv = self.state.conversations.get(id)?;
        let sid = conv.session.as_ref().filter(|_| self.must_rest(id))?;
        let halt = self.links.get(sid)?.halt.as_ref()?;
        (!halt.over).then_some((sid, halt))
    }

    /// Every answer counts the same, whenever it comes: work that is seen
    /// after "Stopped" was said makes the Stop unconfirmed again, with its
    /// own grace.
    pub(crate) fn on_halted(
        &mut self,
        sid: &SessionId,
        order: u64,
        runs: Option<String>,
        background: Vec<String>,
    ) {
        let now = self.listened;
        let link = self.links.get_mut(sid);
        let halt = link.and_then(|l| l.halt.as_mut());
        let Some(halt) = halt.filter(|h| h.order == order) else {
            return; // It was resumed meanwhile, and perhaps stopped again.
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
        let Some(conv) = id
            .as_ref()
            .and_then(|id| self.state.conversations.get(id))
            .filter(|c| c.session.as_ref() == Some(sid))
        else {
            return;
        };
        let id = conv.id.clone();
        // The confirmation itself is withdrawn by the pump (`confirm_stop`).
        if self.told_stopped(&id) {
            let what = self.of_project(&id, what);
            let found = self.found.entry(self.address_of(&id)).or_default();
            found.what.get_or_insert(what);
        } else if first && self.stopped(&id) {
            let text = format!("Stopping: {what}. It has been asked to stop.");
            self.notice_home(&id, Vec::new(), text);
        }
    }

    /// Keeps the resume by `by`, asked at `asked`, for the moment a new worker
    /// confirms the Stop. False where that is not all it waits for.
    pub(crate) fn resumes_later(&mut self, id: &ConversationId, by: &Author) -> bool {
        if self.found.contains_key(id) {
            return false;
        }
        let Some(mut conv) = self.state.conversations.get(id).cloned() else {
            return false;
        };
        let Some(stop) = conv.stop.as_mut().filter(|s| told_before(s)) else {
            return false;
        };
        stop.resume = Some(by.clone());
        self.put_conversation(conv);
        true
    }

    /// Whether a resume waits for the Stop to be confirmed ([`Self::resumes_later`]).
    #[must_use]
    pub fn resume_kept(&self, id: &ConversationId) -> bool {
        let stop = (self.state.conversations.get(id)).and_then(|c| c.stop.as_ref());
        stop.is_some_and(|s| s.resume.is_some())
    }

    /// The human was just told again that it is stopping: "Stopped" follows.
    pub(crate) fn say_stopped_again(&mut self, id: &ConversationId) {
        if let Some(mut conv) = self.state.conversations.get(id).cloned()
            && let Some(stop) = conv.stop.as_mut().filter(|s| told_before(s))
        {
            (stop.confirmed_at, stop.said) = (None, false);
            self.put_conversation(conv);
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
        let (now, grace) = (self.listened, self.config.interrupt_grace_ms);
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
            if leaving || now.0.saturating_sub(halt.asked.0) < grace {
                continue;
            }
            let held = halt.held.clone();
            link.stays_ended = true;
            let home = self.address_of(&id);
            if self.found.contains_key(&home) || self.told_stopped(&id) {
                // Told once it is seen to have ended (`stopped_text`).
                let found = self.found.entry(home).or_default();
                found.ended.get_or_insert_default().extend(held);
            } else {
                let why = self.waits_for(&id);
                self.tell_worker_ends(&id, &format!("Not stopped yet: {why}"), &held);
            }
            self.end_worker(&sid);
        }
    }

    /// The same for a turn that was given and goes on past the grace of a Stop.
    pub(crate) fn tell_given_ends(&mut self, t: &Turn) {
        let link = self.link(&t.session);
        if link.ending.is_none() && self.must_rest(&t.conversation) {
            let why = "The current turn goes on though it was asked to stop";
            let held = link.background.unwrap_or_default();
            self.tell_worker_ends(&t.conversation, why, &held);
        }
    }

    /// Tells, before "Stopped", that the worker is ended and what goes with it.
    pub(crate) fn tell_worker_ends(&mut self, id: &ConversationId, why: &str, held: &[String]) {
        let with = if held.is_empty() {
            "any command it left in the background".into()
        } else {
            format!("what runs in its background: {}", held.join("; "))
        };
        let text = format!("{why}. I end its worker, and with it {with}.");
        self.notice_home(id, Vec::new(), text);
    }

    /// Whether the worker that just ended was ended by the Stop, and nothing
    /// needs another before the resume: a stopped conversation without a
    /// worker runs nothing.
    pub(crate) fn stays_ended(&mut self, sid: &SessionId, link: &Link) -> bool {
        let id = self.state.sessions.get(sid).map(|s| &s.conversation);
        let stays =
            link.stays_ended && id.is_some_and(|id| self.must_rest(id) && !self.may_run(id));
        if stays {
            self.ended_by_stop.insert(sid.clone());
        }
        stays
    }

    /// What a confirmed Stop may say: no more than what is known. One that
    /// was confirmed before says only what was found since.
    pub(crate) fn stopped_text(&mut self, id: &ConversationId) -> String {
        if let Some(Found { what, ended }) = self.found.remove(id) {
            let with = match &ended {
                None => String::new(),
                Some(held) if held.is_empty() => " with its worker".into(),
                Some(held) => format!(
                    " with its worker, and so did what ran in its background: {}",
                    held.join("; ")
                ),
            };
            return match what {
                Some(what) => format!(
                    "After \"Stopped\", work was found here: {what}. It ended{with}. If it wrote something, you get it when you resume."
                ),
                None => format!(
                    "After \"Stopped\", a new worker here did not say whether something runs. All it ran ended{with}."
                ),
            };
        }
        self.stopped_words(id)
    }

    /// What goes on in the background of a conversation whose turns ended, by
    /// name, and whether its harness cannot say what it runs by itself.
    pub(crate) fn goes_on_after(&self, id: &ConversationId) -> (Vec<String>, bool) {
        let mut left = Vec::new();
        let mut mute = false;
        for of in self.family(id) {
            let (its, silent) = self.goes_on_in(&of);
            left.extend(its);
            mute |= silent;
        }
        (left, mute)
    }

    /// The same of one of them alone: what the end of its turns confirmed.
    pub(crate) fn goes_on_in(&self, id: &ConversationId) -> (Vec<String>, bool) {
        let conv = self.state.conversations.get(id);
        let sid = conv.and_then(|c| c.session.as_ref());
        let Some(link) = sid.and_then(|s| self.links.get(s)).filter(|l| l.opened) else {
            return (Vec::new(), false);
        };
        let halt = link.halt.as_ref().filter(|h| h.over);
        let left = halt.map_or(&[][..], |h| &h.background).iter();
        let left = left.map(|what| self.of_project(id, what.clone()));
        (left.collect(), !link.caps().halt)
    }

    /// What is known of a conversation that stopped, in words for a person.
    #[must_use]
    pub fn stopped_words(&self, id: &ConversationId) -> String {
        let conv = self.state.conversations.get(id);
        let (left, mute) = self.goes_on_after(id);
        if mute {
            let harness = conv.and_then(|c| c.harness.as_ref());
            let harness = harness.map_or("harness", |h| h.as_str());
            return format!(
                "Stopped: no turn that was asked for here runs, and none starts until you resume it. The {harness} adapter cannot say whether its harness still runs something by itself."
            );
        }
        if left.is_empty() {
            "Stopped. Nothing more runs in this conversation until you resume it.".into()
        } else {
            format!(
                "Stopped. No turn runs in this conversation until you resume it. Not stopped, and still running in the background: {}. If its end opens a turn here before you resume, I end that turn.",
                left.join("; ")
            )
        }
    }
}
