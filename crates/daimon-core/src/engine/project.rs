//! The project travels with the work (#1914): the one a conversation works
//! for, the guide its turns are given, and how that guide stands when a
//! result returns.
//!
//! Which project it is has one record and one reader ([`Core::project_of`]):
//! it is the conversation's, written with it, and no turn, request, worker or
//! text works it out from anything else. The revision of its guide goes with
//! the turn.
//!
//! The guide is asked for ([`Effect::Look`]) right before a turn starts and
//! again when its result comes back; nothing watches it in between and no
//! model is spent on it. A look is not stored: after a restart it is asked
//! again, and a result that waited for one is reported again by its adapter.
//! Every wait here ends: the source bounds its own time, and past
//! [`LOOK_MAX_MS`] the core goes on with the guide unverified.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::commission::is_request;
use super::control::said;
use super::{Core, Effect};
use crate::contract::{AdapterEvent, ControllerReply, ProjectContext};
use crate::error::CoreError;
use crate::ids::{ConversationId, OriginalId, RequestId, SessionId, Timestamp, TurnId};
use crate::model::{
    AttemptState, Author, Began, ConsultScope, Conversation, ConversationProject, Original,
    ProjectState, Turn, TurnProject, TurnResult,
};
use crate::project::{Guide, KnownProject, Look, Unknown, resolve};

/// The longest the core waits for a look.
pub const LOOK_MAX_MS: u64 = 60_000;
/// A look a turn did not take at once is asked again after this.
const LOOK_FRESH_MS: u64 = 30_000;
/// Changed files named one by one.
const FILES_SHOWN: usize = 20;

/// The looks asked for and what waits for them (not stored).
#[derive(Debug, Clone, Default)]
pub(crate) struct Looks {
    seq: u64,
    starts: BTreeMap<ConversationId, Start>,
    held: BTreeMap<SessionId, Held>,
    again: BTreeMap<SessionId, Again>,
}

/// The look a harness that compacted waits for.
#[derive(Debug, Clone)]
struct Again {
    look: u64,
    at: Timestamp,
    request: RequestId,
    project: String,
    /// The revision the turn that goes on was given.
    had: Option<String>,
    /// Earlier revisions the work it goes on with left at.
    began: Vec<Began>,
}

/// What a turn works for: its conversation's project, and what is compared
/// with its guide now.
#[derive(Debug, Clone, Default)]
pub(crate) struct Work {
    project: Option<String>,
    /// The revisions that work which comes back to it was done at.
    back: Vec<String>,
    /// The revisions its own requests left at.
    left: Vec<String>,
}

impl Work {
    /// It works for no project.
    pub(crate) fn is_none(&self) -> bool {
        self.project.is_none()
    }
}

/// The look of a conversation's next turn.
#[derive(Debug, Clone)]
struct Start {
    look: u64,
    since: Vec<String>,
    at: Timestamp,
    result: Option<Look>,
}

/// What a session's worker said, kept until a look says how to take it.
#[derive(Debug, Clone)]
struct Held {
    look: u64,
    at: Timestamp,
    /// The turn whose result waits; `None`: a continuation, whose look is
    /// its conversation's [`Start`].
    turn: Option<TurnId>,
    events: Vec<AdapterEvent>,
}

impl Core {
    /// The project a name means, or the refusal that names those there are.
    pub(crate) fn project_named(&self, name: &str) -> Result<String, Unknown> {
        resolve(self.config.projects.as_deref(), name)
    }

    /// The project a conversation works for, or none: the only reader of it.
    #[must_use]
    pub fn project_of(&self, conversation: &ConversationId) -> Option<String> {
        self.state.projects.get(conversation)?.project.clone()
    }

    /// The record of it, as it would be kept now.
    pub(crate) fn project_record(&self, conversation: &ConversationId) -> ConversationProject {
        let kept = self.state.projects.get(conversation).cloned();
        kept.unwrap_or_else(|| ConversationProject {
            conversation: conversation.clone(),
            project: None,
            parent: None,
            revision: None,
            since: self.now,
            wanted: None,
            aside: None,
            renew: None,
        })
    }

    /// The revision the request left at that an original answers, where the
    /// work that asked had one.
    fn left_at(&self, o: &Original) -> Option<&String> {
        let id = o.consultation.as_ref().filter(|_| !is_request(o))?;
        self.state.consultations.get(id)?.left_at.as_ref()
    }

