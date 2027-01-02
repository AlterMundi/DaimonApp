//! The person pauses everything for a time. The order is one, at the door of
//! the host; each entry reads it and gives it here to the conversation it
//! serves. It is no Stop: it ends by its date, also where nobody is there to
//! end it, and it takes nothing back. The conversations it keeps for projects
//! have no order of their own: each reads the one of the main conversation,
//! and is cut, rested and let go by itself.
//!
//! Until then the turn that runs is cut, and so is what the harness runs by
//! itself (`super::halt`), and nothing begins or goes on by itself. What the
//! person writes after the order is answered, in a turn of its own: the harness
//! is let go for it. Then what was cut with an observed end is given again, once.
//!
//! What may be given to the harness is decided in one place, [`Core::gate`]: by
//! one order ([`Order`]) of what the person wrote, of the pause and of their
//! Resume here; and by their Stop, which is a fence in the core's own numbers:
//! no work from before it is given again. Nobody keeps how long clocks stood still: whoever looks at a
//! date asks the host ([`Core::due`]).
//!
//! Only work of the harnesses waits: a notice, an alert or an answer to a
//! person goes out as always.

use super::Core;
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConversationId, HoldId, Order, Timestamp, TurnId, made_as};
use crate::model::{
    AttemptState, Author, Conversation, InterruptReason, Original, PauseRecord, Phase,
    SessionState, Turn, TurnKind, TurnResult, TurnState,
};

/// How much earlier than the order a clock may read, corrected as it runs.
const CLOCK_SLIPS_MS: u64 = 60_000;

/// Of a harness that is held and has no way to say what it runs.
const NOT_SAID: &str = "not known whether its harness runs something by itself";

/// How long a conversation stood paused between two moments, in milliseconds;
/// `None`: it cannot be known now.
pub type PausedMs = Box<dyn Fn(&ConversationId, Timestamp, Timestamp) -> Option<u64> + Send>;

/// The pause of everything that stands, as its row says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseRow {
    /// The person's order.
    pub order: Order,
    /// When it began to stand on this host.
    pub since: Timestamp,
    /// Until when it stands.
    pub until: Timestamp,
}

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
        /// What goes on in the background, by name. Of one let go for the
        /// person, all that its harness runs, subagents too: it is not asked to
        /// end that. Of one still held (a project's), what its end left, and
        /// where its harness cannot say it, that this is not known.
        background: Vec<String>,
    },
    /// The person took it out, by a Resume here.
    Lifted,
}

/// Whether an original may be given to the harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gate {
    Goes,
    /// It was given before: it goes in a turn that says so, with nothing but
    /// what the same turn had, which a pause cut; none: it asks for one alone.
    Again(Option<TurnId>),
    /// Until the end of the pause.
    Waits,
    /// Never: a pause cut it, and then the person stopped the conversation.
    Over,
}

impl Core {
    /// Whom to ask how long everything was paused; before that, it never was.
    pub fn ask_paused(&mut self, ask: PausedMs) -> Option<PausedMs> {
        self.paused_ms.replace(ask)
    }

    /// How long a clock of this conversation that began at `since` stood still.
    pub(crate) fn stood(&self, id: &ConversationId, since: Timestamp) -> Option<u64> {
        let ask = self.paused_ms.as_ref();
        ask.map_or(Some(0), |ask| ask(&self.address_of(id), since, self.now))
    }

    /// Whether a date that was set at `since` came, without the time that the
    /// person had this paused. Not while that cannot be known.
    pub(crate) fn due(&self, id: &ConversationId, since: Timestamp, at: Timestamp) -> bool {
        let came = |stood| at.plus(stood) <= self.now;
        at <= self.now && self.stood(id, since).is_some_and(came)
    }

