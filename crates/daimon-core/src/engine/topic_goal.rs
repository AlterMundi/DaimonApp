//! One conversation changes another's goal (`g-session-self-goal`).
//!
//! The change is typed and travels as a consultation: the core of the
//! conversation it is for applies it with no model turn, shows it there once
//! and answers whoever asked. Who may is decided where it is asked
//! ([`Core::ask_topic_goal`]); what a conversation takes, where it is applied
//! ([`Core::take_topic_goal`]).

use std::collections::BTreeSet;

use crate::contract::{ControllerRefusal, ControllerReply, TopicGoalChange};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConsultationId, ConversationId, OriginalId, Timestamp};
use crate::model::{
    Attempt, AttemptState, AttemptVia, Author, ConsultScope, Conversation, Goal, GoalStatus, Heard,
    ON_ANOTHERS_WORDS, Obligation, ObligationState, Original, PEER_MESSAGES, PersonAsked, Phase,
    Producer, Receipts, Report, ReportState, ResolveAction, ReturnAddress, Turn, TurnKind,
    TurnState, Visibility, WordsOf,
};

use super::Core;
use super::control::{Authority, goal_view};
use super::held::Ask;
use super::queue::Incoming;
use super::recall::known_author;

/// What is said beside a refusal whose message is given again.
pub const GIVEN_AGAIN: &str = "\n[core: that was refused only because the turn that asked for it read something else too. The person's message is given to you again, alone, in a turn of its own, and that turn settles it: do nothing about it here, and do not ask them to repeat it.]";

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

    /// The change, whatever revision it is for.
    fn bare(&self) -> &Self {
        match self {
            Self::IfRevision { then, .. } => then.bare(),
            change => change,
        }
    }

    pub(super) fn resumes(&self) -> bool {
        *self.bare() == Self::Resume
    }

    fn shows(&self) -> bool {
        *self.bare() == Self::Show
    }

    /// The same where the person asked the general conversation for it: their
    /// own pause is no reason to leave a goal paused.
    fn words_for(&self, person: Option<&PersonAsked>) -> String {
        match person.filter(|_| self.resumes()) {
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
        let shared_turn = if change.resumes() || change.shows() {
            self.theirs_in(named)
        } else {
            Vec::new()
        };
        if inside {
            let by = Author::Conversation {
                id: conv.id.clone(),
            };
            let paused = self.person_paused(&to, &change);
            let (state, mut text) =
                self.change_topic_goal(&to, &change, by, &conv.id.0, person.as_ref());
            if state == ReportState::Declined
                && paused.is_some_and(|at| self.give_again(&conv.id, &shared_turn, at))
            {
                text.push_str(GIVEN_AGAIN);
            }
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
        let ask = Ask {
            to,
            question: change.words_for(person.as_ref()),
            scope: ConsultScope::Conversation,
            visibility: Visibility::Shared,
            project: None,
            handed: None,
        };
        let cid = self.open_consultation(conv, live, original, goal, ask);
        if let Some(mut c) = self.state.consultations.get(&cid).cloned() {
            match change {
                TopicGoalChange::Show | TopicGoalChange::IfRevision { .. } => {
                    c.goal_ask = Some(change);
                }
                _ => c.goal_change = Some(change),
            }
            c.person_asked = person;
            c.shared_turn = shared_turn;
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
            at: (turn.originals.iter())
                .filter_map(|o| self.state.originals.get(o))
                .map(Original::written_at)
                .min()?,
        })
    }

    /// The paired person's messages in a turn of the general conversation,
    /// also those on their way to it, and those of the turn that asked how a
    /// goal stands where the answer is read in this one: to look first costs
    /// them nothing. None in a turn that gives them again.
    fn theirs_in(&self, turn: Option<&Turn>) -> Vec<OriginalId> {
        let Some(turn) = turn.filter(|t| self.config.general && !self.gives_again(t)) else {
            return Vec::new();
        };
        let mut all: Vec<&OriginalId> = turn.originals.iter().collect();
        for a in self.state.attempts.values() {
            if a.turn == turn.id && a.state != AttemptState::NotSent && !all.contains(&&a.original)
            {
                all.push(&a.original);
            }
        }
        let mut theirs: Vec<OriginalId> = Vec::new();
        for o in all.iter().filter_map(|o| self.state.originals.get(*o)) {
            let read = (o.consultation.as_ref())
                .and_then(|c| self.state.consultations.get(c))
                .filter(|c| c.goal_ask.is_some() && !c.chain_revoked && !c.withdrawn);
            if self.human_authority(o) {
                theirs.push(o.id.clone());
            } else if let Some(c) = read.filter(|c| c.request != o.id) {
                theirs.extend(c.shared_turn.iter().cloned());
            }
        }
        let mut seen = BTreeSet::new();
        theirs.retain(|o| seen.insert(o.clone()));
        theirs
    }

    /// When a person paused the goal of `conversation`, where that alone
    /// refuses `change`: to resume it, with nothing else that holds it.
    fn person_paused(
        &self,
        conversation: &ConversationId,
        change: &TopicGoalChange,
    ) -> Option<Timestamp> {
        let conv = self.state.conversations.get(conversation)?;
        let g = self.state.goals.get(conversation)?;
        (g.paused_by_person() && change.resumes() && conv.stop.is_none() && !conv.arbiter)
            .then_some(g.updated_at)
    }

    /// The conversation asked declined to resume a goal because a person had
    /// paused it (`paused`), and `cid` was asked in a turn the person's
    /// message shared: that message is given again, alone. True while it
    /// waits for that turn; what whoever asked reads then says so
    /// ([`GIVEN_AGAIN`]).
    pub fn give_shared_again(
        &mut self,
        now: Timestamp,
        cid: &ConsultationId,
        paused: Timestamp,
    ) -> Result<bool, CoreError> {
        self.run(now, |core| {
            let c = core.state.consultations.get(cid).cloned();
            // A Stop since then ended what that turn had asked for.
            let c = c.filter(|c| !c.chain_revoked && !c.withdrawn);
            Ok(c.is_some_and(|c| core.give_again(&c.from, &c.shared_turn, paused)))
        })
    }

    /// Queues those messages once more, each once ever, with their author,
    /// place and moment, for a turn of their own. Not one the pause came
    /// after, nor in a stopped conversation.
    fn give_again(
        &mut self,
        conversation: &ConversationId,
        messages: &[OriginalId],
        paused: Timestamp,
    ) -> bool {
        let stopped = self.state.conversations.get(conversation);
        if stopped.is_none_or(|c| c.stop.is_some()) {
            return false;
        }
        let waits = |p: &Phase| matches!(p, Phase::Queued | Phase::RetainedUnsent { .. });
        let mut given = false;
        for m in messages {
            let Some(o) = self.state.originals.get(m).cloned() else {
                continue;
            };
            // One the harness did not take is given anyway.
            if o.written_at() < paused || waits(&o.phase) {
                continue;
            }
            let key = format!("again:{m}");
            let given_as = (conversation.clone(), Producer::Own, key.clone());
            if let Some(before) = self.state.dedup.get(&given_as) {
                given |= (self.state.originals.get(before)).is_some_and(|b| waits(&b.phase));
                continue;
            }
            let id = OriginalId::new(self.next_id("o"));
            self.store_original(Original {
                id: id.clone(),
                receipts: Receipts {
                    reception: o.receipts.reception,
                    ..Receipts::default()
                },
                obligation: Some(Obligation {
                    owner: conversation.clone(),
                    state: ObligationState::Open,
                }),
                phase: Phase::Queued,
                attempts: Vec::new(),
                declined_by: Vec::new(),
                dedup: Some(key),
                again: Some(m.clone()),
                ..o
            });
            self.emit(EventKind::OriginalReceived {
                original: id,
                conversation: conversation.clone(),
            });
            given = true;
        }
        given
    }

    /// A Stop: what was to be given again and has not been is not.
    pub(super) fn drop_given_again(&mut self, conversation: &ConversationId) {
        let waiting: Vec<OriginalId> = (self.state.originals.values())
            .filter(|o| &o.conversation == conversation && o.again.is_some())
            .filter(|o| matches!(o.phase, Phase::Queued | Phase::RetainedUnsent { .. }))
            .map(|o| o.id.clone())
            .collect();
        for id in waiting {
            self.release_obligation(&id);
            self.force_phase(
                &id,
                Phase::Resolved {
                    action: ResolveAction::Dismissed,
                },
            );
        }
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
        let persons = |o: &Original| self.words_of_the_person(o);
        self.last_heard(conversation, turn, persons, |o| self.words_of_another(o))
    }

    /// What a microphone heard that a conversation acts on in `turn` (`None`:
    /// now), by the same rule: a turn that had it and the person's own message
    /// stands on both, and what is asked in it says that it was heard.
    pub(super) fn heard_before(
        &self,
        conversation: &ConversationId,
        turn: Option<&Turn>,
    ) -> Option<Heard> {
        let persons = |o: &Original| self.words_of_the_person(o);
        self.last_heard(conversation, turn, persons, |o| o.stands_on().cloned())
    }

    /// The same for who may read what is private. A request that does not
    /// record whose words it stands on counts as another's too, and so does
    /// what is only presumed to be the person's: only their own message, by an
    /// author the door knew, makes what follows theirs again.
    pub(super) fn may_act_for_another(&self, turn: &Turn) -> bool {
        let unknown = |o: &Original| {
            let consultation = || self.state.consultations.get(o.consultation.as_ref()?);
            let request = match &o.author {
                Author::Session { .. } => true,
                Author::Conversation { .. } => consultation().is_some_and(|c| c.request == o.id),
                // As the old engine's requests came.
                Author::Module { name } => name.starts_with("session_request "),
                _ => false,
            };
            let asked_on = || self.state.originals.get(consultation()?.original.as_ref()?);
            let presumed = !known_author(o) || asked_on().is_some_and(|o| !known_author(o));
            let whose = request && !self.words_of_the_person(o) || presumed;
            whose.then(|| o.effective_author())
        };
        let persons = |o: &Original| self.human_authority(o) && known_author(o);
        let heard = |o: &Original| self.words_of_another(o).or_else(|| unknown(o));
        self.last_heard(&turn.conversation, Some(turn), persons, heard)
            .is_some()
    }

    /// Whoever `another` says that wrote the words that are not the person's
    /// (`persons`), up to `turn`, if they came after or with the person's last
    /// ones.
    fn last_heard<T>(
        &self,
        conversation: &ConversationId,
        turn: Option<&Turn>,
        persons: impl Fn(&Original) -> bool,
        another: impl Fn(&Original) -> Option<T>,
    ) -> Option<T> {
        let mut turns: Vec<&Turn> = (self.state.turns.values())
            .filter(|t| &t.conversation == conversation && t.state != TurnState::Withdrawn)
            .filter(|t| turn.is_none_or(|now| (t.started_at, &t.id) <= (now.started_at, &now.id)))
            .collect();
        turns.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
        let on_the_way: Vec<_> = self.on_the_way().collect();
        for t in turns {
            let original = |o: &OriginalId| self.state.originals.get(o);
            let theirs = (t.originals.iter().filter_map(original)).any(&persons);
            let sent = on_the_way.iter().filter(|a| a.turn == t.id);
            let others = (t.originals.iter().chain(sent.map(|a| &a.original)))
                .filter_map(original)
                .filter(|o| !persons(o))
                .filter_map(|o| Some((o.receipts.reception, another(o)?)))
                .max_by_key(|(at, _)| *at);
            if let Some((_, by)) = others {
                return Some(by);
            }
            if theirs {
                return None;
            }
        }
        None
    }

    /// The steers nobody said were read, or not sent: they may have been heard.
    pub(super) fn on_the_way(&self) -> impl Iterator<Item = &Attempt> {
        (self.state.attempts.values())
            .filter(|a| a.via == AttemptVia::Steer)
            .filter(|a| !matches!(a.state, AttemptState::NotSent | AttemptState::Incorporated))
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

    /// Whose what a conversation starts in `turn` is, if it is not the person's
    /// ([`crate::model::whose_turn`]). What a commission brought back is whose
    /// that commission is. What is asked on an `original` of the person's, or in
    /// a step of their goal, is theirs. All that a conversation starts takes it
    /// from here, and gives it to what comes of it.
    pub(super) fn set_off_by(
        &self,
        original: Option<&OriginalId>,
        in_goal: bool,
        turn: Option<&Turn>,
    ) -> Option<Author> {
        let wrote = |id: &OriginalId| {
            let o = self.state.originals.get(id)?;
            crate::model::anothers(&o.author, o.surface, o.obligation.is_some())
        };
        if in_goal || original.is_some_and(|o| wrote(o).is_none()) {
            return None;
        }
        let whose = |id: &OriginalId| {
            let o = self.state.originals.get(id)?;
            let by = match o.consultation.as_ref() {
                Some(c) => self.state.consultations.get(c)?.whose(),
                None => wrote(id),
            };
            Some((by?, ()))
        };
        crate::model::whose_turn(turn?.originals.iter().map(whose)).map(|(by, ())| by)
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
        incoming.admitted()?;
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
            let paused = core.person_paused(&conversation, change);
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
                person_paused_at: paused.filter(|_| state == ReportState::Declined),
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
        let place = self.home_place(conversation);
        if !self.notice_home(conversation, Vec::new(), text.clone())
            && let Some(place) = place
        {
            self.notice(Some(conversation), place, Vec::new(), text);
        }
    }

    /// Where the conversation lives, as its host configured it: its own place
    /// on that surface, or the one where a being that is only in the app has
    /// them all.
    #[must_use]
    pub fn home_place(&self, conversation: &ConversationId) -> Option<ReturnAddress> {
        let surface = self.state.conversations.get(conversation)?.home_surface?;
        let app = self.config.app_home.clone();
        Some(ReturnAddress {
            surface,
            conversation: app.unwrap_or_else(|| conversation.0.clone()),
            message: None,
        })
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
                // What holds a goal the person paused is their word, not a
                // revision: nobody else can have changed it since.
                let theirs = goal.as_ref().is_some_and(Goal::paused_by_person);
                if goal.as_ref().map_or(0, |g| g.revision) == *revision
                    || theirs && change.resumes()
                {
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
        let theirs = goal.as_ref().is_some_and(Goal::paused_by_person);
        let person = person.filter(|_| theirs && *change == TopicGoalChange::Resume);
        if let (Some(p), Some(g)) = (person, &goal)
            && g.updated_at > p.at
        {
            return no(
                "a person paused that goal, or stopped its topic, after they asked for it to go on: it stays paused.",
            );
        }
        if theirs && person.is_none() {
            return no(
                "a person paused that goal; only they lift it: they ask the daimon's general conversation to resume it, in a message that it reads in a turn of its own (one read together with another conversation's answer, or in a goal's turn, does not count; goal_resume at once, with no goal_get before), or in that topic they write /goal resume, or /goal with a new objective.",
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
        if g.status == GoalStatus::Active
            && let Some(held) = self.still_held(conversation)
        {
            text.push(' ');
            text.push_str(&held);
        }
        (ReportState::Done, text)
    }
}
