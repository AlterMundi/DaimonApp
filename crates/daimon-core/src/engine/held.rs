//! A request that waits for its conditions before it is sent (`c-holds`).
//!
//! It is a commission of the conversation with itself, with the one [`Wait`]
//! and its checker (`engine::wait`), that keeps what is to be asked
//! ([`Held`]). Once every condition holds, the same commission becomes the
//! request, in one commit and with no model turn. If it can no longer be
//! sent (it expired, a commission it waited for ended otherwise, a person
//! stopped the conversation) whoever asked is told once, in the commit that
//! closes it, and nothing was sent.

use crate::contract::{ControllerRefusal, ControllerReply, HoldCondition, WaitCondition};
use crate::ids::{ConsultationId, ConversationId, OriginalId};
use crate::model::{
    After, Author, Commission, CommissionState, ConsultScope, Consultation, ConsultationState,
    Conversation, Held, ProjectMark, Turn, Visibility, Wait, WakeClass, WakeOn, short_time,
};

use super::Core;
use super::control::Authority;
use super::wait::{Conditions, LONGEST, Waiter, every};

/// What the commission a held request waits for says of it.
enum Prerequisite {
    Waiting,
    Met(String),
    /// It ended in a way that never satisfies it.
    Impossible(String),
}

/// A held request as the person reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRequest {
    /// The commission.
    pub id: ConsultationId,
    /// Whom it is for, and what it asks unless that is private.
    pub what: String,
    /// What it waits for.
    pub awaited: String,
    /// When it expires.
    pub until: String,
}

/// What is asked, once its conditions hold.
pub(super) struct Ask {
    pub to: ConversationId,
    pub question: String,
    pub scope: ConsultScope,
    pub visibility: Visibility,
    /// The project it is about.
    pub project: Option<String>,
    /// The message of the person's that it hands over, when it does.
    pub handed: Option<OriginalId>,
}

/// What it waits for.
pub(super) enum Until {
    /// These conditions of whoever asks.
    All(Vec<HoldCondition>),
    /// One of the conversation's requests is answered or closed.
    Room,
}

impl Core {
    /// The `consult` call with a `hold`, or one over the bound of requests
    /// open at once.
    pub(super) fn hold_consult(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        named: Option<&Turn>,
        ask: Ask,
        when: Until,
        until_ms: u64,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        if !self.reaches(conv, &ask) {
            return refused(ControllerRefusal::Unreachable);
        }
        let link: (Option<OriginalId>, Option<(u64, Author)>) =
            match named.map(|t| self.chain_authority(conv, t)) {
                Some(Authority::Revoked) => return refused(ControllerRefusal::ChainRevoked),
                _ if ask.handed.is_some() => (ask.handed.clone(), None),
                Some(Authority::Human(o)) => (Some(o), None),
                Some(Authority::Goal(revision, author)) => (None, Some((revision, author))),
                Some(Authority::None) | None => (None, None),
            };
        let depth = self.consult_depth(live);
        if depth >= self.config.consult_chain_limit {
            return refused(ControllerRefusal::ConsultationChainTooLong);
        }
        // It expires first: said now, and not when it does.
        let late = |c: &HoldCondition| matches!(c, HoldCondition::Time { after_ms } if *after_ms >= until_ms);
        if matches!(&when, Until::All(when) if when.iter().any(late)) {
            return refused(ControllerRefusal::InvalidArguments);
        }
        let (conditions, room) = match when {
            Until::All(when) => (self.hold_conditions(conv, when), None),
            Until::Room => (Some((WakeOn::Message.into(), Vec::new())), Some(0)),
        };
        let Some((on, after)) = conditions else {
            return refused(ControllerRefusal::InvalidArguments);
        };
        if !(1_000..=LONGEST).contains(&until_ms) || ask.question.trim().is_empty() {
            return refused(ControllerRefusal::InvalidArguments);
        }
        if live.is_none() && self.loop_braked(conv) {
            self.pause_spent(&conv.id);
            return refused(ControllerRefusal::Paused);
        }
        let polled = every(&on, None);
        let until = self.now.plus(until_ms);
        let about = match &ask.project {
            Some(project) => format!(" about project {project}"),
            None => String::new(),
        };
        let reason = format!("to send a request to {}{about}", ask.to);
        let mut wait = self.new_wait(&reason, on, Some(until), polled);
        // A file that is there already holds: it was made before the call.
        wait.existing = true;
        let cid = self.open_work(&conv.id, None, None, link, wait, Some(until_ms));
        if let Some(mut c) = self.state.consultations.get(&cid).cloned() {
            c.question = ask.question;
            c.visibility = ask.visibility;
            c.scope = ask.scope;
            c.project = ask.project.map(|id| ProjectMark { id, revision: None });
            c.depth = depth;
            if let Some(m) = c.commission.as_mut() {
                m.held = Some(Held {
                    to: ask.to,
                    after,
                    room,
                });
            }
            self.put_consultation(c);
        }
        self.count_consult_round(&conv.id, live);
        if let Some(mut t) = live.cloned() {
            t.consultations.push(cid.clone());
            self.put_turn(t);
        }
        let awaited = self.held_for(&cid);
        ControllerReply::Ok {
            goal: None,
            consultation: Some(cid.clone()),
            topic: None,
            note: Some(format!(
                "Held as commission {cid}: it is sent by itself once this holds: {awaited}. If it does not by {}, nothing is sent and you are told. To withdraw it, call report with commission {cid}, state declined.",
                short_time(until)
            )),
        }
    }