    /// Whether what comes back was asked at the revision this turn has. Else
    /// it gets a turn of its own, which says what changed since.
    pub(crate) fn left_at_revision_of(&self, o: &Original, turn: &Turn) -> bool {
        let has = turn.project.as_ref();
        self.left_at(o).is_none_or(|left| {
            has.is_some_and(|p| {
                p.revision.as_ref() == Some(left) || p.began.iter().any(|b| &b.revision == left)
            })
        })
    }

    /// The revision of its project's guide that a conversation's work has now,
    /// or began at: what a request or a worker that leaves now was asked at.
    pub(crate) fn revision_now(&self, conv: &Conversation) -> Option<String> {
        let session = conv.session.as_ref()?;
        if let Some(p) = self.live_turn(session).and_then(|t| t.project) {
            let began = p.began.into_iter().next().map(|b| b.revision);
            return began.or(p.revision);
        }
        self.state.sessions.get(session)?.guide.clone()
    }

    /// What the next turn of a conversation works for. `batch`: what it
    /// answers.
    pub(crate) fn work(&self, conversation: &ConversationId, batch: &[OriginalId]) -> Work {
        let Some(project) = self.project_of(conversation) else {
            return Work::default();
        };
        let of = |id| self.state.originals.get(id);
        let returned = || (batch.iter().filter_map(of)).filter(|o| !is_request(o));
        let same = |o: &Original| {
            let mark = o.project.as_ref().filter(|m| m.id == project);
            mark.and_then(|m| m.revision.clone())
        };
        Work {
            back: returned().filter_map(same).collect(),
            left: returned()
                .filter_map(|o| self.left_at(o).cloned())
                .collect(),
            project: Some(project),
        }
    }

    /// The projects there are, in words.
    pub(crate) fn projects_known(&self) -> String {
        let one = |p: &KnownProject| match p.aliases.as_slice() {
            [] => p.id.clone(),
            names => format!("{} ({})", p.id, names.join(", ")),
        };
        match self.config.projects.as_ref().map(|p| p.known()) {
            None => "No project registry is configured here.".to_string(),
            Some(Err(why)) => format!("The project registry cannot be read: {why}."),
            Some(Ok(all)) if all.is_empty() => "The project registry is empty.".to_string(),
            Some(Ok(all)) => format!(
                "Known projects: {}.",
                all.iter().map(one).collect::<Vec<_>>().join("; ")
            ),
        }
    }

    /// The `project` call: what this conversation works for, and how those it
    /// keeps for other projects stand.
    pub(crate) fn project_op(
        &mut self,
        conv: &Conversation,
        renew: Option<&str>,
    ) -> ControllerReply {
        if let Some(name) = renew {
            return match self.renew_child(&conv.id, name) {
                Ok(note) => said(note),
                Err(why) => ControllerReply::NotDone { why },
            };
        }
        let mut words = match self.project_of(&conv.id) {
            Some(id) => format!("This conversation works for project {id}, always."),
            None => "This conversation works for no project.".into(),
        };
        if self.state.is_child(&conv.id) {
            return said(words);
        }
        words.push_str(" What is about another one goes to the conversation you keep for it: `consult` with that `project` and no `to`. ");
        words.push_str(&self.projects_known());
        for view in self.projects_of(&conv.id) {
            let _ = write!(words, "\n{}", view.words());
        }
        said(words)
    }

    // ---- before a turn --------------------------------------------------

    /// Whether the next turn of a conversation may start: at once with no
    /// project, else once its guide was looked at. Asks for the look.
    pub(crate) fn guide_ready(&mut self, conv: &ConversationId, work: &Work) -> bool {
        let Some(project) = work
            .project
            .as_ref()
            .filter(|_| self.config.projects.is_some())
        else {
            self.looks.starts.remove(conv);
            return true;
        };
        let mut since: Vec<String> = work.back.iter().chain(&work.left).cloned().collect();
        since.extend(self.guide_had(conv));
        since.sort();
        since.dedup();
        if let Some(start) = self.looks.starts.get(conv).filter(|s| s.since == since) {
            let bound = if start.result.is_some() {
                LOOK_FRESH_MS
            } else {
                LOOK_MAX_MS
            };
            if start.at.plus(bound) > self.now {
                return start.result.is_some();
            }
            if start.result.is_none() {
                self.look_lost(conv);
                return true;
            }
        }
        let look = self.ask_look(conv, project, since.clone());
        self.looks.starts.insert(
            conv.clone(),
            Start {
                look,
                since,
                at: self.now,
                result: None,
            },
        );
        false
    }

