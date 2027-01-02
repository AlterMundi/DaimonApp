//! The crossing to another release, between one turn and the next. The work
//! is ended by the release that began it, so a conversation says itself when
//! it is at rest: the question of a restart (`restart.rs`), and then the word
//! of its adapter, which knows what its harness runs. Until that word comes
//! nothing is taken from the queue, and with it the host leaves
//! ([`Core::leaves`]) in the same step: what came meanwhile stays in the
//! durable queue. Where something still runs nothing is held: turns and goal
//! go on here, and it is asked again. No word is not rest.
//!
//! One that keeps others for its projects (#1784) crosses with all of them,
//! and where their turns overlap there is never a moment with all at rest. So
//! one is made, within a bound ([`Gathers`]): no new turn begins until those
//! that run end by themselves. None is cut, and what comes waits.

use std::collections::BTreeSet;

use super::Core;
use crate::contract::{AdapterEvent, ContinuationRefusal, Request};
use crate::ids::{ConversationId, Listened, Order, SessionId, Timestamp, TurnId};
use crate::model::{Author, DeliveryKind, DeliveryState, TopicCreationState};

/// What only the entry knows of its own replacement. Called on the core's
/// thread, at each step.
pub trait Successor: Send + Sync + std::fmt::Debug {
    /// Another release is to serve instead of this one.
    fn wanted(&self) -> bool;
    /// What only the entry knows to be in the way now, in words: work of its
    /// own that would be lost, or a pause that the other release does not
    /// read. `resumed`: the person's last Resume of the conversation.
    fn waits(&self, resumed: Option<Order>) -> Option<String>;
    /// Nothing of the entry's own begins any more; false where some goes on.
    fn closes(&self) -> bool;
    /// Whether the release that is wanted serves the conversations kept for
    /// projects: one from before them does not. `None`: not known yet. Asked
    /// only where there are some, and answered at once.
    fn serves_projects(&self) -> Option<bool>;
    /// The same, whether it knows what a microphone heard (#2189).
    fn knows_heard(&self) -> Option<bool>;
}

/// Whether the session of a conversation serves here, for a release that is
/// tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stands {
    /// It opened then, and its worker has not ended since.
    Since(Timestamp),
    /// It has none that is to run now.
    Alone,
    /// It has not opened yet.
    Opens,
    /// It did not, more than once.
    Fails,
    /// It did not, and its harness says that it is for its account: no
    /// release changes that.
    Account,
}

/// What an adapter was asked, and what its harness runs by its answer.
#[derive(Debug, Clone)]
pub(crate) struct Rest {
    at: Listened,
    /// Since when it is asked, over and over.
    since: Listened,
    /// What held it by the answer before, until this one comes.
    last: Option<String>,
    said: Option<Result<(), String>>,
}

impl Rest {
    /// Nothing more is given to a harness while it may still say that it
    /// rests; one that said nothing the last time is not waited for again.
    fn asked(&self) -> End {
        match self.last.as_deref() {
            Some(SILENT) => End::Waits,
            _ => End::Asked,
        }
    }
}

/// Whether a harness that nobody asked to end may be ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    Now,
    /// Its adapter is to say so.
    Asked,
    /// It goes on: it runs something, or nobody says that it does not.
    Waits,
}

/// How long an adapter may take to say whether its harness rests. The queue
/// waits for it.
const ANSWER_MS: u64 = 20_000;
/// How long after an answer that something runs it is asked again.
const AGAIN_MS: u64 = 5_000;
/// How long a release is wanted before a message waits for it too. Until then
/// only goals do, which nobody waits for.
const GOALS_FIRST_MS: u64 = 10 * 60 * 1000;
/// How long a message may wait for the turns of the others to end.
const HOLD_MS: u64 = 10 * 60 * 1000;
/// How long after a rest that did not come it is tried again: twice as long
/// each time, up to 8 hours.
const PAUSE_MS: u64 = 30 * 60 * 1000;
const DOUBLED: u32 = 4;
/// How long after an answer that something runs, or none, a harness is asked
/// again that is to be ended for want of work or for another session.
const END_AGAIN_MS: u64 = 60_000;
pub(super) const SILENT: &str = "the adapter does not say whether its harness is at rest";

