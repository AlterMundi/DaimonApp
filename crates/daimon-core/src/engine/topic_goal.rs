//! One conversation changes another's goal (`g-session-self-goal`).
//!
//! The change is typed and travels as a consultation: the core of the
//! conversation it is for applies it with no model turn, shows it there once
//! and answers whoever asked. Who may is decided where it is asked
//! ([`Core::ask_topic_goal`]); what a conversation takes, where it is applied
//! ([`Core::take_topic_goal`]).

use crate::contract::{ControllerRefusal, ControllerReply, TopicGoalChange};
use crate::error::CoreError;
use crate::ids::{ConversationId, OriginalId, Timestamp};
use crate::model::{
    Author, ConsultScope, Conversation, GoalStatus, Original, Phase, Report, ReportState,
    ReturnAddress, Turn, Visibility,
};

use super::Core;
use super::control::{Authority, goal_view};
use super::queue::Incoming;

impl TopicGoalChange {
    /// The change in words: what a conversation that reads it as an ordinary
    /// request (one of the old engine, or of an earlier release) is asked.
    pub fn words(&self) -> String {
        let what = match self {
            Self::Set { objective } => {
                return format!(
                    "Set your own goal to the objective below, unless a person paused the goal you have: then leave it and say so.\n\n{objective}"
                );
            }
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Clear => "Mark complete",
        };
        format!("{what} your own goal, unless a person paused it: then leave it and say so.")
    }

    fn done(&self) -> &'static str {
        match self {
            Self::Set { .. } => "set",
            Self::Pause => "paused",
            Self::Resume => "resumed",
            Self::Clear => "cleared",
        }
    }
}

impl Core {
    /// A session asks to change the goal of conversation `to`: on the paired
    /// person's message or goal, or on its own, by their standing grant to
    /// every conversation of theirs (`CoreConfig::coordinates`). It is always
    /// the author, never the person; and what another person wrote is no
    /// ground for it.
    pub(super) fn ask_topic_goal(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        named: Option<&Turn>,
        to: ConversationId,
        change: TopicGoalChange,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        let blank =
            matches!(&change, TopicGoalChange::Set { objective } if objective.trim().is_empty());
        if to == conv.id || blank {
            return refused(ControllerRefusal::InvalidArguments);
        }
        let inside = self.state.conversations.contains_key(&to);
        if !(inside && conv.reachable.contains(&to) || !inside && self.config.outside_consult) {
            return refused(ControllerRefusal::Unreachable);
        }
        let (original, goal) = match named.map(|t| self.chain_authority(conv, t)) {
            Some(Authority::Revoked) => return refused(ControllerRefusal::ChainRevoked),
            Some(Authority::Human(o)) => (Some(o), None),
            Some(Authority::Goal(revision, author)) => (None, Some((revision, author))),
            Some(Authority::None) | None
                if self.config.coordinates && !named.is_some_and(|t| self.for_another(t)) =>
            {
                (None, None)
            }
            Some(Authority::None) | None => return refused(ControllerRefusal::NoAuthority),
        };
        if self.consult_depth(live) >= self.config.consult_chain_limit {
            return refused(ControllerRefusal::ConsultationChainTooLong);
        }
        if inside {
            let by = Author::Conversation {
                id: conv.id.clone(),
            };
            let (state, text) = self.change_topic_goal(&to, &change, by, &conv.id.0);
            return ControllerReply::Ok {
                goal: (state == ReportState::Done).then(|| goal_view(self.state.goals.get(&to))),
                consultation: None,
                topic: None,
                note: Some(text),
            };
        }
        if live.is_none() && self.loop_braked(conv) {
            self.pause_spent(&conv.id);
            return refused(ControllerRefusal::Paused);
        }
        let cid = self.open_consultation(
            conv,
            live,
            original,
            goal,
            to,
            change.words(),
            ConsultScope::Conversation,
            Visibility::Shared,
        );
        if let Some(mut c) = self.state.consultations.get(&cid).cloned() {
            c.goal_change = Some(change);
            self.put_consultation(c);
        }
        ControllerReply::Ok {
            goal: None,
            consultation: Some(cid),
            topic: None,
            note: None,
        }
    }

    /// Whether the turn serves somebody's words that are not the paired
    /// person's own: another person's, or what was forwarded; also the return
    /// of what was asked for them.
    fn for_another(&self, turn: &Turn) -> bool {
        let anothers = |o: &Original| o.author.is_human() && !self.human_authority(o);
        let originals = &self.state.originals;
        turn.originals
            .iter()
            .filter_map(|o| originals.get(o))
            .any(|o| {
                anothers(o)
                    || (o.refers_to.as_ref())
                        .and_then(|h| originals.get(h))
                        .is_some_and(anothers)
            })
    }

