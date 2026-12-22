//! Leaving for another version of the core, at rest: one update reaches
//! every topic and cuts no work. The entry says that another version is
//! current ([`Core::update_to`]); from then on, at each moment with no turn
//! of the core's, each session's adapter is asked to end its worker if
//! nothing would be cut ([`Request::CloseAtRest`]). Rest is what the adapter
//! declares, for the harness's turns and its work in the background: no
//! answer, or an adapter that cannot tell, is not rest, and the conversation
//! goes on as always until the next such moment.
//!
//! While the question is out nothing is given to that session; what arrives
//! waits in the store and is served by whoever comes next, a person's first.
//! A goal's continuation the harness asks for meanwhile is refused and kept
//! as the goal's one stored wake, so exactly one turn continues it: here if
//! the adapter stays, or in the next process. In both the entry first accounts
//! again for what its journal took meanwhile ([`crate::CoreConfig::ingress_gate`]).
//! Nothing of the crossing itself
//! is stored: a new process starts with none.

use std::collections::BTreeMap;

use super::{Core, Link};
use crate::contract::{CloseAnswer, Request};
use crate::error::CoreError;
use crate::ids::{ConversationId, SessionId, Timestamp};
use crate::model::{DeliveryState, GoalStatus, SessionState, TopicCreationState, TurnState};

/// No answer in this time is not rest: the conversation goes on.
const ANSWER: u64 = 30_000;
/// An adapter that accepted says so again well within this time.
const SILENT: u64 = 60_000;
/// A session that stays is asked again after this, or when a turn ends.
const AGAIN: u64 = 10_000;

/// Another version is current, and this one leaves for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Crossing {
    to: String,
    since: Timestamp,
    asks: BTreeMap<ConversationId, Ask>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Ask {
    state: Asked,
    /// Why it has not left, and since when that is the reason.
    why: Option<(String, Timestamp)>,
    /// Not asked again before then.
    next: Timestamp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Asked {
    #[default]
    Not,
    /// Waits for the answer, until then.
    Out(Timestamp),
    /// The adapter accepted and finishes. How long that may take is its
    /// worker's own (`Link::closing`): it accepted for good.
    Closing,
    Closed,
}

impl Ask {
    fn stays(&mut self, why: String, now: Timestamp) {
        self.state = Asked::Not;
        if self.why.as_ref().is_none_or(|(w, _)| *w != why) {
            self.why = Some((why, now));
        }
    }
}

/// What a person is told of an update that waits.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CrossingView {
    /// The version it leaves for.
    pub to: String,
    /// Since when that one is current here.
    pub since: Timestamp,
    /// Why it has not left, and since when that is the reason.
    pub why: Option<String>,
    /// See `why`.
    pub why_since: Option<Timestamp>,
}

impl Core {
    /// Another version is current (its name), or none: this one is. Said
    /// again it changes nothing. A session that had left for a version that
    /// is no longer current gets a worker again.
    pub fn update_to(&mut self, now: Timestamp, to: Option<String>) -> Result<(), CoreError> {
        self.run(now, |core| {
            if let Some(to) = to {
                match core.crossing.as_mut() {
                    Some(c) if c.to == to => {}
                    Some(c) => (c.to, c.since) = (to, now),
                    None => {
                        core.crossing = Some(Crossing {
                            to,
                            since: now,
                            asks: BTreeMap::new(),
                        });
                    }
                }
                return Ok(());
            }
            let asks = core.crossing.take().map(|c| c.asks).unwrap_or_default();
            for (id, ask) in asks {
                if ask.state != Asked::Not {
                    core.owe_ingress(&id);
                }
                let conv = core.state.conversations.get(&id);
                if let Some(sid) = conv.and_then(|c| c.session.clone())
                    && ask.state == Asked::Closed
                    && !core.links.contains_key(&sid)
                {
                    core.start_worker(&sid);
                }
            }
            Ok(())
        })
    }

    /// The process stays and gives this session something again: what the
    /// journal took meanwhile (a voice still being written down, a Stop) goes
    /// before the goal's stored wake, as after a restart.
    pub(crate) fn owe_ingress(&mut self, id: &ConversationId) {
        if self.config.ingress_gate {
            self.ingress_owed.insert(id.clone());
        }
    }

