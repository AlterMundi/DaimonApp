//! One conversation changes another's goal (`g-session-self-goal`).
//!
//! The change is typed and travels as a consultation: the core of the
//! conversation it is for applies it with no model turn, shows it there once
//! and answers whoever asked. Who may is decided where it is asked
//! ([`Core::ask_topic_goal`]); what a conversation takes, where it is applied
//! ([`Core::take_topic_goal`]).

use crate::contract::{ControllerRefusal, ControllerReply, TopicGoalChange};
use crate::error::CoreError;
use crate::ids::{ConsultationId, ConversationId, OriginalId, Timestamp};
use crate::model::{
    AttemptState, AttemptVia, Author, ConsultScope, Conversation, Goal, GoalStatus,
    ON_ANOTHERS_WORDS, Original, PEER_MESSAGES, PersonAsked, Phase, Report, ReportState,
    ReturnAddress, Turn, TurnKind, TurnState, Visibility, WordsOf,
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
            Self::Show => {
                return "Say what your own goal is: its objective, status and revision. Change nothing.".into();
            }
            Self::IfRevision { revision, then } => {
                return format!(
                    "Only if your own goal is at revision {revision}, and otherwise change nothing and say so: {}",
                    then.words()
                );
            }
        };
        format!("{what} your own goal, unless a person paused it: then leave it and say so.")
    }

    /// The same where the person asked the general conversation for it: their
    /// own pause is no reason to leave a goal paused.
    fn words_for(&self, person: Option<&PersonAsked>) -> String {
        let resumes = match self {
            Self::IfRevision { then, .. } => **then == Self::Resume,
            change => *change == Self::Resume,
        };
        match person.filter(|_| resumes) {
            None => self.words(),
            Some(p) => {
                let words = self.words();
                let end = ", unless a person paused it: then leave it and say so.";
                format!(
                    "{}, also if they paused it: {} asked for it. If they stopped this conversation, leave it and say so.",
                    words.strip_suffix(end).unwrap_or(&words),
                    p.told()
                )
            }
        }
    }

    /// An objective to set that says nothing.
    fn blank(&self) -> bool {
        match self {
            Self::Set { objective } => objective.trim().is_empty(),
            Self::IfRevision { then, .. } => then.blank(),
            _ => false,
        }
    }

    fn done(&self) -> &'static str {
        match self {
            Self::Set { .. } => "set",
            Self::Pause => "paused",
            Self::Resume => "resumed",
            Self::Clear => "cleared",
            Self::Show | Self::IfRevision { .. } => "read",
        }
    }
}

/// A goal as whoever asked for it reads it.
fn stands(goal: Option<&Goal>) -> String {
    let Some(g) = goal else {
        return "It has no goal (revision 0).".into();
    };
    let by = match &g.updated_by {
        Author::Human { .. } => "a person".into(),
        Author::Session { id, name, .. } => format!("#{}", name.as_ref().unwrap_or(id)),
        _ => "that conversation".to_string(),
    };
    let paused = (g.paused_by.as_ref()).is_some_and(Author::is_human);
    format!(
        "Its goal is {}{} at revision {}, last changed by {by}. Objective: {}",
        format!("{:?}", g.status).to_lowercase(),
        if paused { " (a person paused it)" } else { "" },
        g.revision,
        g.objective
    )
}

