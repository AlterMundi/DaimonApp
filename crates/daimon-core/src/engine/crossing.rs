//! The crossing to another release, between one turn and the next. The work
//! is ended by the release that began it, so a conversation says itself when
//! it is at rest: the question of a restart (`restart.rs`), and then the word
//! of its adapter, which knows what its harness runs. Until that word comes
//! nothing is taken from the queue, and with it the host leaves
//! ([`Core::leaves`]) in the same step: what came meanwhile stays in the
//! durable queue. Where something still runs nothing is held: turns and goal
//! go on here, and it is asked again. No word is not rest.

use super::Core;
use crate::contract::{AdapterEvent, ContinuationRefusal, Request};
use crate::ids::{ConversationId, Listened, SessionId, Timestamp};
use crate::model::{DeliveryKind, DeliveryState, TopicCreationState};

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
const SILENT: &str = "the adapter does not say whether its harness is at rest";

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
        let Some(sid) = conv.and_then(|c| c.session.clone()) else {
            return !beside; // The next release opens it.
        };
        let runs = beside || self.runs_here(id, &sid).is_some();
        let now = self.listened;
        let Some(link) = self.links.get_mut(&sid) else {
            return !runs;
        };
        if runs {
            // What it said before this is over.
            link.rest = None;
            return false;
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
        }
    }

    /// The adapter's word on what its harness runs.
    pub(crate) fn on_rests(&mut self, sid: &SessionId, runs: Option<String>) {
        let now = self.listened;
        let asked = self.links.get_mut(sid).and_then(|l| l.rest.as_mut());
        if let Some(rest) = asked.filter(|r| r.said.is_none()) {
            (rest.at, rest.said) = (now, Some(runs.map_or(Ok(()), Err)));
        }
    }

    /// At a stop hook's request: where the conversation may cross now, the
    /// goal goes on after it, by the core's own resume, here or there.
    pub(crate) fn crosses_first(&mut self, sid: &SessionId) -> Result<(), ContinuationRefusal> {
        let Some(id) = self.state.sessions.get(sid).map(|s| s.conversation.clone()) else {
            return Ok(());
        };
        if !self.wanted()
            || self
                .runs_here(&id, sid)
                .or_else(|| self.runs_beside(&id))
                .is_some()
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
        // What runs is said before whose word is still to come.
        for (id, sid) in &sessions {
            let said = || word(sid)??.err();
            if let Some(runs) = self.runs_here(id, sid).or_else(said) {
                return Some(runs);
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
            && self.crossing_waits().is_none()
            && (self.config.successor.as_ref()).is_some_and(|s| s.closes())
    }
}