/// The moment of rest that the conversations of one core need to cross
/// together (not stored: a process that starts is of the release wanted).
#[derive(Debug, Clone, Default)]
pub(crate) struct Gathers {
    /// When it was last looked at: the time of a pause counts in none of these.
    seen: Option<Listened>,
    /// Since when new turns let those that run end; none where nothing waits.
    since: Option<Listened>,
    /// The person whose message waits was told, this time.
    told: bool,
    /// How many times the rest did not come, when the last one was, and the
    /// turns that ran on then: nothing waits for them again.
    missed: u32,
    last: Option<Listened>,
    outlasted: BTreeSet<TurnId>,
}

impl Core {
    pub(super) fn wanted(&self) -> bool {
        (self.config.successor.as_ref()).is_some_and(|s| s.wanted())
    }

    /// What the core or the entry knows to run, in words.
    fn runs_here(&self, id: &ConversationId, sid: &SessionId) -> Option<String> {
        // It may take minutes, and no message waits for it.
        let file = |d: &crate::model::Delivery| {
            d.kind == DeliveryKind::File && matches!(d.state, DeliveryState::Sending { .. })
        };
        let sends = || {
            (self.state.deliveries.values().any(file)).then(|| "a file that is being sent".into())
        };
        (self.known_to_run(id, sid).or_else(sends)).or_else(|| self.own_waits(id))
    }

    fn own_waits(&self, id: &ConversationId) -> Option<String> {
        let successor = self.config.successor.as_ref()?;
        successor.waits(self.resumed_last(id))
    }

    /// What another conversation of this core runs, by the core or by the word
    /// of its adapter: one that keeps others for its projects (#1784) crosses
    /// with all of them, and none holds still while one works.
    fn runs_beside(&self, id: &ConversationId) -> Option<String> {
        let all = self.state.conversations.values();
        let others = all.filter(|c| c.id != *id);
        let mut sessions = others.filter_map(|c| Some((&c.id, c.session.as_ref()?)));
        sessions.find_map(|(other, sid)| {
            let said = || self.links.get(sid)?.rest.as_ref()?.said.clone()?.err();
            self.runs_here(other, sid).or_else(said)
        })
    }

    /// Whether another conversation of this core has something that ends by
    /// itself soon enough to wait for it: a turn, not work in the background.
    fn turns_beside(&self, id: &ConversationId) -> bool {
        let mut all = self.state.conversations.keys();
        all.any(|other| other != id && self.may_run(other))
    }

    /// Whether the goal of a conversation lets the turns of the others end.
    pub(crate) fn goal_yields(&self, id: &ConversationId) -> bool {
        self.gathers.since.is_some() && self.turns_beside(id)
    }

    /// Whether nothing begins in a conversation until the turns of the others
    /// end. One that a running turn asked something is not held: that turn may
    /// wait for the answer. Nor is any in a pause, where only what the person
    /// writes begins.
    fn is_held(&self, id: &ConversationId) -> bool {
        let late = |at: Listened| self.listened.0.saturating_sub(at.0) >= GOALS_FIRST_MS;
        self.gathers.since.is_some_and(late)
            && !self.paused(id)
            && !self.may_run(id)
            && self.turns_beside(id)
            && !self.queued_of(id).any(|o| {
                let asked = || self.state.consultations.get(o.consultation.as_ref()?);
                let by = match &o.author {
                    Author::Conversation { id } => Some(id.clone()),
                    Author::Session { id, .. } => Some(ConversationId::new(id)),
                    _ => asked().map(|c| c.from.clone()),
                };
                by.is_some_and(|by| &by != id && self.live_turn_of(&by).is_some())
            })
    }

    /// Work of a harness beside its turns, of any conversation, in words: no
    /// hold of messages ends it.
    fn works_on(&self) -> Option<String> {
        let all = self.state.conversations.values();
        let mut all = all.filter_map(|c| Some((&c.id, c.session.as_ref()?)));
        all.find_map(|(id, sid)| {
            let said = || self.links.get(sid)?.rest.as_ref()?.said.clone()?.err();
            let what = self.background_of(id, sid).or_else(said)?;
            Some(self.of_project(id, what))
        })
    }