impl Core {
    /// A session asks to change the goal of conversation `to`: on the paired
    /// person's message or goal, or on its own, by their standing grant to
    /// every conversation of theirs (`CoreConfig::coordinates`). It is always
    /// the author, never the person; and what another person wrote is no
    /// ground for it, in no later turn either ([`Self::acts_for`]).
    pub(super) fn ask_topic_goal(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        named: Option<&Turn>,
        to: ConversationId,
        change: TopicGoalChange,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        if to == conv.id || change.blank() {
            return refused(ControllerRefusal::InvalidArguments);
        }
        let inside = self.state.conversations.contains_key(&to);
        if !(inside && conv.reachable.contains(&to) || !inside && self.config.outside_consult) {
            return refused(ControllerRefusal::Unreachable);
        }
        let (original, goal) = match named.map(|t| self.chain_authority(conv, t)) {
            Some(Authority::Revoked) => return refused(ControllerRefusal::ChainRevoked),
            _ if self.acts_for(&conv.id, named).is_some() => {
                return refused(ControllerRefusal::NoAuthority);
            }
            Some(Authority::Human(o)) => (Some(o), None),
            Some(Authority::Goal(revision, author)) => (None, Some((revision, author))),
            Some(Authority::None) | None if self.config.coordinates => (None, None),
            Some(Authority::None) | None => return refused(ControllerRefusal::NoAuthority),
        };
        if self.consult_depth(live) >= self.config.consult_chain_limit {
            return refused(ControllerRefusal::ConsultationChainTooLong);
        }
        let person = self.person_asked(conv, named);
        if inside {
            let by = Author::Conversation {
                id: conv.id.clone(),
            };
            let (state, text) =
                self.change_topic_goal(&to, &change, by, &conv.id.0, person.as_ref());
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
            change.words_for(person.as_ref()),
            ConsultScope::Conversation,
            Visibility::Shared,
        );
        if let Some(mut c) = self.state.consultations.get(&cid).cloned() {
            match change {
                TopicGoalChange::Show | TopicGoalChange::IfRevision { .. } => {
                    c.goal_ask = Some(change);
                }
                _ => c.goal_change = Some(change),
            }
            c.person_asked = person;
            self.put_consultation(c);
        }
        ControllerReply::Ok {
            goal: None,
            consultation: Some(cid),
            topic: None,
            note: None,
        }
    }

    /// The paired person, where `turn` answers a message of theirs to the
    /// general conversation (`CoreConfig::general`) and nothing else: a turn
    /// is worth the least of its inputs, from the moment each enters. So not a
    /// goal's turn, nor one with another conversation's answer or a module's
    /// batch in it or on its way to it, whichever came first, and not after
    /// somebody else's words ([`Self::acts_for`]).
    fn person_asked(&self, conv: &Conversation, turn: Option<&Turn>) -> Option<PersonAsked> {
        let turn = turn.filter(|_| self.config.general)?;
        if self.acts_for(&conv.id, Some(turn)).is_some() {
            return None;
        }
        // A steer nobody said was read may have been.
        let on_the_way = (self.state.attempts.values())
            .filter(|a| a.turn == turn.id && a.via == AttemptVia::Steer)
            .filter(|a| a.state != AttemptState::NotSent)
            .map(|a| &a.original);
        let theirs =
            |o: &OriginalId| (self.state.originals.get(o)).is_some_and(|o| self.human_authority(o));
        if !matches!(turn.kind, TurnKind::Originals)
            || !turn.originals.iter().chain(on_the_way).all(theirs)
        {
            return None;
        }
        let o = self.state.originals.get(turn.originals.last()?)?;
        let client = o.envelope.as_ref().and_then(|e| e.client.as_ref());
        Some(PersonAsked {
            name: self.speaker(o).and_then(|s| s.name),
            through: client.map_or_else(|| o.surface.client().into(), |c| c.surface.clone()),
        })
    }

    /// Whose words, not the paired person's own, an original brings:
    /// another person's, what was forwarded, or what comes of a request
    /// asked on such words, here or in the entry that asked, or answered
    /// after them.
    fn words_of_another(&self, o: &Original) -> Option<Author> {
        let state = &self.state;
        let written = |o: &Original| {
            let anothers = match &o.author {
                Author::Human { .. } => !self.human_authority(o),
                Author::Session { words, .. } => *words == Some(WordsOf::Another),
                Author::Module { name } => {
                    name == PEER_MESSAGES || name.ends_with(ON_ANOTHERS_WORDS)
                }
                _ => false,
            };
            anothers.then(|| o.effective_author())
        };
        let asked = || {
            let c = state.consultations.get(o.consultation.as_ref()?)?;
            let answer = c.answered_for.as_ref().filter(|_| c.request != o.id);
            c.another().or(answer).cloned()
        };
        let referred = || written(state.originals.get(o.refers_to.as_ref()?)?);
        written(o).or_else(asked).or_else(referred)
    }