    /// The revision of the guide that a conversation's session has read.
    fn guide_had(&self, conv: &ConversationId) -> Option<String> {
        let session = self.state.conversations.get(conv)?.session.as_ref()?;
        self.state.sessions.get(session)?.guide.clone()
    }

    fn look_lost(&mut self, conv: &ConversationId) {
        if let Some(s) = self.looks.starts.get_mut(conv) {
            s.at = self.now;
            s.result = Some(Look::unverified(NO_ANSWER));
        }
    }

    fn ask_look(&mut self, conv: &ConversationId, project: &str, since: Vec<String>) -> u64 {
        self.looks.seq += 1;
        let look = self.looks.seq;
        self.effect(Effect::Look {
            conversation: conv.clone(),
            look,
            project: project.to_string(),
            since,
        });
        look
    }

    /// The project of a turn that starts now, and what the harness is given
    /// of it.
    pub(crate) fn project_for_turn(
        &mut self,
        sid: &SessionId,
        conv: &ConversationId,
        work: &Work,
    ) -> (Option<Box<TurnProject>>, Option<Box<ProjectContext>>) {
        let start = self.looks.starts.remove(conv);
        let Some(project) = &work.project else {
            return (None, None);
        };
        let look = match start.and_then(|s| s.result) {
            Some(look) => look,
            None if self.config.projects.is_none() => {
                Look::unverified("no project registry is configured here")
            }
            None => Look::unverified(NO_ANSWER),
        };
        let session = self.state.sessions.get(sid);
        let had = session.and_then(|s| s.guide.clone());
        let lost = session.is_some_and(|s| s.lost);
        let guide = look.guide;
        let mut status = vec![stands(guide.as_ref(), look.unverified.as_deref())];
        let (mut whole, mut same) = (false, false);
        let mut began: Vec<Began> = Vec::new();
        if let Some(g) = &guide {
            status.extend(g.gaps.iter().map(|gap| format!("Gap: {gap}.")));
            match had.as_ref().map(|had| (had, g.changed.get(had))) {
                None => whole = true,
                Some((_, Some(files))) if files.is_empty() => {
                    same = true;
                    status.push("It has not changed since it was given to you.".into());
                }
                Some((had, Some(files))) => {
                    whole = true;
                    status.push(format!(
                        "It changed since it was given to you at {had} ({}): it is given again.",
                        named(files)
                    ));
                }
                Some((had, None)) => {
                    whole = true;
                    status.push(format!(
                        "What you were given at {had} cannot be compared: it is given again."
                    ));
                }
            }
            for left in &work.left {
                let files = g.changed.get(left).cloned();
                if files.as_ref().is_none_or(|f| !f.is_empty())
                    && !began.iter().any(|b| &b.revision == left)
                {
                    began.push(Began {
                        revision: left.clone(),
                        files,
                    });
                }
            }
            status.extend(began.iter().map(|b| format!("{}.", went_on(b))));
            for at in &work.back {
                match g.changed.get(at) {
                    Some(files) if files.is_empty() => {}
                    Some(files) => status.push(format!(
                        "NOT CURRENT: work that comes back to you here was done at revision {at}, and the guide changed since ({}). Judge whether that affects it, and ask again if it does.",
                        named(files)
                    )),
                    None => status.push(format!(
                        "UNVERIFIED: work that comes back to you here was done at revision {at}, which cannot be compared with the guide now."
                    )),
                }
            }
        }
        let status = status.join("\n");
        let revision = guide.as_ref().map(|g| g.revision.clone());
        let brief = short(project, guide.as_ref(), look.unverified.as_deref(), &status);
        (
            Some(Box::new(TurnProject {
                id: project.clone(),
                revision: revision.clone(),
                unverified: look.unverified,
                given: whole || same,
                compacted: false,
                subagents: None,
                at_return: None,
                lost,
                began,
            })),
            Some(Box::new(ProjectContext {
                id: project.clone(),
                revision,
                status,
                guide: guide.filter(|_| whole).map(|g| g.text),
                brief,
            })),
        )
    }