    /// The conditions as a wait keeps them, all of which must hold. One on
    /// another commission has no mark to look at: it is `Message` there,
    /// which nothing ends but [`Core::held_ready`].
    fn hold_conditions(
        &self,
        conv: &Conversation,
        when: Vec<HoldCondition>,
    ) -> Option<(Conditions, Vec<After>)> {
        let mut after = Vec::new();
        let mut of = Vec::new();
        for (condition, one) in when.into_iter().enumerate() {
            of.push(match one {
                HoldCondition::Time { after_ms } => WaitCondition::Time { after_ms },
                HoldCondition::Unit { unit, user } => WaitCondition::Unit { unit, user },
                HoldCondition::File { path } => WaitCondition::File { path },
                HoldCondition::Commission { commission, any } => {
                    let commission = ConsultationId::new(commission.trim());
                    self.state
                        .consultations
                        .get(&commission)
                        .filter(|c| c.from == conv.id)?;
                    after.push(After {
                        condition,
                        commission,
                        any,
                    });
                    WaitCondition::Message
                }
            });
        }
        let mut on = of
            .into_iter()
            .map(|one| self.conditions(one).map(|c| c.on))
            .collect::<Option<Vec<WakeOn>>>()?;
        if on.is_empty() || on.len() > super::wait::CONDITIONS_MAX {
            return None;
        }
        let first = on.remove(0);
        let conditions = Conditions {
            on: first,
            all: !on.is_empty(),
            also: on,
        };
        Some((conditions, after))
    }

    /// The requests this conversation holds, oldest first.
    #[must_use]
    pub fn held_requests(&self, conv: &ConversationId) -> Vec<HeldRequest> {
        let mut held: Vec<&Consultation> = (self.state.consultations.values())
            .filter(|c| &c.from == conv && c.state == ConsultationState::Open)
            .filter(|c| c.held().is_some())
            .collect();
        held.sort_by(|a, b| (a.opened_at, &a.id).cmp(&(b.opened_at, &b.id)));
        let view = |c: &Consultation| {
            let to = &c.held()?.to;
            Some(HeldRequest {
                id: c.id.clone(),
                what: if c.visibility == Visibility::Private {
                    format!("a request to {to}")
                } else {
                    format!("a request to {to} «{}»", c.question)
                },
                awaited: self.held_for(&c.id),
                until: c.wait()?.deadline.map(short_time)?,
            })
        };
        held.into_iter().filter_map(view).collect()
    }

    /// What a held request waits for, in words.
    pub(super) fn held_for(&self, cid: &ConsultationId) -> String {
        let Some(c) = self.state.consultations.get(cid) else {
            return String::new();
        };
        let (Some(w), Some(h)) = (c.wait(), c.held()) else {
            return String::new();
        };
        let each: Vec<String> = w
            .conditions()
            .map(|(i, on)| match h.after.iter().find(|a| a.condition == i) {
                Some(a) if a.any => format!("commission {} is closed", a.commission),
                Some(a) => format!("commission {} is done", a.commission),
                None if h.room == Some(i) => format!(
                    "fewer than {} requests of this conversation are unanswered",
                    self.config.open_requests_limit
                ),
                None => on.describe(),
            })
            .collect();
        each.join(" and ")
    }

    /// Requests of a conversation that others work on now: one that was
    /// answered, or that the checks gave up on, takes no place while it waits
    /// for its close.
    fn open_requests(&self, conv: &ConversationId) -> usize {
        let asked = |c: &&Consultation| {
            let answered = c.commission.as_ref().is_some_and(|m| !m.returns.is_empty());
            &c.from == conv
                && c.to != *conv
                && c.goal_asked().is_none()
                && !answered
                && c.stand() != CommissionState::Blocked
        };
        let open = self.state.idx.asked.iter();
        open.filter_map(|c| self.state.consultations.get(c))
            .filter(asked)
            .count()
    }