    /// Whether new turns let those that run end. For each turn it is done once,
    /// and with work in the background never: it would not end it.
    fn may_gather(&self) -> bool {
        let g = &self.gathers;
        let pause = PAUSE_MS << g.missed.saturating_sub(1).min(DOUBLED);
        let paused = |at: Listened| self.listened.0.saturating_sub(at.0) < pause;
        let mut ids = self.state.conversations.keys();
        self.wanted()
            && !g.last.is_some_and(paused)
            && ids.any(|id| self.turns_beside(id))
            && !self.live_turns().any(|t| g.outlasted.contains(&t.id))
            && self.works_on().is_none()
            && !self.projects_stay()
    }

    /// Begins and ends the moment of rest. Called before each pump.
    pub(crate) fn gather(&mut self) {
        let now = self.listened;
        let seen = self.gathers.seen.replace(now).unwrap_or(now);
        if self.state.conversations.keys().any(|id| self.paused(id)) {
            let g = &mut self.gathers;
            for at in [&mut g.since, &mut g.last].into_iter().flatten() {
                at.0 += now.0.saturating_sub(seen.0);
            }
            return;
        }
        if !self.may_gather() {
            self.gathers.since = None;
            if !self.wanted() {
                self.gathers = Gathers::default();
            }
            return;
        }
        if self.gathers.since.is_none() {
            (self.gathers.since, self.gathers.told) = (Some(now), false);
        }
        let since = self.gathers.since.unwrap_or(now);
        if now.0.saturating_sub(since.0) >= GOALS_FIRST_MS + HOLD_MS {
            self.gathers = Gathers {
                seen: Some(now),
                missed: self.gathers.missed + 1,
                last: Some(now),
                outlasted: self.live_turns().map(|t| t.id.clone()).collect(),
                ..Gathers::default()
            };
            return;
        }
        if self.gathers.told {
            return;
        }
        let ids = self.state.conversations.keys();
        let waits = |id: &&ConversationId| {
            self.is_held(id) && !self.stopped(id) && self.queued_of(id).any(|o| o.author.is_human())
        };
        if let (Some(id), Some(why)) = (ids.clone().find(waits).cloned(), self.crossing_waits()) {
            self.gathers.told = self.notice_home(
                &id,
                Vec::new(),
                format!(
                    "This waits {} minutes at most, and then I take it up: I go on in another release first, once this ends: {why}.",
                    HOLD_MS / 60_000
                ),
            );
        }
    }

    /// See [`Stands`].
    #[must_use]
    pub fn stands(&self, id: &ConversationId) -> Stands {
        let conv = self.state.conversations.get(id);
        let session = conv.and_then(|c| self.state.sessions.get(c.session.as_ref()?));
        let Some(sid) = session.filter(|s| self.has_worker(s)).map(|s| &s.id) else {
            return Stands::Alone;
        };
        let failed = self.failures.get(sid).map(|f| (f.count, f.account));
        match (self.links.get(sid), failed) {
            (Some(link), _) if link.opened => link.since.map_or(Stands::Opens, Stands::Since),
            (_, Some((_, true))) => Stands::Account,
            (_, Some((2.., _))) => Stands::Fails,
            // A Stop may end it, and so may the pause.
            (None, None) if conv.is_some_and(|c| c.stop.is_some()) || self.must_rest(id) => {
                Stands::Alone
            }
            _ => Stands::Opens,
        }
    }