    /// The harness compacted: what the session was given of its project is a
    /// summary now, so it is given whole again.
    pub(crate) fn project_compacted(&mut self, sid: &SessionId) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned()
            && s.guide.take().is_some()
        {
            self.put_session(s);
        }
        if let Some(mut t) = self.live_turn(sid)
            && let Some(p) = t.project.as_mut()
            && !p.compacted
        {
            p.compacted = true;
            self.put_turn(t);
        }
    }

    /// The harness compacted and waits for what it lost: its project is
    /// looked at now, and then all of it is given.
    pub(crate) fn on_restore_request(&mut self, sid: &SessionId, request: RequestId) {
        let Some(s) = self.state.sessions.get(sid) else {
            return;
        };
        let (conv, owed) = (s.conversation.clone(), s.compacted.is_some());
        let project = self
            .project_of(&conv)
            .filter(|_| owed && self.config.projects.is_some());
        let Some(project) = project else {
            return self.restore(sid, request, None);
        };
        let live = self.live_turn(sid).and_then(|t| t.project);
        let (had, began) = live.map_or((None, Vec::new()), |p| (p.revision, p.began));
        let look = self.ask_look(&conv, &project, had.clone().into_iter().collect());
        self.looks.again.insert(
            sid.clone(),
            Again {
                look,
                at: self.now,
                request,
                project,
                had,
                began,
            },
        );
    }

    fn restore_looked(&mut self, sid: &SessionId, look: &Look) {
        if let Some(a) = self.looks.again.remove(sid) {
            let project = Box::new(restored(&a, look));
            self.restore(sid, a.request, Some(project));
        }
    }

    pub(crate) fn project_given(&mut self, sid: &SessionId, turn: &TurnId, subagents: bool) {
        if let Some(mut t) = self.state.turns.get(turn).cloned()
            && &t.session == sid
            && let Some(p) = t.project.as_mut()
        {
            p.subagents = Some(subagents);
            self.put_turn(t);
        }
    }

    // ---- at the return --------------------------------------------------

    /// Takes an event of a session's worker, or keeps it while the guide its
    /// result was worked with is looked at. What follows it waits behind it,
    /// in order. `None`: kept.
    pub(crate) fn hold_for_look(
        &mut self,
        sid: &SessionId,
        event: AdapterEvent,
    ) -> Option<AdapterEvent> {
        if let Some(held) = self.looks.held.get_mut(sid) {
            held.events.push(event);
            return None;
        }
        if self.config.projects.is_none() {
            return Some(event);
        }
        self.held_by(sid, event)
    }

    fn held_by(&mut self, sid: &SessionId, event: AdapterEvent) -> Option<AdapterEvent> {
        let due = |turn: &TurnId, result: &TurnResult| {
            matches!(result, TurnResult::Completed { .. })
                .then(|| self.state.turns.get(turn))
                .flatten()
                .filter(|t| t.is_live() && &t.session == sid)
                .filter(|t| {
                    t.project
                        .as_ref()
                        .is_some_and(|p| p.revision.is_some() && p.at_return.is_none())
                })
                .cloned()
        };
        let turn = match &event {
            AdapterEvent::Outcome { turn, result, .. } => due(turn, result),
            AdapterEvent::Opened { recovered, .. } => recovered
                .iter()
                .find_map(|r| due(&r.turn, r.outcome.as_ref()?)),
            AdapterEvent::ContinuationRequest { .. } => {
                let session = self.state.sessions.get(sid);
                let Some(conv) = session.map(|s| s.conversation.clone()) else {
                    return Some(event);
                };
                let work = self.work(&conv, &[]);
                if self.guide_ready(&conv, &work) {
                    return Some(event);
                }
                let start = self.looks.starts.get(&conv);
                let Some(look) = start.map(|s| s.look) else {
                    return Some(event);
                };
                self.looks.held.insert(
                    sid.clone(),
                    Held {
                        look,
                        at: self.now,
                        turn: None,
                        events: vec![event],
                    },
                );
                return None;
            }
            _ => None,
        };
        let Some(turn) = turn else {
            return Some(event);
        };
        let Some(p) = turn.project.as_ref() else {
            return Some(event);
        };
        let (project, since) = (p.id.clone(), p.revision.clone().into_iter().collect());
        let look = self.ask_look(&turn.conversation, &project, since);
        self.looks.held.insert(
            sid.clone(),
            Held {
                look,
                at: self.now,
                turn: Some(turn.id),
                events: vec![event],
            },
        );
        None
    }

    /// The answer to an [`Effect::Look`].
    ///
    /// # Errors
    /// The store's.
    pub fn looked(&mut self, now: Timestamp, look: u64, result: &Look) -> Result<(), CoreError> {
        self.run(now, |core| {
            if let Some(start) = core
                .looks
                .starts
                .values_mut()
                .find(|s| s.look == look && s.result.is_none())
            {
                start.at = now;
                start.result = Some(result.clone());
            }
            let held = core.looks.held.iter().find(|(_, h)| h.look == look);
            if let Some(sid) = held.map(|(sid, _)| sid.clone()) {
                core.take_held(&sid, result);
            }
            let again = core.looks.again.iter().find(|(_, a)| a.look == look);
            if let Some(sid) = again.map(|(sid, _)| sid.clone()) {
                core.restore_looked(&sid, result);
            }
            Ok(())
        })
    }

    /// What waited for a look goes on with this one: the event it was asked
    /// for is taken as it is, whatever the look brought, and only what came
    /// after it may wait for a look of its own. So each event waits once.
    fn take_held(&mut self, sid: &SessionId, look: &Look) {
        let mut events = self.compared_held(sid, look).into_iter();
        if let Some(first) = events.next() {
            self.adapter_event(sid, first);
        }
        for event in events {
            if let Some(event) = self.hold_for_look(sid, event) {
                self.adapter_event(sid, event);
            }
        }
    }

    /// Nothing waits for a look any more here: a stop, a deadline or the end
    /// of the worker comes first. All that was held goes on at once, and none
    /// of it is held again.
    pub(crate) fn release_held(&mut self, sid: &SessionId, why: &str) {
        for event in self.compared_held(sid, &Look::unverified(why)) {
            self.adapter_event(sid, event);
        }
    }

    /// A session's worker ended: its results that waited go on, a request to
    /// continue has nobody left to answer (the goal is resumed by its own
    /// way), and a look a start waited for is asked again for the next one.
    pub(crate) fn looks_end(&mut self, sid: &SessionId) {
        self.looks.again.remove(sid);
        if let Some(held) = self.looks.held.get_mut(sid) {
            held.events
                .retain(|e| !matches!(e, AdapterEvent::ContinuationRequest { .. }));
        }
        self.release_held(sid, "its worker ended before the guide was looked at");
        if let Some(s) = self.state.sessions.get(sid) {
            let conv = s.conversation.clone();
            self.looks.starts.remove(&conv);
        }
    }

    /// The events a session holds, taken off it, with the turn whose result
    /// waited marked by this look.
    fn compared_held(&mut self, sid: &SessionId, look: &Look) -> Vec<AdapterEvent> {
        let Some(held) = self.looks.held.remove(sid) else {
            return Vec::new();
        };
        if let Some(mut t) = held
            .turn
            .as_ref()
            .and_then(|t| self.state.turns.get(t))
            .cloned()
            && let Some(p) = t.project.as_mut()
        {
            p.at_return = Some(compared(p, look));
            self.put_turn(t);
        }
        held.events
    }

    /// A look that never answered holds nothing for ever.
    pub(crate) fn looks_tick(&mut self) {
        let now = self.now;
        let late: Vec<SessionId> = self
            .looks
            .held
            .iter()
            .filter(|(_, h)| h.at.plus(LOOK_MAX_MS) <= now)
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in late {
            let conv = self
                .state
                .sessions
                .get(&sid)
                .map(|s| s.conversation.clone());
            if let Some(conv) = conv {
                self.look_lost(&conv);
            }
            self.take_held(&sid, &Look::unverified(NO_ANSWER));
        }
        let late = self.looks.again.iter();
        let late = late.filter(|(_, a)| a.at.plus(LOOK_MAX_MS) <= now);
        for sid in late.map(|(sid, _)| sid.clone()).collect::<Vec<_>>() {
            self.restore_looked(&sid, &Look::unverified(NO_ANSWER));
        }
    }

    /// A turn ended: the session has the guide it was given, if the harness
    /// read it and did not compact since.
    pub(crate) fn project_read(&mut self, turn: &Turn, result: &TurnResult) {
        // Only what the harness is known to have read: it finished the turn,
        // or took one of its messages.
        let taken = |a: &crate::model::Attempt| a.state == AttemptState::Incorporated;
        let completed = matches!(result, TurnResult::Completed { .. });
        let read = completed || self.attempts_of(&turn.id).iter().any(taken);
        let Some(p) = turn.project.as_ref().filter(|_| read) else {
            return;
        };
        let Some(mut s) = self.state.sessions.get(&turn.session).cloned() else {
            return;
        };
        // Its answer said it.
        s.lost &= !completed;
        if p.given && !p.compacted {
            s.guide.clone_from(&p.revision);
            let mut record = self.project_record(&turn.conversation);
            if record.revision.is_none() && p.revision.is_some() {
                record.revision.clone_from(&p.revision);
                self.put_project(record);
            }
        }
        self.put_session(s);
    }

    /// What this turn's result says of its project: written with the result.
    pub(crate) fn project_says(&self, turn: &Turn) -> Option<String> {
        if let Some(project) = &turn.unguided {
            return Some(format!(
                "[Project {project}: no project guide was applied. The message was private, so it was answered here and not in that project's conversation; this is no ruling of the project.]"
            ));
        }
        let Some(p) = &turn.project else {
            return self
                .unnamed(turn)
                .then(|| "[No project was named: this answer had no project's guide.]".into());
        };
        let at = p
            .revision
            .as_ref()
            .map_or_else(String::new, |r| format!(", guide at revision {r}"));
        let state = match (&p.at_return, &p.unverified) {
            (Some(ProjectState::Current), _) => "current at its return".to_string(),
            (Some(ProjectState::Changed { revision, files }), _) => format!(
                "NOT CURRENT: the guide changed to revision {revision} ({})",
                named(files)
            ),
            (Some(ProjectState::Unverified { reason }), _) => {
                format!("UNVERIFIED at its return: {reason}")
            }
            (None, Some(why)) => format!("UNVERIFIED: {why}"),
            (None, None) => "UNVERIFIED: it was not looked at again at its return".into(),
        };
        let mut began = String::new();
        for b in &p.began {
            let _ = write!(began, " {}.", went_on(b));
        }
        let compacted = if p.compacted {
            " Its context was compacted while it worked."
        } else {
            ""
        };
        let subagents = match p.subagents {
            Some(true) => "",
            Some(false) => " This harness did not give the guide to its own subagents.",
            None => " Whether its own subagents were given the guide is not known.",
        };
        let lost = if p.lost {
            " The earlier history of this conversation is gone: it began again with the guide and nothing of what was said before."
        } else {
            ""
        };
        let unnamed = if self.unnamed(turn) {
            " No project was named in the request: this is the one this conversation works for."
        } else {
            ""
        };
        Some(format!(
            "[Project {}{at}: {state}.{began}{compacted}{lost}{subagents}{unnamed}]",
            p.id
        ))
    }

    /// Whether an arbiter was asked without naming a project, which its
    /// answer says, also where the arbiter has one of its own.
    fn unnamed(&self, turn: &Turn) -> bool {
        let rules = self.state.conversations.get(&turn.conversation);
        let rules = rules.is_some_and(|c| c.arbiter);
        let arbiter = |o: &Original| {
            rules && (is_request(o) || matches!(o.author, Author::Session { .. }))
                || matches!(o.author, Author::Session { arbiter: true, .. })
                || self
                    .requested(o)
                    .and_then(|c| self.state.consultations.get(&c))
                    .is_some_and(|c| c.scope == ConsultScope::Arbiter)
        };
        self.config.projects.is_some()
            && turn
                .originals
                .iter()
                .filter_map(|o| self.state.originals.get(o))
                .any(|o| o.project.is_none() && arbiter(o))
    }
}