    /// The pause that stands, or none: the same again changes nothing.
    pub fn set_pause(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        row: Option<PauseRow>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let has = core.conversation(conversation)?.pause;
            match row.filter(|r| !over(r.since, r.until, now)) {
                Some(row) if has.as_ref().is_none_or(|p| p.order != row.order) => {
                    core.place(conversation, row, has.is_some_and(|p| p.told));
                }
                None => core.pause_over(conversation),
                Some(_) => {}
            }
            Ok(())
        })
    }

    /// `told`: the person read here until when the one before would last.
    fn place(&mut self, conversation: &ConversationId, row: PauseRow, mut told: bool) {
        let PauseRow {
            order,
            since,
            until,
        } = row;
        self.put_pause(
            conversation,
            Some(PauseRecord {
                order,
                since,
                until,
                freed: Vec::new(),
                told: false,
            }),
        );
        self.pause_event("placed");
        if !self.paused(conversation) {
            return; // They resumed it after they ordered this.
        }
        for id in self.family(conversation) {
            self.cancel_checks(&id);
            let Some(t) = self.live_turn_of(&id) else {
                continue;
            };
            // The order was read late, and this answers what came after it.
            let mut given = t.originals.iter().filter_map(|o| self.original(o).ok());
            if t.kind == TurnKind::Originals
                && !t.originals.is_empty()
                && given.all(|o| self.after_order(&o, order))
            {
                self.freed(&id);
                continue;
            }
            self.request_interrupt(&t, InterruptReason::Hold);
            // One that a Stop or its deadline ends keeps that end.
            let live = self.state.turns.get(&t.id).filter(|t| t.is_live());
            if let Some(mut t) = live.cloned() {
                t.for_pause = true;
                told |= t.cut_by_pause() && t.state != TurnState::Preparing;
                self.put_turn(t);
            }
        }
        if told {
            self.tell_paused(conversation);
        }
    }

    /// Something that was cut waits here for the end of a pause: the person is
    /// told once, also where the pause that cut it was another.
    pub(crate) fn tell_held(&mut self, id: &ConversationId) {
        if self.queued_of(id).any(|o| self.cut_of(o).is_some()) {
            self.tell_paused(id);
        }
    }

    fn tell_paused(&mut self, id: &ConversationId) {
        let Some(until) = self.pause_of(id).filter(|p| !p.told).map(|p| p.until) else {
            return;
        };
        let time = super::turns::people_time(until);
        self.notice_home(
            id,
            Vec::new(),
            format!(
                "Paused with the rest until {time}: what was being done here was cut, and goes on by itself then. A message of yours that it had taken in is answered then too. Write here and I answer. /resume goes on now; /stop keeps this conversation stopped after that time."
            ),
        );
        self.change_pause(id, |p| p.told = true);
    }

    fn put_pause(&mut self, id: &ConversationId, pause: Option<PauseRecord>) {
        if let Some(conv) = self.state.conversations.get(id).cloned() {
            self.put_conversation(Conversation { pause, ..conv });
        }
    }

    fn change_pause(&mut self, id: &ConversationId, change: impl FnOnce(&mut PauseRecord)) {
        let main = self.address_of(id);
        let pause = self.state.conversations.get(&main);
        if let Some(mut pause) = pause.and_then(|c| c.pause.clone()) {
            change(&mut pause);
            self.put_pause(&main, Some(pause));
        }
    }

    /// The pause of everything that holds this conversation: not one that is
    /// over, nor one ordered before the person resumed it here.
    #[must_use]
    pub fn pause_of(&self, conversation: &ConversationId) -> Option<&PauseRecord> {
        let main = self.main_of(conversation)?;
        let pause = main.pause.as_ref()?;
        let held = !over(pause.since, pause.until, self.now) && main.resumed < Some(pause.order);
        held.then_some(pause)
    }

    /// Whether what comes by itself waits here for the end of the pause.
    #[must_use]
    pub fn paused(&self, conversation: &ConversationId) -> bool {
        self.pause_of(conversation).is_some()
    }

    /// The person's last Resume here.
    #[must_use]
    pub fn resumed_last(&self, conversation: &ConversationId) -> Option<Order> {
        self.main_of(conversation)?.resumed
    }

    /// The person resumes the conversation, by a message of `asked`, or now.
    pub(crate) fn resumed(&mut self, conversation: &ConversationId, asked: Option<Order>) {
        let was = self.paused(conversation);
        let asked = asked.unwrap_or_else(|| Order::core(self.now, self.state.counter));
        if let Some(mut conv) = self.state.conversations.get(conversation).cloned() {
            conv.resumed = conv.resumed.max(Some(asked));
            self.put_conversation(conv);
        }
        if was && !self.paused(conversation) {
            self.pause_event("lifted");
            self.out_of_pause(conversation);
        }
    }

    /// Whether the harness is to run nothing at all: stopped, or paused and
    /// not let go to answer the person.
    pub(crate) fn must_rest(&self, conversation: &ConversationId) -> bool {
        self.stopped(conversation)
            || self
                .pause_of(conversation)
                .is_some_and(|p| !p.freed.contains(conversation))
    }

    /// The turn that had taken it in last, if a pause cut that one.
    fn cut_of(&self, o: &Original) -> Option<&Turn> {
        let given = o.attempts.iter().rev();
        let mut given = given.filter_map(|a| self.state.attempts.get(a));
        let last = given.find(|a| a.state != AttemptState::NotSent);
        let turn = last.and_then(|a| self.state.turns.get(&a.turn));
        turn.filter(|t| match &t.state {
            TurnState::Finished { result, .. } => {
                t.cut_by_pause() && matches!(result, TurnResult::Interrupted { .. })
            }
            _ => false,
        })
    }

    /// What may be given to the harness, and how: every original passes here
    /// each time it is to be, also after its turn was withdrawn or refused.
    pub(crate) fn gate(&self, o: &Original) -> Gate {
        let cut = self.cut_of(o);
        let fence = self.main_of(&o.conversation).and_then(|c| c.fence);
        let waits = |p: &PauseRecord| cut.is_some() || !self.after_order(o, p.order);
        if cut.is_some_and(|t| made_as(t.id.as_str()) <= fence) {
            Gate::Over
        } else if self.pause_of(&o.conversation).is_some_and(waits) {
            Gate::Waits
        } else if cut.is_some() || o.again.is_some() {
            Gate::Again(cut.map(|t| t.id.clone()))
        } else {
            Gate::Goes
        }
    }

    /// Whether the paired person wrote it here after that.
    fn after_order(&self, o: &Original, order: Order) -> bool {
        o.order() > order && o.consultation.is_none() && self.wrote_paired(o)
    }

    /// Ends what waits to be given and never will be.
    pub(crate) fn end_vetoed(&mut self, id: &ConversationId) {
        let refused = self.state.idx.retained.iter();
        let refused = refused.filter_map(|o| self.state.originals.get(o));
        let waits = refused.filter(|o| &o.conversation == id);
        let all = self.queued_of(id).chain(waits);
        let vetoed = all.filter(|o| self.gate(o) == Gate::Over);
        let vetoed: Vec<_> = vetoed.map(|o| o.id.clone()).collect();
        for o in vetoed {
            self.force_phase(&o, Phase::Interrupted);
            self.release_obligation(&o);
        }
    }

    /// Whether the paired person wrote or forwarded it: the one answer to that,
    /// by the identifier they have on its client.
    #[must_use]
    pub fn wrote_paired(&self, o: &Original) -> bool {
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
            || !(self.queued_of(id)).any(|o| !matches!(self.gate(o), Gate::Waits | Gate::Over))
        {
            return;
        }
        self.freed(id);
        self.worker_again(id);
        self.halt(id);
    }

    fn freed(&mut self, id: &ConversationId) {
        self.change_pause(id, |p| p.freed.push(id.clone()));
    }

    /// The workers that ended for a Stop or a pause begin again, a project's
    /// once it has work; whether the one of this conversation did.
    pub(crate) fn workers_again(&mut self, conversation: &ConversationId) -> bool {
        for child in self.children_of(conversation) {
            let child = self.state.conversations.get(&child);
            if let Some(sid) = child.and_then(|c| c.session.clone()) {
                self.ended_by_stop.remove(&sid);
            }
        }
        self.worker_again(conversation)
    }

    /// The same for one of them.
    fn worker_again(&mut self, id: &ConversationId) -> bool {
        let conv = self.state.conversations.get(id);
        let ended = conv.and_then(|c| c.session.clone());
        let again = ended.is_some_and(|sid| self.ended_by_stop.remove(&sid));
        let again = again && !self.state.is_child(id);
        if again {
            self.restart_worker(id);
        }
        again
    }

    fn restart_worker(&mut self, conversation: &ConversationId) {
        let session = self
            .state
            .conversations
            .get(conversation)
            .and_then(|c| c.session.clone());
        if let Some(sid) = session {
            if let Some(s) = self.state.sessions.get(&sid).cloned() {
                if s.state != SessionState::Archived && !self.links.contains_key(&sid) {
                    self.effect(super::Effect::Start {
                        session: sid,
                        harness: s.harness,
                    });
                }
            }
        }
    }

    /// The pauses whose date came, also while nobody served.
    pub(crate) fn pauses_due(&mut self) {
        let due = |p: &PauseRecord| over(p.since, p.until, self.now);
        let all = self.state.conversations.values();
        let due = all.filter(|c| c.pause.as_ref().is_some_and(due));
        let due: Vec<ConversationId> = due.map(|c| c.id.clone()).collect();
        for id in due {
            self.pause_over(&id);
        }
    }

    fn pause_over(&mut self, conversation: &ConversationId) {
        let conv = self.state.conversations.get(conversation);
        let Some(pause) = conv.and_then(|c| c.pause.as_ref()) else {
            return;
        };
        let held = conv.is_some_and(|c| c.resumed < Some(pause.order));
        self.put_pause(conversation, None);
        self.pause_event("released");
        if held {
            self.out_of_pause(conversation);
        }
    }

    /// Out of the pause: the conversation goes on, unless it is stopped.
    fn out_of_pause(&mut self, conversation: &ConversationId) {
        for id in self.family(conversation) {
            if self.live_turn_of(&id).is_none() {
                // No stop hook asks for a step that was cut or refused.
                self.arm_resume(&id);
            }
        }
        if !self.stopped(conversation) {
            self.workers_again(conversation);
        }
    }

    /// What an answer in the pause says of the rest.
    pub(crate) fn paused_line(&self, turn: &TurnId) -> Option<String> {
        let turn = self.state.turns.get(turn)?;
        let until = super::turns::people_time(self.pause_of(&turn.conversation)?.until);
        Some(format!("What was here before is paused until {until}."))
    }

    /// How the conversation stands in the pause; `None`: there is none.
    #[must_use]
    pub fn pause_state(&self, conversation: &ConversationId) -> Option<Paused> {
        let Some(pause) = self.pause_of(conversation) else {
            let main = self.main_of(conversation)?;
            let order = main.pause.as_ref()?.order;
            return (main.resumed >= Some(order)).then_some(Paused::Lifted);
        };
        // A Stop here holds also what was let go.
        let freed = |id: &&ConversationId| !self.must_rest(id) && pause.freed.contains(id);
        let family = self.family(conversation);
        let mut runs = family.iter().filter(|id| self.may_run(id));
        if let Some(id) = runs.find(|id| !freed(id)) {
            return Some(Paused::Stopping(self.of_project(id, self.waits_for(id))));
        }
        if !family.iter().any(|id| freed(&id)) {
            let (background, mute) = self.goes_on_after(conversation);
            return Some(Paused::Stopped { background, mute });
        }
        let runs = |id: &ConversationId| {
            let conv = self.state.conversations.get(id)?;
            let link = self.links.get(conv.session.as_ref()?)?;
            let tasks = link.background.iter().flatten().cloned();
            Some(tasks.map(|t| self.of_project(id, t)).collect::<Vec<_>>())
        };
        // Each of its own source, once; nobody is let go to be asked.
        let background = family.iter().flat_map(|id| {
            if freed(&id) {
                return runs(id).unwrap_or_default();
            }
            let (mut left, mute) = self.goes_on_in(id);
            if mute {
                left.push(self.of_project(id, NOT_SAID.into()));
            }
            left
        });
        let background = background.collect();
        Some(Paused::Answering { background })
    }

    fn pause_event(&mut self, change: &str) {
        self.emit(EventKind::Hold {
            hold: HoldId::new("pause"),
            change: change.into(),
        });
    }
}

/// Its date came, or the clock was set back to before the order: it never
/// lasts longer than its length.
fn over(since: Timestamp, until: Timestamp, now: Timestamp) -> bool {
    until <= now || now.plus(CLOCK_SLIPS_MS) < since
}
