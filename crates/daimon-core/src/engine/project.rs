//! The project travels with the work (#1914): which project a turn is for,
//! the guide it is given, and how that guide stands when its result returns.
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
use super::{Core, Effect};
use crate::contract::{AdapterEvent, ControllerReply, ProjectContext, Request};
use crate::error::CoreError;
use crate::ids::{ConversationId, RequestId, SessionId, Timestamp, TurnId};
use crate::model::{
    AttemptState, Author, Began, ConsultScope, Conversation, Original, ProjectMark, ProjectState,
    Session, Turn, TurnProject, TurnResult,
};
use crate::project::{Guide, Look, Unknown, resolve};

/// The longest the core waits for a look.
pub const LOOK_MAX_MS: u64 = 60_000;
/// A look a turn did not take at once is asked again after this.
const LOOK_FRESH_MS: u64 = 30_000;
/// Projects whose guide a session is remembered to have.
const GIVEN_MAX: usize = 8;
/// Changed files named one by one.
const FILES_SHOWN: usize = 20;

/// The looks asked for and what waits for them (not stored).
#[derive(Debug, Clone, Default)]
pub(crate) struct Looks {
    seq: u64,
    starts: BTreeMap<(ConversationId, String), Start>,
    held: BTreeMap<SessionId, Held>,
    again: BTreeMap<(SessionId, RequestId), Again>,
}

/// The look a harness that compacted waits for (1.19).
#[derive(Debug, Clone)]
struct Again {
    look: u64,
    at: Timestamp,
    /// It is for a subagent, which is given its project alone.
    subagent: bool,
    project: String,
    had: Option<String>,
    /// Earlier revisions the work it goes on with left at.
    began: Vec<Began>,
}

/// What a turn is worked for.
#[derive(Debug, Clone, Default)]
pub(crate) struct Work {
    /// The project of the requests it answers. What comes back to it never
    /// changes that.
    pub project: Option<String>,
    /// The work that comes back to it: what each was done for, at its revision.
    pub back: Vec<ProjectMark>,
    /// The revisions its own requests left at.
    pub left: Vec<String>,
}

impl Work {
    /// Work for this project, or for none, with nothing that comes back.
    pub(crate) fn of(project: Option<String>) -> Self {
        Self {
            project,
            ..Self::default()
        }
    }

    /// The projects it is told of: its own first, then those of what comes
    /// back.
    fn projects(&self) -> Vec<&str> {
        let mut all: Vec<&str> = Vec::new();
        let back = self.back.iter().map(|m| m.id.as_str());
        for id in self.project.as_deref().into_iter().chain(back) {
            if !all.contains(&id) {
                all.push(id);
            }
        }
        all
    }

    /// The revisions of a project that are compared with its guide now.
    fn since(&self, project: &str) -> Vec<String> {
        let own = self.project.as_deref() == Some(project);
        let back = self.back.iter().filter(|m| m.id == project);
        let left = self.left.iter().filter(|_| own).cloned();
        back.filter_map(|m| m.revision.clone())
            .chain(left)
            .collect()
    }
}