    /// Whether the queue of the conversation holds still for the crossing.
    /// Called by the pump, before anything is given to its session.
    pub(crate) fn crosses(&mut self, id: &ConversationId) -> bool {
        let conv = self.state.conversations.get(id);
        if conv.is_none() || !self.wanted() {
            return false;
        }
        let beside = self.runs_beside(id).is_some() || self.projects_wait().is_some();
        let held = self.is_held(id);
        let Some(sid) = conv.and_then(|c| c.session.clone()) else {
            return !beside || held; // The next release opens it.
        };
        let runs = beside || self.runs_here(id, &sid).is_some();
        let now = self.listened;
        let Some(link) = self.links.get_mut(&sid) else {
            return !runs || held;
        };
        if runs {
            // What it said before this is over.
            link.rest = None;
            return held;
        }
        if !link.opened {
            return true; // Its harness was given nothing.
        }
        let past = |at: Listened| now.0.saturating_sub(at.0);
        let ask = match &mut link.rest {
            None => true,
            Some(Rest { at, said, .. }) => match said {
                Some(Ok(())) => false,
                Some(Err(_)) if past(*at) < AGAIN_MS => return false,
                Some(Err(_)) => true,
                None if past(*at) < ANSWER_MS => false,
                None => {
                    (*at, *said) = (now, Some(Err(SILENT.into())));
                    return false;
                }
            },
        };
        if ask {
            let able = link.descriptor.as_ref().is_some_and(|d| d.contract.rests());
            let silent = (!able).then(|| Err(SILENT.to_string()));
            link.rest = Some(Rest {
                at: now,
                since: now,
                last: None,
                said: silent,
            });
            if !able {
                return false;
            }
            self.send(&sid, Request::Rest);
        }
        true
    }

    /// Anything else it says after its word is a harness that moves: it is
    /// asked again.
    pub(crate) fn after_rest(&mut self, sid: &SessionId, event: &AdapterEvent) {
        let link = self.links.get_mut(sid);
        if let Some(link) = link.filter(|_| !matches!(event, AdapterEvent::Rests { .. })) {
            link.rest.take_if(|r| matches!(r.said, Some(Ok(()))));
            link.end_rest.take_if(|r| matches!(r.said, Some(Ok(()))));
        }
    }

    /// The adapter's word on what its harness runs.
    pub(crate) fn on_rests(&mut self, sid: &SessionId, runs: Option<String>) {
        let now = self.listened;
        let Some(link) = self.links.get_mut(sid) else {
            return;
        };
        let word = runs.map_or(Ok(()), Err);
        let asked = [&mut link.rest, &mut link.end_rest];
        // One that comes late counts too: it is of now.
        let open = |r: &&mut Rest| match &r.said {
            None => true,
            Some(heard) => heard.as_ref().is_err_and(|e| e == SILENT),
        };
        for rest in asked.into_iter().flatten().filter(open) {
            (rest.at, rest.said) = (now, Some(word.clone()));
        }
        self.end_resting(); // The other ends are of the pump.
    }

    /// Whether a harness may be ended that nobody asked to end: the one place
    /// that says so, whatever it is for (nothing to do, another session, a
    /// model, an effort, a move). What the core knows to run only refuses it;
    /// what allows it is the word of its adapter that it runs nothing, in the
    /// very step that brings it. One that runs something, or whose adapter
    /// says nothing, is asked again and goes on.
    pub(crate) fn may_end(&mut self, id: &ConversationId, sid: &SessionId) -> End {
        if self.known_to_run(id, sid).is_some() {
            return End::Waits;
        }
        // Where nothing is served meanwhile, somebody waits for the end.
        let held = !self.in_place(sid) && self.queued_of(id).next().is_some();
        let again = if held { AGAIN_MS } else { END_AGAIN_MS };
        let now = self.listened;
        let Some(link) = self.links.get_mut(sid) else {
            return End::Waits;
        };
        let able = (link.descriptor.as_ref()).is_some_and(|d| d.contract.rests());
        let past = |at: Listened| now.0.saturating_sub(at.0);
        let none = || Some(Err(SILENT.to_string()));
        let before = link.end_rest.take();
        let (rest, end) = match before {
            Some(r) if r.said == Some(Ok(())) && r.at == now => return End::Now,
            Some(r) if r.said.is_none() && past(r.at) < ANSWER_MS => {
                let end = r.asked();
                (r, end)
            }
            Some(r) if r.said.is_none() => {
                let silent = Rest {
                    at: now,
                    said: none(),
                    ..r
                };
                (silent, End::Waits)
            }
            Some(r) if matches!(r.said, Some(Err(_))) && past(r.at) < again => (r, End::Waits),
            before => {
                // One that was not asked for some time was not held by it.
                let before = before.filter(|r| past(r.at) < 2 * END_AGAIN_MS);
                let r = Rest {
                    at: now,
                    since: before.as_ref().map_or(now, |r| r.since),
                    last: before.and_then(|r| r.said?.err()),
                    said: none().filter(|_| !able),
                };
                let end = if able { r.asked() } else { End::Waits };
                (r, end)
            }
        };
        let asks = rest.said.is_none() && rest.at == now;
        link.end_rest = Some(rest);
        if asks {
            self.send(sid, Request::Rest);
        }
        end
    }