    /// A goal change another entry's conversation asked for (`incoming`, its
    /// request): kept as any request of a session, applied and answered with
    /// a report in the same commit, and never given to the harness. The same
    /// request again changes nothing and finds the same record.
    pub fn take_topic_goal(
        &mut self,
        now: Timestamp,
        incoming: Incoming,
        change: &TopicGoalChange,
    ) -> Result<OriginalId, CoreError> {
        self.run(now, |core| {
            let (conversation, by) = (incoming.conversation.clone(), incoming.author.clone());
            let received = core.receive_inner(incoming)?;
            if received.duplicate {
                return Ok(received.original);
            }
            let from = match &by {
                Author::Session { id, name, .. } => name.clone().unwrap_or_else(|| id.clone()),
                _ => String::new(),
            };
            let (state, text) = core.change_topic_goal(&conversation, change, by, &from);
            let mut o = core.original(&received.original)?;
            let mut m = o.commission.take().unwrap_or_default();
            m.state = state.into();
            m.reports.push(Report {
                state,
                text,
                at: core.now,
                turn: None,
            });
            o.commission = Some(m);
            core.put_original(o);
            core.release_obligation(&received.original);
            core.force_phase(&received.original, Phase::Answered);
            Ok(received.original)
        })
    }

    /// Applies the change to the conversation's goal and shows it there. What
    /// holds it is the person's: a Stop, or a goal they paused, which no
    /// other conversation resumes, replaces or ends.
    fn change_topic_goal(
        &mut self,
        conversation: &ConversationId,
        change: &TopicGoalChange,
        by: Author,
        from: &str,
    ) -> (ReportState, String) {
        let no = |why: &str| (ReportState::Declined, format!("Nothing changed: {why}"));
        let Some(conv) = self.state.conversations.get(conversation).cloned() else {
            return no("there is no such conversation.");
        };
        if conv.arbiter {
            return no("an arbiter has no goal.");
        }
        if conv.stop.is_some() {
            return no("a person stopped that conversation: they write /resume in that topic.");
        }
        let goal = self.state.goals.get(conversation).cloned();
        let status = goal.as_ref().map(|g| g.status);
        if status == Some(GoalStatus::Paused)
            && goal
                .as_ref()
                .and_then(|g| g.paused_by.as_ref())
                .is_some_and(Author::is_human)
        {
            return no(
                "a person paused that goal; only they lift it: they write /goal resume in that topic, or /goal with a new objective.",
            );
        }
        let open = matches!(status, Some(GoalStatus::Active | GoalStatus::Paused));
        let changed = match change {
            TopicGoalChange::Set { objective } => {
                self.cancel_checks(conversation);
                self.set_goal_inner(conversation, objective.trim().to_owned(), by)
                    .is_ok()
            }
            TopicGoalChange::Pause if status == Some(GoalStatus::Active) => {
                self.pause_goal_inner(conversation, &by);
                true
            }
            TopicGoalChange::Resume if open => self.resume_goal_inner(conversation, by),
            TopicGoalChange::Clear if open => {
                self.cancel_checks(conversation);
                self.clear_goal_inner(conversation, by);
                true
            }
            _ => return no("that conversation has no goal this applies to."),
        };
        if !changed {
            return no("its goal was already so, or it has no session yet.");
        }
        let what = change.done();
        let Some(g) = self.state.goals.get(conversation).cloned() else {
            return no("that conversation has no goal.");
        };
        let shown = format!(
            "#{from} {what} the goal of this conversation (revision {}). Objective: {}",
            g.revision, g.objective
        );
        // Shown in its topic also where no person has written yet.
        let surface = conv.home_surface;
        if !self.notice_home(conversation, Vec::new(), shown.clone())
            && let Some(surface) = surface
        {
            let topic = ReturnAddress {
                surface,
                conversation: conversation.0.clone(),
                message: None,
            };
            self.notice(Some(conversation), topic, Vec::new(), shown);
        }
        let mut text = format!(
            "The goal was {what} (revision {}). Objective: {}",
            g.revision, g.objective
        );
        if g.status == GoalStatus::Active && self.brake_holds(conversation) {
            text.push_str(" The loop brake holds it until that conversation's next message.");
        }
        (ReportState::Done, text)
    }
}