    /// The update that waits, for a person.
    pub fn crossing(&self) -> Option<CrossingView> {
        let c = self.crossing.as_ref()?;
        let why = if self.handing_over() {
            Some(("a message is being sent".to_string(), c.since))
        } else {
            let waits = c.asks.values().filter(|a| a.state != Asked::Closed);
            waits.max_by_key(|a| a.next).and_then(|a| match a.state {
                Asked::Out(_) => {
                    Some(("the harness is asked whether it is at rest".into(), c.since))
                }
                Asked::Closing => Some((
                    "its worker accepted to end, and finishes what its harness still does".into(),
                    c.since,
                )),
                _ => a.why.clone(),
            })
        };
        let (why, why_since) = why.unzip();
        Some(CrossingView {
            to: c.to.clone(),
            since: c.since,
            why,
            why_since,
        })
    }

    /// Every session has ended at rest for the version that is current now,
    /// and nothing is with a surface: the process may leave. What waits in
    /// the store, a delivery nobody could confirm included, stays there.
    pub fn crossed(&self) -> bool {
        self.crossing.as_ref().is_some_and(|c| {
            let left = |id| c.asks.get(id).is_some_and(|a| a.state == Asked::Closed);
            self.state.conversations.keys().all(left)
        }) && !self.handing_over()
    }

    /// Something was handed to a surface and its receipt is due.
    fn handing_over(&self) -> bool {
        let mut deliveries = self.state.deliveries.values();
        let mut topics = self.state.topics.values();
        deliveries.any(|d| matches!(d.state, DeliveryState::Sending { .. }))
            || topics.any(|t| matches!(t.state, TopicCreationState::Creating { .. }))
    }

    /// At the pump: true while this conversation gives its session nothing,
    /// because the adapter is asked, or has left.
    pub(crate) fn crossing_holds(&mut self, id: &ConversationId) -> bool {
        let now = self.now;
        let Some(mut crossing) = self.crossing.take() else {
            return false;
        };
        let ask = crossing.asks.entry(id.clone()).or_default();
        // The worker's own word, also one it gave for an earlier crossing.
        let conv = self.state.conversations.get(id);
        let link = conv.and_then(|c| self.links.get(c.session.as_ref()?));
        let closing = link.is_some_and(|l| l.closing.is_some() && l.leaving().is_none());
        match ask.state {
            Asked::Not | Asked::Out(_) if closing => ask.state = Asked::Closing,
            Asked::Closing if !closing => ask.state = Asked::Not,
            _ => {}
        }
        let holds = match ask.state {
            Asked::Closed | Asked::Closing => true,
            Asked::Out(until) if now < until => true,
            Asked::Out(_) => {
                ask.stays("the adapter did not say whether it is at rest".into(), now);
                ask.next = now.plus(AGAIN);
                self.owe_ingress(id);
                false
            }
            Asked::Not => match self.may_ask(id) {
                Err(why) => {
                    ask.stays(why, now);
                    false
                }
                Ok(None) => {
                    ask.state = Asked::Closed;
                    true
                }
                Ok(Some(_)) if ask.next > now => false,
                Ok(Some(sid)) => {
                    ask.state = Asked::Out(now.plus(ANSWER));
                    self.send(&sid, Request::CloseAtRest);
                    true
                }
            },
        };
        self.crossing = Some(crossing);
        holds
    }

