//! The person pauses everything for a time. The order is one, at the door of
//! the host; each entry reads it and applies it here to the conversation it
//! serves. It is no Stop: it ends by its date, also where nobody is there to
//! end it, and it takes nothing back.
//!
//! Until then the turn that runs is cut, and so is what the harness runs by
//! itself (`super::halt`); no step of a goal, no request, return or event
//! begins a turn; no wait ends and no commission is checked. What the person
//! writes after the order is answered: the harness is let go for it, and the
//! rest goes on waiting. Then what was cut with an observed end is given
//! again, the goal goes on, and the dates of the waits and checks are as much
//! later as they stood still. What has no known end stays uncertain.
//!
//! Only work of the harnesses waits: a notice, an alert or an answer to a
//! person goes out as always.

use super::Core;
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConversationId, HoldId, Timestamp};
use crate::model::{
    AttemptState, Author, GoalStatus, InterruptReason, Original, PauseRecord, Phase, TurnKind,
    TurnResult, TurnState,
};

/// How much earlier than the order a clock may read, corrected as it runs.
const CLOCK_SLIPS_MS: u64 = 60_000;

/// How a conversation stands in the pause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Paused {
    /// Something may still run: what is waited for.
    Stopping(String),
    /// Nothing runs that was asked for, by an observed end.
    Stopped {
        /// What goes on in the background, by name.
        background: Vec<String>,
        /// Its harness cannot say whether it runs something by itself.
        mute: bool,
    },
    /// It answers what the person wrote after the order.
    Answering {
        /// What its harness runs in the background, subagents too, by name:
        /// let go for the person, it is not asked to end that.
        background: Vec<String>,
    },
    /// The person took it out, by a Resume or a Stop here.
    Lifted,
}