    /// What holds the end of a conversation's harness, in words, and for how
    /// long it is asked. `None` with nothing known: its adapter may still be
    /// to answer.
    pub(crate) fn end_waits(&self, id: &ConversationId) -> Option<String> {
        let sid = self.state.conversations.get(id)?.session.as_ref()?;
        let word = || {
            let rest = self.links.get(sid)?.end_rest.as_ref()?;
            let why = match rest.said.clone() {
                Some(word) => word.err()?,
                None => rest.last.clone()?,
            };
            let long = self.listened.0.saturating_sub(rest.since.0);
            Some(match long {
                60_000.. => format!("{why}, {} so far", super::deadline::span(long)),
                _ => why,
            })
        };
        self.background_of(id, sid).or_else(word)
    }

    /// At a stop hook's request: where the conversation may cross now, the
    /// goal goes on after it, by the core's own resume, here or there.
    pub(crate) fn crosses_first(&mut self, sid: &SessionId) -> Result<(), ContinuationRefusal> {
        let Some(id) = self.state.sessions.get(sid).map(|s| s.conversation.clone()) else {
            return Ok(());
        };
        if !self.wanted()
            || self.runs_here(&id, sid).is_some()
            || ((self.runs_beside(&id).is_some() || self.projects_wait().is_some())
                && !self.goal_yields(&id))
        {
            return Ok(());
        }
        self.arm_resume(&id);
        Err(ContinuationRefusal::Held)
    }

    /// What keeps this core from leaving for the release that is wanted, in
    /// words for a person; `None` where nothing does.
    #[must_use]
    pub fn crossing_waits(&self) -> Option<String> {
        let all = self.state.conversations.values();
        let sessions: Vec<_> = all
            .filter_map(|c| Some((&c.id, c.session.as_ref()?)))
            .collect();
        let word = |sid: &SessionId| {
            let link = self.links.get(sid).filter(|l| l.opened)?;
            Some(link.rest.as_ref().and_then(|r| r.said.clone()))
        };
        // What waits for more than the turn of now is said first, and what
        // runs before whose word is still to come.
        if let Some(waits) = self.projects_wait() {
            return Some(waits);
        }
        for (id, sid) in &sessions {
            let said = || word(sid)??.err();
            if let Some(runs) = self.runs_here(id, sid).or_else(said) {
                return Some(self.of_project(id, runs));
            }
        }
        // Also where none of them has a session.
        if let Some(own) = (self.state.conversations.keys()).find_map(|id| self.own_waits(id)) {
            return Some(own);
        }
        if sessions.iter().any(|(_, sid)| word(sid) == Some(None)) {
            return Some("the word of its adapter that nothing runs".into());
        }
        let mut deliveries = self.state.deliveries.values();
        let mut topics = self.state.topics.values();
        let posted = deliveries.any(|d| matches!(d.state, DeliveryState::Sending { .. }))
            || topics.any(|t| matches!(t.state, TopicCreationState::Creating { .. }));
        posted.then(|| "the receipt of what is being published".into())
    }

    /// Whether the host leaves now, asked at the end of each of its steps:
    /// nothing comes between this and its end.
    #[must_use]
    pub fn leaves(&self) -> bool {
        self.wanted()
            && self.crossing_waits().is_none()
            && (self.config.successor.as_ref()).is_some_and(|s| s.closes())
    }
}
