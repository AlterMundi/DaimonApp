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

use super::Core;
use crate::contract::{AdapterEvent, ContinuationRefusal, Request};
use crate::ids::{ConversationId, Listened, SessionId, Timestamp};
use crate::model::{Author, DeliveryKind, DeliveryState, TopicCreationState};

/// What only the entry knows of its own replacement. Called on the core's
/// thread, at each step.
pub trait Successor: Send + Sync + std::fmt::Debug {
    /// Another release is to serve instead of this one.
    fn wanted(&self) -> bool;
    /// Work of the entry's own that would be lost now, in words.
    fn waits(&self) -> Option<String>;
    /// Nothing of the entry's own begins any more; false where some goes on.
    fn closes(&self) -> bool;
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
    said: Option<Result<(), String>>,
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
/// How long after a rest that did not come it is tried again.
const NEXT_HOLD_MS: u64 = 30 * 60 * 1000;
/// The same of the harness of a project that had nothing to do.
const IDLE_AGAIN_MS: u64 = 60_000;
const SILENT: &str = "the adapter does not say whether its harness is at rest";

/// The moment of rest that the conversations of one core need to cross
/// together (not stored: a process that starts is of the release wanted).
#[derive(Debug, Clone, Default)]
pub(crate) struct Gathers {
    /// Since when the release is wanted, or this is tried again.
    since: Option<Listened>,
    /// The last one that did not come: when it was let go of, and why.
    freed: Option<(Listened, String)>,
}

/// What does not begin now while another conversation's turn runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    Nothing,
    Goals,
    All,
}

impl Core {
    fn wanted(&self) -> bool {
        (self.config.successor.as_ref()).is_some_and(|s| s.wanted())
    }