impl Core {
    /// The person paused everything until `until`; they ordered it at `at`.
    /// The same order again changes nothing, and neither does one that is over.
    pub fn pause_everything(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        order: &str,
        at: Timestamp,
        until: Timestamp,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.pauses_due();
            let mut conv = core.conversation(conversation)?;
            if until <= core.now || conv.pause.as_ref().is_some_and(|p| p.order == order) {
                return Ok(());
            }
            if conv.pause.as_ref().is_some_and(|p| p.lifted) {
                // Its own clocks are settled before another begins.
                core.pause_over(conversation);
                conv = core.conversation(conversation)?;
            }
            let before = conv.pause.take();
            let since = before.map_or(core.now, |p| p.since);
            conv.pause = Some(PauseRecord {
                order: order.into(),
                at,
                until,
                since,
                freed: Vec::new(),
                lifted: false,
            });
            core.put_conversation(conv);
            core.pause_event(order, "placed");
            let mut cut = false;
            for id in core.family(conversation) {
                core.cancel_checks(&id);
                let Some(t) = core.live_turn_of(&id) else {
                    continue;
                };
                // The order was read late, and this answers what the person
                // wrote after it. A step of the goal that took that in is work
                // from before: it is cut, and the message given again at once.
                let mut given = t.originals.iter().filter_map(|o| core.original(o).ok());
                if t.kind == TurnKind::Originals
                    && !t.originals.is_empty()
                    && given.all(|o| core.passes_pause(&o))
                {
                    core.freed(&id);
                    continue;
                }
                core.request_interrupt(&t, InterruptReason::Hold);
                let Some(mut t) = core.state.turns.get(&t.id).cloned() else {
                    continue;
                };
                // One that a Stop or its deadline ends keeps that end.
                if t.is_live()
                    && matches!(t.interrupt_requested, Some((_, InterruptReason::Hold)))
                {
                    cut |= t.state != TurnState::Preparing;
                    t.for_pause = true;
                    core.put_turn(t);
                }
            }
            if cut {
                let time = super::turns::people_time(until);
                core.notice_home(
                    conversation,
                    Vec::new(),
                    format!(
                        "Paused with the rest until {time}: what was being done here was cut, and goes on by itself then. Write here and I answer. /resume goes on now; /stop keeps this conversation stopped after that time."
                    ),
                );
            }
            Ok(())
        })
    }

    /// The person ended the pause of everything before its date.
    pub fn end_pause(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.pause_over(conversation);
            Ok(())
        })
    }

    /// The order this conversation is under, also where it was taken out of it.
    #[must_use]
    pub fn pause_of(&self, conversation: &ConversationId) -> Option<&PauseRecord> {
        let pause = self.main_of(conversation)?.pause.as_ref()?;
        (!over(pause, self.now)).then_some(pause)
    }

    /// Whether what comes by itself waits here for the end of the pause.
    #[must_use]
    pub fn paused(&self, conversation: &ConversationId) -> bool {
        self.pause_of(conversation).is_some_and(|p| !p.lifted)
    }

    /// Whether nobody's commission is checked: they are asked of others too,
    /// which the pause holds although this one was taken out of it.
    pub(crate) fn clocks_stand(&self, conversation: &ConversationId) -> bool {
        self.pause_of(conversation).is_some()
    }

    /// Whether the harness is to run nothing at all: stopped, or paused and
    /// not let go to answer the person.
    pub(crate) fn must_rest(&self, conversation: &ConversationId) -> bool {
        let paused = |p: &PauseRecord| !p.lifted && !p.freed.contains(conversation);
        self.stopped(conversation) || self.pause_of(conversation).is_some_and(paused)
    }

    /// What waits for the end of the pause: all but what the paired person
    /// wrote after the order.
    pub(crate) fn waits_on_pause(&self, o: &Original) -> bool {
        self.paused(&o.conversation) && !self.passes_pause(o)
    }

    fn passes_pause(&self, o: &Original) -> bool {
        // By the surface's own date, to the second: when it was read says
        // nothing of what came first.
        let sent = o.envelope.as_ref().and_then(|e| e.sent_at);
        let after = |p: &PauseRecord| sent.map_or(o.written_at() > p.at, |sent| sent >= p.at);
        self.pause_of(&o.conversation).is_some_and(after)
            && o.consultation.is_none()
            && self.wrote_paired(o)
    }

    /// Whether the paired person wrote or forwarded it.
    pub(crate) fn wrote_paired(&self, o: &Original) -> bool {
        let Author::Human { id } = &o.author else {
            return false;
        };
        let known = self.config.adapter.base_context.as_ref();
        let human = known.and_then(|b| b.human.as_ref());
        !o.tribe_member() && human.is_none_or(|h| h.resolve(o.surface.client(), id.as_str()).paired)
    }

    /// The person wrote here and nothing runs any more: the harness is let go
    /// before it is given that, and the pause does not ask it again. What it
    /// begins for the person is theirs.
    pub(crate) fn free_for_person(&mut self, id: &ConversationId) {
        if !self.paused(id)
            || !self.must_rest(id)
            || self.stopped(id)
            || self.may_run(id)
            || !self.queued_of(id).any(|o| self.passes_pause(o))
        {
            return;
        }
        self.freed(id);
        self.worker_again(id);
        self.halt(id);
    }

    fn freed(&mut self, id: &ConversationId) {
        let main = self.address_of(id);
        let conv = self.state.conversations.get(&main).cloned();
        if let Some(mut conv) = conv
            && let Some(pause) = conv.pause.as_mut()
        {
            pause.freed.push(id.clone());
            self.put_conversation(conv);
        }
    }

    /// The person stopped it: what the pause cut ends as with any Stop, and
    /// no Resume gives it again.
    pub(crate) fn drop_paused(&mut self, id: &ConversationId) {
        let cut = self.queued_of(id).filter(|o| self.paused_before(o));
        let cut: Vec<_> = cut.map(|o| o.id.clone()).collect();
        for o in cut {
            self.force_phase(&o, Phase::Interrupted);
            self.release_obligation(&o);
        }
        // One that is still ending.
        if let Some(mut t) = self.live_turn_of(id).filter(|t| t.for_pause) {
            t.for_pause = false;
            self.put_turn(t);
        }
    }

    /// Workers that ended for a Stop or a pause begin again. A project's does
    /// once it has work.
    pub(crate) fn workers_again(&mut self, conversation: &ConversationId) {
        for child in self.children_of(conversation) {
            if let Some(sid) = self
                .state
                .conversations
                .get(&child)
                .and_then(|c| c.session.clone())
            {
                self.ended_by_stop.remove(&sid);
            }
        }
        self.worker_again(conversation);
    }

    fn worker_again(&mut self, id: &ConversationId) {
        let conv = self.state.conversations.get(id);
        let ended = conv.and_then(|c| c.session.clone());
        if ended.is_some_and(|sid| self.ended_by_stop.remove(&sid)) && !self.state.is_child(id) {
            self.restart_worker(id);
        }
    }

    /// The person takes one conversation out of the pause: it goes on, or
    /// waits for the Resume of its Stop.
    pub(crate) fn lift_pause(&mut self, conversation: &ConversationId) {
        if !self.paused(conversation) {
            return;
        }
        let Some(mut conv) = self.state.conversations.get(conversation).cloned() else {
            return;
        };
        let Some(pause) = conv.pause.as_mut() else {
            return;
        };
        pause.lifted = true;
        let (order, since) = (pause.order.clone(), pause.since);
        self.put_conversation(conv);
        self.pause_event(&order, "lifted");
        self.unpause(conversation, since, self.now);
    }

    /// The pauses whose date came, also while nobody served.
    pub(crate) fn pauses_due(&mut self) {
        let due =
            |c: &&crate::model::Conversation| c.pause.as_ref().is_some_and(|p| over(p, self.now));
        let all = self.state.conversations.values().filter(due);
        let due: Vec<ConversationId> = all.map(|c| c.id.clone()).collect();
        for id in due {
            self.pause_over(&id);
        }
    }

    fn pause_over(&mut self, conversation: &ConversationId) {
        let Some(mut conv) = self.state.conversations.get(conversation).cloned() else {
            return;
        };
        let Some(pause) = conv.pause.take() else {
            return;
        };
        self.put_conversation(conv);
        self.pause_event(&pause.order, "released");
        let end = self.now.min(pause.until);
        if !pause.lifted {
            self.unpause(conversation, pause.since, end);
        }
        // Nobody's check was counted meanwhile.
        for id in self.family(conversation) {
            self.checks_later(&id, pause.since, end);
        }
    }

    /// The conversation goes on as it was: its waits have the time they had.
    fn unpause(&mut self, conversation: &ConversationId, since: Timestamp, end: Timestamp) {
        for id in self.family(conversation) {
            self.waits_later(&id, since, end);
            if self.live_turn_of(&id).is_none() {
                // No stop hook asks for a step that was cut or refused.
                self.arm_resume(&id);
            }
        }
        if !self.stopped(conversation) {
            self.workers_again(conversation);
        }
    }

    fn waits_later(&mut self, id: &ConversationId, since: Timestamp, end: Timestamp) {
        let later = |at: Timestamp, from: Timestamp| at.plus(stood(since.max(from), end));
        if let Some(mut g) = self.state.goals.get(id).cloned()
            && g.status == GoalStatus::Active
            && let Some(wait) = g.waiting.as_mut()
            && let Some(deadline) = wait.deadline
        {
            wait.deadline = Some(later(deadline, wait.since));
            self.put_goal(g);
        }
        for mut c in self.asked_by(id) {
            if let Some(wait) = c.commission.as_mut().and_then(|m| m.wait.as_mut())
                && let Some(deadline) = wait.deadline
            {
                wait.deadline = Some(later(deadline, wait.since));
                self.put_consultation(c);
            }
        }
    }

    fn checks_later(&mut self, id: &ConversationId, since: Timestamp, end: Timestamp) {
        for mut c in self.asked_by(id) {
            c.deadline = c.deadline.plus(stood(since.max(c.opened_at), end));
            self.put_consultation(c);
        }
        let owed = self.state.idx.owed.iter();
        let owed: Vec<Original> = owed
            .filter_map(|o| self.state.originals.get(o))
            .filter(|o| &o.conversation == id)
            .cloned()
            .collect();
        for mut o in owed {
            let from = since.max(o.receipts.reception);
            if let Some(at) = o.commission.as_mut().and_then(|m| m.check_at.as_mut()) {
                *at = at.plus(stood(from, end));
                self.put_original(o);
            }
        }
    }

    fn asked_by(&self, id: &ConversationId) -> Vec<crate::model::Consultation> {
        let asked = self.state.idx.asked.iter();
        asked
            .filter_map(|c| self.state.consultations.get(c))
            .filter(|c| &c.from == id)
            .cloned()
            .collect()
    }

    /// Whether the turn that had this last was cut by a pause.
    pub(crate) fn paused_before(&self, o: &Original) -> bool {
        let given = o.attempts.iter().rev();
        let mut given = given.filter_map(|a| self.state.attempts.get(a));
        let last = given.find(|a| a.state != AttemptState::NotSent);
        let turn = last.and_then(|a| self.state.turns.get(&a.turn));
        turn.is_some_and(|t| {
            let ended = |s: &TurnState| match s {
                TurnState::Finished { result, .. } => {
                    matches!(result, TurnResult::Interrupted { .. })
                }
                _ => false,
            };
            t.for_pause && ended(&t.state)
        })
    }

    /// How the conversation stands in the pause; `None`: it is under none.
    #[must_use]
    pub fn pause_state(&self, conversation: &ConversationId) -> Option<Paused> {
        let pause = self.pause_of(conversation)?;
        if pause.lifted {
            return Some(Paused::Lifted);
        }
        let family = self.family(conversation);
        let bound = |id: &&ConversationId| self.may_run(id) && !pause.freed.contains(id);
        if family.iter().any(|id| bound(&id)) {
            return Some(Paused::Stopping(self.waits_for(conversation)));
        }
        if !pause.freed.is_empty() {
            let runs = |id: &ConversationId| {
                let conv = self.state.conversations.get(id)?;
                let link = self.links.get(conv.session.as_ref()?)?;
                let tasks = link.background.iter().flatten().cloned();
                Some(tasks.map(|t| self.of_project(id, t)).collect::<Vec<_>>())
            };
            let freed = family.iter().filter(|id| pause.freed.contains(id));
            let background = freed.filter_map(runs).flatten().collect();
            return Some(Paused::Answering { background });
        }
        let (background, mute) = self.goes_on_after(conversation);
        Some(Paused::Stopped { background, mute })
    }

    fn pause_event(&mut self, order: &str, change: &str) {
        self.emit(EventKind::Hold {
            hold: HoldId::new(format!("pause:{order}")),
            change: change.into(),
        });
    }
}

/// Its date came, or the clock was set back to before the order: it never
/// lasts longer than its length.
fn over(pause: &PauseRecord, now: Timestamp) -> bool {
    pause.until <= now || now.plus(CLOCK_SLIPS_MS) < pause.at
}

/// How long a clock that began at `from` stood still until `end`.
fn stood(from: Timestamp, end: Timestamp) -> u64 {
    end.0.saturating_sub(from.0)
}