impl From<Unknown> for ControllerReply {
    fn from(u: Unknown) -> Self {
        Self::UnknownProject {
            known: u.known,
            why: u.why,
        }
    }
}

const NO_ANSWER: &str = "its source did not answer in time";

fn compared(p: &TurnProject, look: &Look) -> ProjectState {
    let unverified = |reason: &str| ProjectState::Unverified {
        reason: reason.to_string(),
    };
    if let Some(why) = &look.unverified {
        return unverified(why);
    }
    if !p.given {
        return unverified("this turn was not given that guide");
    }
    let files = look
        .guide
        .as_ref()
        .zip(p.revision.as_ref())
        .and_then(|(g, had)| Some((g, g.changed.get(had)?)));
    match files {
        None => {
            unverified("the revision it worked at cannot be compared whole with the one there now")
        }
        Some((_, files)) if files.is_empty() => ProjectState::Current,
        Some((g, files)) => ProjectState::Changed {
            revision: g.revision.clone(),
            files: files.clone(),
        },
    }
}

/// How a guide stands, in the words its reader is given.
fn stands(guide: Option<&Guide>, unverified: Option<&str>) -> String {
    match (guide, unverified) {
        (Some(g), None) => format!(
            "Guide at revision {}, which its origin has now.",
            g.revision
        ),
        (Some(g), Some(why)) => format!(
            "UNVERIFIED: guide at revision {}, the last one here; whether it is current is not known: {why}.",
            g.revision
        ),
        (None, why) => format!(
            "UNVERIFIED: no guide could be read: {}. Say so in your result; nothing here says that work on it is aligned.",
            why.unwrap_or("its source said nothing")
        ),
    }
}