    /// Those that wait only for room, the first to go first.
    fn waits_for_room(&self, conv: &ConversationId) -> Vec<&Consultation> {
        let open = self.state.idx.asked.iter();
        let mut waits: Vec<&Consultation> = open
            .filter_map(|c| self.state.consultations.get(c))
            .filter(|c| &c.from == conv && c.held().is_some_and(|h| h.room.is_some()))
            .collect();
        waits.sort_by_key(|c| (c.opened_at, c.id.0.len(), &c.id));
        waits
    }

    /// Whether one more request goes out now; those that wait go first.
    pub(super) fn has_room(&self, conv: &ConversationId) -> bool {
        self.open_requests(conv) + self.waits_for_room(conv).len() < self.config.open_requests_limit
    }

    fn prerequisite(&self, a: &After) -> Prerequisite {
        let Some(c) = self.state.consultations.get(&a.commission) else {
            return Prerequisite::Impossible(format!("commission {} is not kept", a.commission));
        };
        if c.state == ConsultationState::Open {
            return Prerequisite::Waiting;
        }
        let stand = c.stand();
        let done =
            matches!(c.state, ConsultationState::Returned { .. }) && stand == CommissionState::Done;
        let said = format!("commission {} ended as {}", a.commission, stand.as_str());
        if done || a.any {
            Prerequisite::Met(said)
        } else {
            Prerequisite::Impossible(said)
        }
    }

    /// Reads the commissions a held request waits for. False when it is over
    /// (whoever asked was told) and nothing else of it is to be read.
    /// `expired`: its deadline came, as this look at the wait decided it.
    pub(super) fn held_ready(&mut self, c: &Consultation, wait: &Wait, expired: bool) -> bool {
        let Some(held) = c.held() else {
            return true;
        };
        if c.chain_revoked {
            self.not_sent(&c.id, "this conversation was stopped while it waited");
            return false;
        }
        if let Some(place) = held.room
            && self.open_requests(&c.from) < self.config.open_requests_limit
            && self
                .waits_for_room(&c.from)
                .first()
                .is_some_and(|f| f.id == c.id)
        {
            let waiter = Waiter::Commission(c.id.clone());
            self.condition_met(
                &waiter,
                place,
                "another request of this conversation was answered or closed",
            );
        }
        for a in &held.after {
            if wait.met.iter().any(|(i, _)| *i == a.condition) {
                continue;
            }
            match self.prerequisite(a) {
                Prerequisite::Waiting => {}
                Prerequisite::Met(evidence) => {
                    self.condition_met(&Waiter::Commission(c.id.clone()), a.condition, &evidence);
                }
                Prerequisite::Impossible(why) => {
                    // Its expiry comes first, as for any other condition.
                    if !expired {
                        self.not_sent(&c.id, &why);
                        return false;
                    }
                }
            }
        }
        true
    }

    /// The wait of a held request is over: it is sent, as the commission it
    /// already is, or it `expired`.
    pub(super) fn held_over(&mut self, cid: &ConsultationId, expired: bool) {
        let Some(mut c) = self.state.consultations.get(cid).cloned() else {
            return;
        };
        let Some(held) = c.held().cloned() else {
            return;
        };
        if expired {
            let awaited = self.held_for(cid);
            return self.not_sent(cid, &format!("it expired waiting for: {awaited}"));
        }
        let about = c.project.as_ref().map(|p| p.id.clone());
        c.to = self.worked_at(&held.to, about.as_deref());
        c.question = self.asked_outside(&c.to, about.as_deref(), c.question);
        // Its first check is counted from here, not since it was held.
        c.commission = Some(Commission {
            counted_from: Some(self.now),
            ..Commission::default()
        });
        c.deadline = self.now.plus(self.config.consultation_deadline_ms);
        let (from, to) = (c.from.clone(), c.to.clone());
        if self.state.conversations.contains_key(&to) {
            self.queue_request(&c);
        }
        self.put_consultation(c);
        self.drop_waiter(&Waiter::Commission(cid.clone()));
        // The entry reads the outbox to know that there is one to publish.
        self.commission_moved(&from, &cid.0, CommissionState::Asked);
    }

    /// It will not be sent: closed, and whoever asked is told, once.
    fn not_sent(&mut self, cid: &ConsultationId, why: &str) {
        let Some(mut c) = self
            .state
            .consultations
            .get(cid)
            .filter(|c| c.state == ConsultationState::Open)
            .cloned()
        else {
            return;
        };
        let Some(to) = c.held().map(|h| h.to.clone()) else {
            return;
        };
        let rid = self.queue_message(
            &c,
            format!(
                "Your held request to {to} (commission {cid}) was not sent: {why}. Nothing was asked. It was: «{}»",
                c.question
            ),
            Author::Module {
                name: "held request".into(),
            },
            WakeClass::Evidence,
            Some(format!("held:{cid}")),
        );
        if let Some(m) = c.commission.as_mut() {
            m.state = CommissionState::Declined;
            m.returns.push(rid.clone());
        }
        self.close(c, rid);
    }
}