    /// Whether the conversation's adapter can be asked now: its session, or
    /// none where nothing runs that could be cut. Otherwise why not.
    fn may_ask(&self, id: &ConversationId) -> Result<Option<SessionId>, String> {
        let Some(sid) = self
            .state
            .conversations
            .get(id)
            .and_then(|c| c.session.clone())
        else {
            return Ok(None);
        };
        // This version cannot open it (its adapter is gone, say): nothing of
        // it runs under this process, and waiting would keep it here for ever.
        let failed = self.failures.get(&sid).is_some_and(|f| f.count > 1);
        if failed && !self.links.contains_key(&sid) {
            return Ok(None);
        }
        if let Some(t) = self.live_turn(&sid) {
            return Err(match t.state {
                TurnState::Recovering => "an earlier turn is being recovered".into(),
                _ => format!("a turn runs, since {}", t.started_at.rfc3339()),
            });
        }
        if self.may_run(id) {
            return Err(self.waits_for(id));
        }
        if self.held(id, &sid) {
            return Err("the conversation is held".into());
        }
        let link = self.link(&sid);
        if link.steers_due.is_some() {
            return Err("a message given to the last turn has no answer yet".into());
        }
        if !link.opened {
            let state = self.state.sessions.get(&sid).map(|s| s.state.clone());
            return match state {
                Some(SessionState::Fenced { .. } | SessionState::Archived) | None => Ok(None),
                _ => Err("the session is opening".into()),
            };
        }
        if !link.caps().close_at_rest {
            return Err("its adapter cannot say whether it is at rest".into());
        }
        let hook = self.hook_window.get(id);
        if self.state.goals.get(id).is_some_and(|g| {
            g.status == GoalStatus::Active && g.waiting.is_none() && g.braked.is_none()
        }) && link.caps().native_goal.is_some()
            && hook.is_some_and(|at| at.plus(self.config.interrupt_grace_ms) > self.now)
        {
            // Its stop hook asks right after the turn: asked before that, the
            // adapter would say each time that its turn is still ending.
            return Err("the harness may still go on with its goal".into());
        }
        Ok(Some(sid))
    }

    /// A worker that accepted to end, and neither ended nor said again that it
    /// is about to, is ended, with a crossing or without: it takes nothing
    /// more, so what waits needs another.
    pub(crate) fn closing_tick(&mut self) {
        let now = self.now;
        let late = |l: &Link| l.closing.is_some_and(|by| by <= now) && l.leaving().is_none();
        let late: Vec<SessionId> = self
            .links
            .iter()
            .filter(|(_, l)| late(l))
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in late {
            let Some(id) = self
                .state
                .sessions
                .get(&sid)
                .map(|s| s.conversation.clone())
            else {
                continue;
            };
            if let Some(ask) = self.ask(&id).filter(|a| a.state == Asked::Closing) {
                ask.stays("the worker did not end".into(), now);
                ask.next = now.plus(AGAIN);
            }
            self.owe_ingress(&id);
            self.end_worker(&sid);
        }
    }

    /// The adapter's answer. It binds also without a crossing (this version
    /// is current again): a worker that leaves is given nothing more.
    pub(crate) fn on_close(&mut self, sid: &SessionId, answer: CloseAnswer) {
        let now = self.now;
        let leaves = !matches!(answer, CloseAnswer::Stays { .. });
        if let Some(link) = self.links.get_mut(sid) {
            if leaves {
                link.closing = Some(now.plus(SILENT));
            }
        }
        let Some(id) = self.state.sessions.get(sid).map(|s| s.conversation.clone()) else {
            return;
        };
        let conv = self.state.conversations.get(&id);
        if conv.and_then(|c| c.session.as_ref()) != Some(sid) {
            return; // An earlier session's: it says nothing of this one.
        }
        let Some(ask) = self.ask(&id) else { return };
        match answer {
            CloseAnswer::Stays { why } => {
                ask.stays(why, now);
                ask.next = now.plus(AGAIN);
                self.owe_ingress(&id);
            }
            CloseAnswer::Closing => ask.state = Asked::Closing,
            CloseAnswer::Closed => ask.state = Asked::Closed,
        }
    }

    fn ask(&mut self, id: &ConversationId) -> Option<&mut Ask> {
        self.crossing.as_mut()?.asks.get_mut(id)
    }

    /// The worker went away: true when it left for the current version, and
    /// no other is to start here. One that went before it had finished is
    /// replaced, and asked again.
    pub(crate) fn left_at_rest(&mut self, id: &ConversationId) -> bool {
        let now = self.now;
        let Some(ask) = self.ask(id) else {
            return false;
        };
        if ask.state == Asked::Closed {
            return true;
        }
        if ask.state != Asked::Not {
            ask.stays("its worker went away".into(), now);
            self.owe_ingress(id);
        }
        false
    }

    /// A turn ended or work in the background did: a moment to ask again.
    pub(crate) fn ask_soon(&mut self, id: &ConversationId) {
        if let Some(ask) = self.ask(id) {
            ask.next = Timestamp(0);
        }
    }
}