/// The guide's short form, as it stands.
fn short(project: &str, guide: Option<&Guide>, unverified: Option<&str>, status: &str) -> String {
    match (guide, unverified) {
        (Some(g), None) => g.brief.clone(),
        (Some(g), Some(why)) => format!("UNVERIFIED: {why}.\n{}", g.brief),
        (None, _) => format!("Project {project}. {status}"),
    }
}

/// The project as a harness that compacted is given it again: whole, at its
/// revision now, with what changed since the turn that goes on began.
fn restored(a: &Again, look: &Look) -> ProjectContext {
    let (guide, unverified) = (look.guide.as_ref(), look.unverified.as_deref());
    let mut status = stands(guide, unverified);
    let moved = guide.zip(a.had.as_ref());
    if let Some((g, had)) = moved.filter(|(g, had)| &g.revision != *had) {
        let what = match g.changed.get(had) {
            Some(files) if files.is_empty() => None,
            Some(files) => Some(named(files)),
            None => Some("what changed cannot be told".into()),
        };
        if let Some(what) = what {
            let _ = write!(
                status,
                "\nThis turn was given it at {had}, and it moved since ({what}). What was done before now was done at {had}."
            );
        }
    }
    for b in &a.began {
        let _ = write!(status, "\n{}.", went_on(b));
    }
    ProjectContext {
        id: a.project.clone(),
        revision: guide.map(|g| g.revision.clone()),
        brief: short(&a.project, guide, unverified, &status),
        status,
        guide: guide.map(|g| g.text.clone()),
    }
}