/// The look of a conversation's next turn at one project.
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

    /// What the work that asked was for, of an original that comes back to it.
    /// `None`: it is no such original.
    pub(crate) fn asked_for(&self, o: &Original) -> Option<&Option<ProjectMark>> {
        let id = o.consultation.as_ref().filter(|_| !is_request(o))?;
        Some(&self.state.consultations.get(id)?.asked_for)
    }

    /// Whether what comes back was asked at the revision this turn has. Else
    /// it gets a turn of its own, which says what changed since.
    pub(crate) fn left_at_revision_of(&self, o: &Original, turn: &Turn) -> bool {
        let left = self
            .asked_for(o)
            .and_then(|p| p.as_ref()?.revision.as_ref());
        let has = turn.project.as_ref();
        left.is_none_or(|left| {
            has.is_some_and(|p| {
                p.revision.as_ref() == Some(left) || p.began.iter().any(|b| &b.revision == left)
            })
        })
    }

    /// The project of a conversation's work now, at the revision that work
    /// began at: what a request that leaves now is asked for.
    pub(crate) fn work_of(&self, conversation: &ConversationId) -> Option<ProjectMark> {
        let conv = self.state.conversations.get(conversation)?;
        let live = conv.session.as_ref().and_then(|s| self.live_turn(s));
        if let Some(p) = live.and_then(|t| t.project) {
            let began = p.began.into_iter().next().map(|b| b.revision);
            return Some(ProjectMark {
                id: p.id,
                revision: began.or(p.revision),
            });
        }
        let id = conv.project.clone()?;
        let revision = self.revision_had(conv, &id);
        Some(ProjectMark { id, revision })
    }

    /// The revision of a project's guide that a conversation's session has.
    pub(crate) fn revision_had(&self, conv: &Conversation, project: &str) -> Option<String> {
        let session = self.state.sessions.get(conv.session.as_ref()?)?;
        let had = session.projects.iter().find(|p| p.id == project)?;
        had.revision.clone()
    }

    /// The project an original is worked for: what comes back, for that of
    /// the work that asked; a request, for its own, else its conversation's.
    pub(crate) fn project_of(&self, o: &Original) -> Option<String> {
        if let Some(asked) = self.asked_for(o) {
            return asked.as_ref().map(|p| p.id.clone());
        }
        o.project.as_ref().map(|p| p.id.clone()).or_else(|| {
            self.state
                .conversations
                .get(&o.conversation)?
                .project
                .clone()
        })
    }

    /// The `project` call: what this conversation works for.
    pub(crate) fn project_op(
        &mut self,
        conv: &Conversation,
        set: Option<&str>,
        clear: bool,
    ) -> ControllerReply {
        let mut current = conv.project.clone();
        if let Some(name) = set {
            match self.project_named(name) {
                Ok(id) => current = Some(id),
                Err(unknown) => return unknown.into(),
            }
        } else if clear {
            current = None;
        }
        if current != conv.project {
            let mut c = conv.clone();
            c.project.clone_from(&current);
            self.put_conversation(c);
        }
        let known = match self.config.projects.as_ref().map(|p| p.known()) {
            None => "No project registry is configured here.".to_string(),
            Some(Err(why)) => format!("The project registry cannot be read: {why}."),
            Some(Ok(all)) if all.is_empty() => "The project registry is empty.".to_string(),
            Some(Ok(all)) => {
                let one = |p: &crate::project::KnownProject| match p.aliases.as_slice() {
                    [] => p.id.clone(),
                    names => format!("{} ({})", p.id, names.join(", ")),
                };
                format!(
                    "Known projects: {}.",
                    all.iter().map(one).collect::<Vec<_>>().join("; ")
                )
            }
        };
        let now = match &current {
            Some(id) => format!(
                "This conversation works for project {id}; its guide is given from the next turn on."
            ),
            None => "This conversation has no current project.".into(),
        };
        ControllerReply::Ok {
            goal: None,
            consultation: None,
            topic: None,
            note: Some(format!("{now} {known}")),
        }
    }

    // ---- before a turn --------------------------------------------------

    /// Whether the next turn of a conversation may start: at once with no
    /// project, else once the guides it is told of were looked at. Asks for
    /// the looks.
    pub(crate) fn guide_ready(&mut self, conv: &ConversationId, work: &Work) -> bool {
        let projects = work.projects();
        self.looks
            .starts
            .retain(|(of, id), _| of != conv || projects.contains(&id.as_str()));
        if self.config.projects.is_none() {
            return true;
        }
        let mut ready = true;
        for project in projects {
            ready &= self.looked_at(conv, project, work.since(project));
        }
        ready
    }

    fn looked_at(&mut self, conv: &ConversationId, project: &str, mut since: Vec<String>) -> bool {
        let of = self.state.conversations.get(conv);
        since.extend(of.and_then(|c| self.revision_had(c, project)));
        since.sort();
        since.dedup();
        let key = (conv.clone(), project.to_string());
        if let Some(start) = self.looks.starts.get(&key).filter(|s| s.since == since) {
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
            key,
            Start {
                look,
                since,
                at: self.now,
                result: None,
            },
        );
        false
    }

    fn look_lost(&mut self, conv: &ConversationId) {
        let now = self.now;
        let of = self.looks.starts.iter_mut();
        for (_, s) in of.filter(|((c, _), _)| c == conv) {
            s.at = now;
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
    /// of it. Both have as their own the project fixed in [`Work::project`],
    /// or none. What the work that comes back was done for is told apart, in
    /// words, and never becomes the turn's.
    pub(crate) fn project_for_turn(
        &mut self,
        sid: &SessionId,
        conv: &ConversationId,
        work: &Work,
    ) -> (Option<Box<TurnProject>>, Option<Box<ProjectContext>>) {
        let mut own = None;
        let mut given: Option<Box<ProjectContext>> = None;
        for project in work.projects() {
            let works = work.project.as_deref() == Some(project);
            let (of, context) = self.guide_for(sid, conv, project, works, work);
            if works {
                own = Some(Box::new(of));
            }
            match given.as_mut() {
                None => given = Some(Box::new(context)),
                Some(first) => {
                    let told = context
                        .status
                        .replace('\n', &format!("\nProject {project}: "));
                    let _ = write!(first.status, "\nProject {project}: {told}");
                }
            }
        }
        (own, given)
    }

    /// One project of a turn. The guide itself goes only to a turn that
    /// `works` for it.
    fn guide_for(
        &mut self,
        sid: &SessionId,
        conv: &ConversationId,
        project: &str,
        works: bool,
        work: &Work,
    ) -> (TurnProject, ProjectContext) {
        let key = (conv.clone(), project.to_string());
        let look = match self.looks.starts.remove(&key) {
            Some(Start {
                result: Some(look), ..
            }) => look,
            _ if self.config.projects.is_none() => {
                Look::unverified("no project registry is configured here")
            }
            _ => Look::unverified(NO_ANSWER),
        };
        let had = self
            .state
            .sessions
            .get(sid)
            .and_then(|s| s.projects.iter().find(|p| p.id == project))
            .and_then(|p| p.revision.clone());
        let guide = look.guide;
        let mut status = vec![stands(guide.as_ref(), look.unverified.as_deref())];
        let (mut whole, mut same) = (false, false);
        let mut began: Vec<Began> = Vec::new();
        if let Some(g) = &guide {
            status.extend(g.gaps.iter().map(|gap| format!("Gap: {gap}.")));
            match had.as_ref().map(|had| (had, g.changed.get(had))) {
                Some((_, Some(files))) if files.is_empty() => {
                    same = true;
                    status.push("It has not changed since it was given to you.".into());
                }
                Some((had, files)) if works => {
                    whole = true;
                    status.push(match files {
                        Some(files) => format!(
                            "It changed since it was given to you at {had} ({}): it is given again.",
                            named(files)
                        ),
                        None => format!("What you were given at {had} cannot be compared: it is given again."),
                    });
                }
                None if works => whole = true,
                _ => status.push(
                    "The guide is not repeated here: this turn does not work for it (the `project` tool sets that).".into(),
                ),
            }
            for left in work.left.iter().filter(|_| works) {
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
            let back = work.back.iter().filter(|m| m.id == project);
            for m in back.filter_map(|m| m.revision.as_ref()) {
                match g.changed.get(m) {
                    Some(files) if files.is_empty() => {}
                    Some(files) => status.push(format!(
                        "NOT CURRENT: work that comes back to you here was done at revision {m}, and the guide changed since ({}). Judge whether that affects it, and ask again if it does.",
                        named(files)
                    )),
                    None => status.push(format!(
                        "UNVERIFIED: work that comes back to you here was done at revision {m}, which cannot be compared with the guide now."
                    )),
                }
            }
        }
        let status = status.join("\n");
        let revision = guide.as_ref().map(|g| g.revision.clone());
        let brief = short(project, guide.as_ref(), look.unverified.as_deref(), &status);
        let gaps = gaps(guide.as_ref(), look.unverified.as_deref());
        (
            TurnProject {
                id: project.to_string(),
                revision: revision.clone(),
                unverified: look.unverified,
                given: whole || same,
                compacted: false,
                subagents: None,
                at_return: None,
                began,
            },
            ProjectContext {
                id: project.to_string(),
                revision,
                status,
                guide: guide.filter(|_| whole).map(|g| g.text),
                brief: works.then_some(brief),
                gaps,
            },
        )
    }

    /// The harness compacted: what the session was given of its projects is a
    /// summary now, so the next turn gives it whole again.
    pub(crate) fn projects_compacted(&mut self, sid: &SessionId) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned()
            && !s.projects.is_empty()
        {
            s.projects.clear();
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

    /// The harness compacted and waits for what it lost: the project of the
    /// work is looked at now, and then all of it is given.
    pub(crate) fn on_restore_request(&mut self, sid: &SessionId, request: RequestId) {
        let Some(s) = self.state.sessions.get(sid) else {
            return;
        };
        let (conv, owed) = (s.conversation.clone(), s.compacted.is_some());
        let (project, had, began) = if let Some(t) = self.live_turn(sid) {
            t.project.map_or((None, None, Vec::new()), |p| {
                (Some(p.id), p.revision, p.began)
            })
        } else {
            let of = self.state.conversations.get(&conv);
            (of.and_then(|c| c.project.clone()), None, Vec::new())
        };
        let Some(project) = project.filter(|_| owed && self.config.projects.is_some()) else {
            return self.restore(sid, request, None);
        };
        let look = self.ask_look(&conv, &project, had.clone().into_iter().collect());
        self.looks.again.insert(
            (sid.clone(), request),
            Again {
                look,
                at: self.now,
                subagent: false,
                project,
                had,
                began,
            },
        );
    }

    /// A subagent compacted: the project it was started for is looked at now,
    /// whatever its parent works for meanwhile.
    pub(crate) fn on_subagent_request(
        &mut self,
        sid: &SessionId,
        request: RequestId,
        project: String,
    ) {
        let Some(s) = self.state.sessions.get(sid) else {
            return;
        };
        let conv = s.conversation.clone();
        let look = self.ask_look(&conv, &project, Vec::new());
        self.looks.again.insert(
            (sid.clone(), request),
            Again {
                look,
                at: self.now,
                subagent: true,
                project,
                had: None,
                began: Vec::new(),
            },
        );
    }

    /// The project as a harness that compacted is given it: its revision now,
    /// what changed since the turn began, and the guide, which it lost.
    fn restored_project(a: &Again, look: &Look) -> ProjectContext {
        let (guide, unverified) = (look.guide.as_ref(), look.unverified.as_deref());
        let mut status = stands(guide, unverified);
        if let Some((g, had)) = guide
            .zip(a.had.as_ref())
            .filter(|(g, had)| &g.revision != *had)
        {
            let what = g.changed.get(had).filter(|f| !f.is_empty()).map_or_else(
                || "what changed cannot be told".to_string(),
                |files| named(files),
            );
            let _ = write!(
                status,
                "\nThis turn was given it at {had}, and it moved since ({what}). What was done before now was done at {had}."
            );
        }
        for b in &a.began {
            let _ = write!(status, "\n{}.", went_on(b));
        }
        for gap in guide.into_iter().flat_map(|g| &g.gaps) {
            let _ = write!(status, "\nGap: {gap}.");
        }
        ProjectContext {
            id: a.project.clone(),
            revision: guide.map(|g| g.revision.clone()),
            brief: Some(short(&a.project, guide, unverified, &status)),
            status,
            guide: guide.map(|g| g.text.clone()),
            gaps: gaps(guide, unverified),
        }
    }

    fn restore_looked(&mut self, key: &(SessionId, RequestId), look: &Look) {
        let Some(a) = self.looks.again.remove(key) else {
            return;
        };
        let (sid, request) = key;
        let mut project = Box::new(Self::restored_project(&a, look));
        if a.subagent {
            project.guide = None;
            self.send(
                sid,
                Request::Restore {
                    request: request.clone(),
                    continuity: None,
                    project: Some(project),
                },
            );
        } else {
            self.restore(sid, request.clone(), Some(project));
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
                let project = self
                    .state
                    .conversations
                    .get(&conv)
                    .and_then(|c| c.project.clone());
                if self.guide_ready(&conv, &Work::of(project.clone())) {
                    return Some(event);
                }
                let start = project.and_then(|p| self.looks.starts.get(&(conv, p)));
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
            if let Some(key) = again.map(|(key, _)| key.clone()) {
                core.restore_looked(&key, result);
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
        self.looks.again.retain(|(of, _), _| of != sid);
        if let Some(held) = self.looks.held.get_mut(sid) {
            held.events
                .retain(|e| !matches!(e, AdapterEvent::ContinuationRequest { .. }));
        }
        self.release_held(sid, "its worker ended before the guide was looked at");
        if let Some(s) = self.state.sessions.get(sid) {
            let conv = s.conversation.clone();
            self.looks.starts.retain(|(of, _), _| *of != conv);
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
        for key in late.map(|(key, _)| key.clone()).collect::<Vec<_>>() {
            self.restore_looked(&key, &Look::unverified(NO_ANSWER));
        }
    }

    /// A turn ended: the session has the guide it was given, if the harness
    /// read it and did not compact since.
    pub(crate) fn project_read(&mut self, turn: &Turn, result: &TurnResult) {
        let Some(p) = turn.project.as_ref().filter(|p| p.given && !p.compacted) else {
            return;
        };
        // Only what the harness is known to have read: it finished the turn,
        // or took one of its messages.
        let taken = |a: &crate::model::Attempt| a.state == AttemptState::Incorporated;
        if !matches!(result, TurnResult::Completed { .. })
            && !self.attempts_of(&turn.id).iter().any(taken)
        {
            return;
        }
        let Some(mut s) = self.state.sessions.get(&turn.session).cloned() else {
            return;
        };
        Self::has_guide(
            &mut s,
            ProjectMark {
                id: p.id.clone(),
                revision: p.revision.clone(),
            },
        );
        self.put_session(s);
    }

    /// The session has this guide, at this revision.
    pub(crate) fn has_guide(s: &mut Session, p: ProjectMark) {
        s.projects.retain(|m| m.id != p.id);
        s.projects.push(p);
        let over = s.projects.len().saturating_sub(GIVEN_MAX);
        s.projects.drain(..over);
    }

    /// What this turn's result says of its project: written with the result.
    pub(crate) fn project_says(&self, turn: &Turn) -> Option<String> {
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
        let unnamed = if self.unnamed(turn) {
            " No project was named in the request: this is the one this conversation works for."
        } else {
            ""
        };
        Some(format!(
            "[Project {}{at}: {state}.{began}{compacted}{subagents}{unnamed}]",
            p.id
        ))
    }

    /// Whether an arbiter was asked without naming a project, which its
    /// answer says, also where the arbiter has one of its own.
    fn unnamed(&self, turn: &Turn) -> bool {
        let arbiter = |o: &Original| {
            matches!(o.author, Author::Session { arbiter: true, .. })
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

/// What of a project could not be read, for a receipt.
fn gaps(guide: Option<&Guide>, unverified: Option<&str>) -> Vec<String> {
    let of = unverified.map(|why| format!("the project's guide is UNVERIFIED: {why}"));
    let told = guide.into_iter().flat_map(|g| g.gaps.iter().cloned());
    of.into_iter().chain(told).collect()
}

/// The guide's short form, as it stands.
fn short(project: &str, guide: Option<&Guide>, unverified: Option<&str>, status: &str) -> String {
    match (guide, unverified) {
        (Some(g), None) => g.brief.clone(),
        (Some(g), Some(why)) => format!("UNVERIFIED: {why}.\n{}", g.brief),
        (None, _) => format!("Project {project}. {status}"),
    }
}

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
            began: Vec::new(),
        };
        assert_eq!(compared(&turn(true), &look), ProjectState::Current);
        let not = compared(&turn(false), &look);
        assert!(matches!(not, ProjectState::Unverified { .. }), "{not:?}");
    }
}
