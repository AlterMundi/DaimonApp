//! Human originals a conversation routes to another conversation (#1826).
//!
//! The general conversation answers what the human says to it; some of it
//! belongs to a topic. A turn routes the human original it answers with the
//! controller's `route {to, note}`: the core records the route at once, from
//! its own record of the original (author, surface, origin, words), never
//! from what the model says about it. The entry hands it on after the
//! commit:
//!
//! - to a conversation of the new engine, as an item of that conversation's
//!   ingress, which receives it as the human's original and answers it in
//!   its own topic, or at the origin when that is the app
//!   ([`Core::route_admitted`]);
//! - to a conversation of the old engine, as a visible request standing on
//!   the human's message, through the outside consultation the old Gateway
//!   takes ([`Core::route_through_consultation`]); its answer comes back
//!   here as the consultation's return;
//! - or not at all, with the reason ([`Core::route_refused`]).
//!
//! However it ends, the routing conversation is told once, with a message of
//! the core: that is its receipt. A Stop withdraws the routes not handed on
//! yet. The admission is one transaction of the flag store, idempotent under
//! the route's key, so a route is never uncertain: one handed on again after
//! a crash finds its own item.

use crate::contract::{ControllerRefusal, ControllerReply};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConsultationId, ConversationId, RouteId, Timestamp};
use crate::model::{Author, ConsultScope, Conversation, Route, RouteState, Turn, Visibility};

use super::Core;

/// Why a route a Stop withdrew was not handed on.
const WITHDRAWN: &str = "the conversation was stopped before it was handed on";

/// The longest note a route carries.
pub(crate) const MAX_ROUTE_NOTE: usize = 4_000;

fn state_name(s: &RouteState) -> &'static str {
    match s {
        RouteState::Requested => "requested",
        RouteState::Admitted { .. } => "admitted",
        RouteState::Consulting { .. } => "consulting",
        RouteState::Refused { .. } => "refused",
    }
}

impl Core {
    /// A turn routes the human original it answers. The same call asked
    /// again, or the same original routed again to the same conversation,
    /// is answered with the same route.
    pub(crate) fn request_route(
        &mut self,
        conv: &Conversation,
        turn: Option<&Turn>,
        call: Option<&str>,
        to: ConversationId,
        note: Option<String>,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        let note = note.filter(|n| !n.trim().is_empty());
        if to.0.trim().is_empty()
            || to == conv.id
            || note
                .as_ref()
                .is_some_and(|n| n.chars().count() > MAX_ROUTE_NOTE)
        {
            return refused(ControllerRefusal::InvalidArguments);
        }
        // Only the turn that runs, naming itself, routes; and only a human
        // original it answers (the newest, when it took several).
        let Some(turn) = turn else {
            return refused(ControllerRefusal::NoOriginal);
        };
        let Some(original) = turn
            .originals
            .iter()
            .rev()
            .filter_map(|o| self.state.originals.get(o))
            .find(|o| o.author.is_human() && o.conversation == conv.id)
            .cloned()
        else {
            return refused(ControllerRefusal::NoOriginal);
        };
        let ok = |id: RouteId| ControllerReply::Ok {
            goal: None,
            consultation: None,
            topic: None,
            route: Some(id),
        };
        let call_key = call.map_or_else(
            || format!("{}/{}", turn.id.0, original.id.0),
            |c| format!("{}/{c}", turn.id.0),
        );
        if let Some(existing) = self.state.routes.values().find(|r| {
            r.conversation == conv.id
                && (r.call == call_key || (r.original == original.id && r.to == to))
        }) {
            return ok(existing.id.clone());
        }
        let id = RouteId::new(self.next_id("r"));
        self.put_route(Route {
            id: id.clone(),
            conversation: conv.id.clone(),
            original: original.id.clone(),
            to,
            author: original.author.clone(),
            surface: original.surface,
            origin: original.return_address.clone(),
            text: original.text.clone(),
            source: original.dedup.clone(),
            note,
            call: call_key,
            turn: Some(turn.id.clone()),
            state: RouteState::Requested,
            created_at: self.now,
            told: false,
        });
        self.emit(EventKind::Route {
            route: id.clone(),
            state: "requested".into(),
        });
        ok(id)
    }

    /// The routes the entry has to hand on, oldest first.
    pub fn pending_routes(&self) -> Vec<Route> {
        let mut out: Vec<Route> = self
            .state
            .routes
            .values()
            .filter(|r| r.state == RouteState::Requested)
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        out
    }

    /// Every route, oldest first (for observation).
    pub fn routes(&self) -> Vec<Route> {
        let mut out: Vec<Route> = self.state.routes.values().cloned().collect();
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        out
    }

    /// The route is in the target's ingress, under `receipt`.
    pub fn route_admitted(
        &mut self,
        now: Timestamp,
        id: &RouteId,
        receipt: String,
    ) -> Result<(), CoreError> {
        self.route_transition(now, id, |s, now| match s {
            RouteState::Requested => Some(RouteState::Admitted { receipt, at: now }),
            _ => None,
        })
    }