/// What is said of work that goes on after its guide changed.
fn went_on(began: &Began) -> String {
    let since = match &began.files {
        Some(files) => format!("the guide changed since ({})", named(files)),
        None => "that cannot be compared with this one".into(),
    };
    format!(
        "NOT CURRENT when this turn began: the work it goes on with left at revision {}, and {since}",
        began.revision
    )
}

/// Changed files, in words.
fn named(files: &[String]) -> String {
    let shown = files
        .iter()
        .take(FILES_SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    match files.len().saturating_sub(FILES_SHOWN) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A turn that was not given a guide is never current with it.
    #[test]
    fn a_guide_the_turn_was_not_given_is_never_current() {
        let look = Look {
            guide: Some(crate::project::Guide {
                revision: "a1".into(),
                changed: [("a1".to_string(), Vec::new())].into(),
                ..Default::default()
            }),
            unverified: None,
        };
        let turn = |given| TurnProject {
            id: "alpha".into(),
            revision: Some("a1".into()),
            unverified: None,
            given,
            compacted: false,
            subagents: None,
            at_return: None,
            lost: false,
            began: Vec::new(),
        };
        assert_eq!(compared(&turn(true), &look), ProjectState::Current);
        let not = compared(&turn(false), &look);
        assert!(matches!(not, ProjectState::Unverified { .. }), "{not:?}");
    }
}