    /// What the core or the entry knows to run, in words.
    fn runs_here(&self, id: &ConversationId, sid: &SessionId) -> Option<String> {
        let own = || self.config.successor.as_ref()?.waits();
        // It may take minutes, and no message waits for it.
        let file = |d: &crate::model::Delivery| {
            d.kind == DeliveryKind::File && matches!(d.state, DeliveryState::Sending { .. })
        };
        let sends = || {
            (self.state.deliveries.values().any(file)).then(|| "a file that is being sent".into())
        };
        self.restart_waits(id, sid).or_else(sends).or_else(own)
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

    fn holds(&self) -> Holds {
        let (Some(since), None) = (self.gathers.since, &self.gathers.freed) else {
            return Holds::Nothing;
        };
        if self.listened.0.saturating_sub(since.0) < GOALS_FIRST_MS {
            Holds::Goals
        } else {
            Holds::All
        }
    }

    /// Whether another conversation of this core has something that ends by
    /// itself soon enough to wait for it: a turn, not work in the background.
    fn turns_beside(&self, id: &ConversationId) -> bool {
        let mut all = self.state.conversations.keys();
        all.any(|other| other != id && self.may_run(other))
    }

    /// Whether the goal of a conversation lets the turns of the others end.
    pub(crate) fn goal_yields(&self, id: &ConversationId) -> bool {
        self.holds() != Holds::Nothing && self.turns_beside(id) && self.works_on().is_none()
    }

    /// Whether nothing begins in a conversation until the turns of the others
    /// end. One that a running turn asked something is not held: that turn may
    /// wait for the answer.
    fn is_held(&self, id: &ConversationId) -> bool {
        self.holds() == Holds::All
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
            let link = self.links.get(sid);
            let listed = link.and_then(|l| l.background.clone()).unwrap_or_default();
            let told = self.harness_work(id).into_iter();
            let told = told.map(|c| c.commission.and_then(|m| m.label).unwrap_or_default());
            let tasks: Vec<String> = listed.into_iter().chain(told).collect();
            let said = || link?.rest.as_ref()?.said.clone()?.err();
            let what =
                (!tasks.is_empty()).then(|| format!("background work: {}", tasks.join("; ")));
            Some(self.of_project(id, what.or_else(said)?))
        })
    }

    /// Begins, ends and tries again the moment of rest. Called before each
    /// pump.
    pub(crate) fn gather(&mut self) {
        if !self.wanted() {
            self.gathers = Gathers::default();
            return;
        }
        let now = self.listened;
        let past = |at: Listened| now.0.saturating_sub(at.0);
        if (self.gathers.freed.as_ref()).is_some_and(|(at, _)| past(*at) >= NEXT_HOLD_MS) {
            // The goals and the messages at once: it has waited already.
            self.gathers = Gathers {
                since: Some(Listened(now.0.saturating_sub(GOALS_FIRST_MS))),
                freed: None,
            };
        }
        let since = *self.gathers.since.get_or_insert(now);
        if self.holds() != Holds::All {
            return;
        }
        let works = self.works_on();
        let over = past(since) >= GOALS_FIRST_MS + HOLD_MS;
        let ids: Vec<ConversationId> = self.state.conversations.keys().cloned().collect();
        if works.is_none() && !(over && ids.iter().any(|id| self.turns_beside(id))) {
            return;
        }
        let Some(why) = works.or_else(|| self.waits_now()) else {
            return;
        };
        for id in ids.iter().filter(|_| over) {
            let person = |o: &&crate::model::Original| o.author.is_human();
            if self.is_held(id) && !self.stopped(id) && self.queued_of(id).any(|o| person(&o)) {
                self.notice_home(
                    id,
                    Vec::new(),
                    format!(
                        "What you wrote waited up to {} minutes: I was to go on in a newer release, and this has not ended: {why}. I go on here now, and your message is next. I try again later.",
                        HOLD_MS / 60_000
                    ),
                );
            }
        }
        self.gathers.freed = Some((now, why));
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
            // A Stop may end it.
            (None, None) if conv.is_some_and(|c| c.stop.is_some()) => Stands::Alone,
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
        let beside = self.runs_beside(id).is_some();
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
            Some(Rest { at, said }) => match said {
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
            link.idle_rest.take_if(|r| matches!(r.said, Some(Ok(()))));
        }
    }

    /// The adapter's word on what its harness runs.
    pub(crate) fn on_rests(&mut self, sid: &SessionId, runs: Option<String>) {
        let now = self.listened;
        let Some(link) = self.links.get_mut(sid) else {
            return;
        };
        let word = runs.map_or(Ok(()), Err);
        let asked = [&mut link.rest, &mut link.idle_rest].into_iter().flatten();
        for rest in asked.filter(|r| r.said.is_none()) {
            (rest.at, rest.said) = (now, Some(word.clone()));
        }
    }

    /// Whether the harness of a project's conversation that had nothing to do
    /// may be ended: only on its adapter's word that it runs nothing. One that
    /// has something, or does not answer, is asked again. An adapter that
    /// cannot be asked has said it in its list.
    pub(crate) fn may_end_idle(&mut self, sid: &SessionId) -> bool {
        let now = self.listened;
        let Some(link) = self.links.get_mut(sid) else {
            return false;
        };
        if !(link.descriptor.as_ref()).is_some_and(|d| d.contract.rests()) {
            return true;
        }
        let ask = match &link.idle_rest {
            Some(Rest {
                said: Some(Ok(())), ..
            }) => return true,
            Some(r) => now.0.saturating_sub(r.at.0) >= IDLE_AGAIN_MS,
            None => true,
        };
        if ask {
            link.idle_rest = Some(Rest {
                at: now,
                said: None,
            });
            self.send(sid, Request::Rest);
        }
        false
    }

    /// At a stop hook's request: where the conversation may cross now, the
    /// goal goes on after it, by the core's own resume, here or there.
    pub(crate) fn crosses_first(&mut self, sid: &SessionId) -> Result<(), ContinuationRefusal> {
        let Some(id) = self.state.sessions.get(sid).map(|s| s.conversation.clone()) else {
            return Ok(());
        };
        if !self.wanted()
            || self.runs_here(&id, sid).is_some()
            || (self.runs_beside(&id).is_some() && !self.goal_yields(&id))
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
        let waits = self.waits_now()?;
        Some(match &self.gathers.freed {
            None => waits,
            Some((_, why)) => format!(
                "{waits}. New turns were held for all to be at rest, which did not come: {why}. It is tried again every {} minutes",
                NEXT_HOLD_MS / 60_000
            ),
        })
    }

    fn waits_now(&self) -> Option<String> {
        let all = self.state.conversations.values();
        let sessions: Vec<_> = all
            .filter_map(|c| Some((&c.id, c.session.as_ref()?)))
            .collect();
        let word = |sid: &SessionId| {
            let link = self.links.get(sid).filter(|l| l.opened)?;
            Some(link.rest.as_ref().and_then(|r| r.said.clone()))
        };
        // What runs is said before whose word is still to come.
        for (id, sid) in &sessions {
            let said = || word(sid)??.err();
            if let Some(runs) = self.runs_here(id, sid).or_else(said) {
                return Some(self.of_project(id, runs));
            }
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
            && self.waits_now().is_none()
            && (self.config.successor.as_ref()).is_some_and(|s| s.closes())
    }
}