    /// The route is not handed on, for this reason.
    pub fn route_refused(
        &mut self,
        now: Timestamp,
        id: &RouteId,
        reason: String,
    ) -> Result<(), CoreError> {
        self.route_transition(now, id, |s, _| match s {
            RouteState::Requested => Some(RouteState::Refused { reason }),
            _ => None,
        })
    }

    /// The target is not a conversation of this engine: the route becomes a
    /// visible request of the routing conversation, standing on the human's
    /// original, which the old engine takes as an outside consultation. Its
    /// answer returns here as the consultation's return. Refused when this
    /// core does not ask outside.
    pub fn route_through_consultation(
        &mut self,
        now: Timestamp,
        id: &RouteId,
        question: String,
    ) -> Result<Option<ConsultationId>, CoreError> {
        let route = self
            .state
            .routes
            .get(id)
            .cloned()
            .ok_or_else(|| CoreError::RouteTransition(id.clone()))?;
        if route.state != RouteState::Requested {
            return Err(CoreError::RouteTransition(id.clone()));
        }
        if !self.config.outside_consult {
            self.route_refused(
                now,
                id,
                "the target is not a conversation of this engine, and this core does not ask \
                 the old engine"
                    .into(),
            )?;
            return Ok(None);
        }
        self.run(now, |core| {
            let conv = core
                .state
                .conversations
                .get(&route.conversation)
                .cloned()
                .ok_or_else(|| CoreError::RouteTransition(id.clone()))?;
            if conv.stop.is_some() {
                return Err(CoreError::RouteTransition(id.clone()));
            }
            // The consultation stands on the human's original (its parent in
            // the ledger, which the old engine checks against its own record
            // of the message); the original's own obligation is not touched:
            // the routing conversation's answer to it stays its own.
            let cid = core.open_consultation(
                &conv,
                None,
                None,
                None,
                route.to.clone(),
                question,
                ConsultScope::Conversation,
                Visibility::Shared,
            );
            if let Some(mut c) = core.state.consultations.get(&cid).cloned() {
                c.original = Some(route.original.clone());
                c.effective_author = route.author.clone();
                core.put_consultation(c);
            }
            let mut r = route.clone();
            r.state = RouteState::Consulting {
                consultation: cid.clone(),
            };
            core.emit(EventKind::Route {
                route: id.clone(),
                state: state_name(&r.state).into(),
            });
            core.put_route(r.clone());
            core.tell_route(&r);
            Ok(Some(cid))
        })
    }

    fn route_transition(
        &mut self,
        now: Timestamp,
        id: &RouteId,
        f: impl FnOnce(&RouteState, Timestamp) -> Option<RouteState>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let mut r = core
                .state
                .routes
                .get(id)
                .cloned()
                .ok_or_else(|| CoreError::RouteTransition(id.clone()))?;
            r.state =
                f(&r.state, core.now).ok_or_else(|| CoreError::RouteTransition(id.clone()))?;
            core.emit(EventKind::Route {
                route: id.clone(),
                state: state_name(&r.state).into(),
            });
            core.put_route(r.clone());
            core.tell_route(&r);
            Ok(())
        })
    }

    /// A Stop withdraws, in its own write, the routes of the stopped
    /// conversation not handed on yet; the conversation is told.
    pub(crate) fn withdraw_routes(&mut self, conversation: &ConversationId) {
        let requested: Vec<Route> = self
            .state
            .routes
            .values()
            .filter(|r| &r.conversation == conversation && r.state == RouteState::Requested)
            .cloned()
            .collect();
        for mut r in requested {
            r.state = RouteState::Refused {
                reason: WITHDRAWN.into(),
            };
            self.emit(EventKind::Route {
                route: r.id.clone(),
                state: state_name(&r.state).into(),
            });
            self.put_route(r.clone());
            self.tell_route(&r);
        }
    }

    /// The receipt: tells the routing conversation, once, how its route
    /// ended, as an input of the core.
    fn tell_route(&mut self, r: &Route) {
        if r.told || !self.state.conversations.contains_key(&r.conversation) {
            return;
        }
        let who = match &r.author {
            Author::Human { id } => format!("the human {id}"),
            _ => "the human".into(),
        };
        let text = match &r.state {
            RouteState::Admitted { receipt, .. } => format!(
                "[core] Route {}: the message of {who} was handed to {} ({receipt}). It answers it \
                 there as the human's: in its own topic, or in the app when the message came from \
                 the app. Its answer does not come back here.",
                r.id, r.to
            ),
            RouteState::Consulting { consultation } => format!(
                "[core] Route {}: {} is a conversation of the old engine; the message of {who} was \
                 sent to it as a visible request standing on the human's message (consultation \
                 {consultation}). Its answer comes back here as that consultation's return.",
                r.id, r.to
            ),
            RouteState::Refused { reason } => {
                format!("[core] Route {}: not routed to {}: {reason}.", r.id, r.to)
            }
            RouteState::Requested => return,
        };
        self.tell_conversation(&r.conversation, text);
        let mut told = r.clone();
        told.told = true;
        self.put_route(told);
    }
}