    /// Whoever answers a consultation of this core acted for somebody else as
    /// it did (`another`), so what it said is no ground of the person's.
    pub(super) fn answered_for(&mut self, cid: &ConsultationId, another: bool) {
        let Some(c) = self.state.consultations.get(cid).filter(|_| another) else {
            return;
        };
        let (id, request) = (c.to.0.clone(), c.request.0.clone());
        self.mark_answered(cid, id, request);
    }

    /// The same, said by the entry of the conversation asked (`by`, under the
    /// record `request`), before the answer itself is received.
    pub fn answer_is_anothers(
        &mut self,
        now: Timestamp,
        cid: &ConsultationId,
        by: String,
        request: String,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.mark_answered(cid, by, request);
            Ok(())
        })
    }

    fn mark_answered(&mut self, cid: &ConsultationId, id: String, request: String) {
        let c = self.state.consultations.get(cid).cloned();
        if let Some(mut c) = c.filter(|c| c.answered_for.is_none()) {
            c.answered_for = Some(Author::Session {
                id,
                name: None,
                request,
                parent: None,
                depth: 0,
                arbiter: false,
                words: Some(WordsOf::Another),
            });
            self.put_consultation(c);
        }
    }

    /// Whether an original brings the paired person's own words: theirs, or
    /// what another conversation asks on a message of theirs.
    fn words_of_the_person(&self, o: &Original) -> bool {
        let request = || {
            let c = self.state.consultations.get(o.consultation.as_ref()?)?;
            let on = (c.request == o.id && c.also_for.is_none()).then_some(c.original.as_ref()?)?;
            self.state.originals.get(on)
        };
        match &o.author {
            Author::Session { words, .. } => *words == Some(WordsOf::Person),
            Author::Conversation { .. } => request().is_some_and(|h| self.human_authority(h)),
            _ => self.human_authority(o),
        }
    }

    /// Who, not the paired person, a conversation acts for in `turn` (`None`:
    /// now): whoever's words it had last, until the person's own come there
    /// again (written there, or what another conversation asks on a message of
    /// theirs), in a turn with nobody else's. Nothing they do with its goal
    /// ends it. The turns between, the goal's own included, are still that
    /// other's: what they asked stays in the session. A turn that heard both,
    /// in either order, is theirs too: nothing tells whose words a call in it
    /// follows.
    pub(super) fn acts_for(
        &self,
        conversation: &ConversationId,
        turn: Option<&Turn>,
    ) -> Option<Author> {
        let mut turns: Vec<&Turn> = (self.state.turns.values())
            .filter(|t| &t.conversation == conversation && t.state != TurnState::Withdrawn)
            .filter(|t| turn.is_none_or(|now| (t.started_at, &t.id) <= (now.started_at, &now.id)))
            .collect();
        turns.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
        // A steer nobody said was read, or not sent, may have been heard.
        let on_the_way: Vec<_> = (self.state.attempts.values())
            .filter(|a| a.via == AttemptVia::Steer)
            .filter(|a| !matches!(a.state, AttemptState::NotSent | AttemptState::Incorporated))
            .collect();
        for t in turns {
            let original = |o: &OriginalId| self.state.originals.get(o);
            let persons =
                (t.originals.iter().filter_map(original)).any(|o| self.words_of_the_person(o));
            let sent = on_the_way.iter().filter(|a| a.turn == t.id);
            let others = (t.originals.iter().chain(sent.map(|a| &a.original)))
                .filter_map(original)
                .filter(|o| !self.words_of_the_person(o))
                .filter_map(|o| Some((o.receipts.reception, self.words_of_another(o)?)))
                .max_by_key(|(at, _)| *at);
            if let Some((_, by)) = others {
                return Some(by);
            }
            if persons {
                return None;
            }
        }
        None
    }

    /// What a consultation opened in `turn` stands on besides the person's
    /// original: for somebody else, their words alone, also in the turn of a
    /// goal of the person's; the goal otherwise.
    pub(super) fn asked_for(
        &self,
        conversation: &ConversationId,
        turn: Option<&Turn>,
        goal: Option<(u64, Author)>,
    ) -> (Option<(u64, Author)>, Option<Author>) {
        match self.acts_for(conversation, turn) {
            Some(by) => (None, Some(by)),
            None => (goal, None),
        }
    }

    /// A goal change another entry's conversation asked for (`incoming`, its
    /// request): kept as any request of a session, applied and answered with
    /// a report in the same commit, and never given to the harness. The same
    /// request again changes nothing and finds the same record. `person`: who
    /// asked the general conversation for it, as its core read it.
    pub fn take_topic_goal(
        &mut self,
        now: Timestamp,
        incoming: Incoming,
        change: &TopicGoalChange,
        person: Option<&PersonAsked>,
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
            // The two say the same, or neither is believed.
            let on_theirs = matches!(
                &by,
                Author::Session {
                    words: Some(WordsOf::Person),
                    ..
                }
            );
            let person = person.filter(|_| on_theirs);
            let (state, text) = core.change_topic_goal(&conversation, change, by, &from, person);
            let mut o = core.original(&received.original)?;
            let mut m = o.commission.take().unwrap_or_default();
            m.state = state.into();
            m.reports.push(Report {
                state,
                text,
                at: core.now,
                turn: None,
                for_another: false,
            });
            o.commission = Some(m);
            core.put_original(o);
            core.release_obligation(&received.original);
            core.force_phase(&received.original, Phase::Answered);
            Ok(received.original)
        })
    }

    /// Shown in the conversation's topic, also where no person has written yet.
    pub(super) fn notice_topic(&mut self, conversation: &ConversationId, text: String) {
        let conv = self.state.conversations.get(conversation);
        let surface = conv.and_then(|c| c.home_surface);
        if !self.notice_home(conversation, Vec::new(), text.clone())
            && let Some(surface) = surface
        {
            let topic = ReturnAddress {
                surface,
                conversation: conversation.0.clone(),
                message: None,
            };
            self.notice(Some(conversation), topic, Vec::new(), text);
        }
    }

    /// Applies the change to the conversation's goal and shows it there. What
    /// holds it is the person's: a Stop, or a goal they paused, which no
    /// other conversation resumes, replaces or ends. What they ask of the
    /// general conversation themselves (`person`) resumes it.
    fn change_topic_goal(
        &mut self,
        conversation: &ConversationId,
        change: &TopicGoalChange,
        by: Author,
        from: &str,
        person: Option<&PersonAsked>,
    ) -> (ReportState, String) {
        let no = |why: &str| (ReportState::Declined, format!("Nothing changed: {why}"));
        let Some(conv) = self.state.conversations.get(conversation).cloned() else {
            return no("there is no such conversation.");
        };
        if conv.arbiter {
            return no("an arbiter has no goal.");
        }
        let goal = self.state.goals.get(conversation).cloned();
        match change {
            TopicGoalChange::Show => return (ReportState::Done, stands(goal.as_ref())),
            TopicGoalChange::IfRevision { revision, then } => {
                if goal.as_ref().map_or(0, |g| g.revision) == *revision {
                    return self.change_topic_goal(conversation, then, by, from, person);
                }
                return no(&format!(
                    "it is not at revision {revision} any more. {}",
                    stands(goal.as_ref())
                ));
            }
            _ => {}
        }
        if conv.stop.is_some() {
            return no("a person stopped that conversation: they write /resume in that topic.");
        }
        let status = goal.as_ref().map(|g| g.status);
        let theirs = status == Some(GoalStatus::Paused)
            && goal
                .as_ref()
                .and_then(|g| g.paused_by.as_ref())
                .is_some_and(Author::is_human);
        let person = person.filter(|_| theirs && *change == TopicGoalChange::Resume);
        if theirs && person.is_none() {
            return no(
                "a person paused that goal; only they lift it: they ask the daimon's general conversation to resume it, in a message that it reads in a turn of its own (one read together with another conversation's answer, or in a goal's turn, does not count: tell them, and they ask again), or in that topic they write /goal resume, or /goal with a new objective.",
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
        let asked = person.map_or_else(String::new, |p| format!(", asked by {}", p.told()));
        let shown = format!(
            "#{from} {what} the goal of this conversation{asked} (revision {}). Objective: {}",
            g.revision, g.objective
        );
        self.notice_topic(conversation, shown);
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
