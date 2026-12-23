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

use super::{Core, Effect};
use crate::contract::{AdapterEvent, ControllerReply, ProjectContext};
use crate::error::CoreError;
use crate::ids::{ConsultationId, ConversationId, SessionId, Timestamp, TurnId};
use crate::model::{
    Author, ConsultScope, ConsultationState, Conversation, ObligationState, Original, Phase,
    ProjectMark, ProjectState, Reassess, ResultPart, Turn, TurnFile, TurnProject, TurnResult,
    TurnState,
};
use crate::project::{Look, Unknown, resolve};

/// The longest the core waits for a look.
pub const LOOK_MAX_MS: u64 = 60_000;
/// A look a turn did not take at once is asked again after this.
const LOOK_FRESH_MS: u64 = 30_000;
/// How many times one result is given back to be reassessed.
pub const REASSESS_MAX: u32 = 2;
/// Projects whose guide a session is remembered to have.
const GIVEN_MAX: usize = 8;
/// Changed files named one by one.
const FILES_SHOWN: usize = 20;

/// The looks asked for and what waits for them (not stored).
#[derive(Debug, Clone, Default)]
pub(crate) struct Looks {
    seq: u64,
    starts: BTreeMap<ConversationId, Start>,
    held: BTreeMap<SessionId, Held>,
}

/// The look of a conversation's next turn.
#[derive(Debug, Clone)]
struct Start {
    look: u64,
    project: String,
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

    /// The project an original is worked for: its own, else its
    /// conversation's.
    pub(crate) fn project_of(&self, o: &Original) -> Option<String> {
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
    /// project, else once its guide was looked at. Asks for the look.
    pub(crate) fn guide_ready(
        &mut self,
        conv: &ConversationId,
        project: Option<&str>,
        marks: &[ProjectMark],
    ) -> bool {
        let Some(project) = project else {
            self.looks.starts.remove(conv);
            return true;
        };
        if self.config.projects.is_none() {
            return true;
        }
        let mut since: Vec<String> = marks.iter().filter_map(|m| m.revision.clone()).collect();
        let session = self
            .state
            .conversations
            .get(conv)
            .and_then(|c| c.session.as_ref())
            .and_then(|s| self.state.sessions.get(s));
        since.extend(session.and_then(|s| {
            s.projects
                .iter()
                .find(|p| p.id == project)?
                .revision
                .clone()
        }));
        since.sort();
        since.dedup();
        if let Some(start) = self
            .looks
            .starts
            .get(conv)
            .filter(|s| s.project == project && s.since == since)
        {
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
                project: project.to_string(),
                since,
                at: self.now,
                result: None,
            },
        );
        false
    }

    fn look_lost(&mut self, conv: &ConversationId) {
        let now = self.now;
        if let Some(s) = self.looks.starts.get_mut(conv) {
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
    /// of it. `repeated`: somebody else's work comes back or is asked about
    /// it; the guide itself goes only to a session that works for it.
    pub(crate) fn project_for_turn(
        &mut self,
        sid: &SessionId,
        conv: &ConversationId,
        project: Option<&str>,
        works: bool,
        marks: &[ProjectMark],
    ) -> (Option<Box<TurnProject>>, Option<Box<ProjectContext>>) {
        let Some(project) = project else {
            return (None, None);
        };
        let look = match self.looks.starts.remove(conv) {
            Some(Start {
                project: of,
                result: Some(look),
                ..
            }) if of == project => look,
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
        let mut status = Vec::new();
        match (&guide, &look.unverified) {
            (Some(g), None) => status.push(format!(
                "Guide at revision {}, which its origin has now.",
                g.revision
            )),
            (Some(g), Some(why)) => status.push(format!(
                "UNVERIFIED: guide at revision {}, the last one here; whether it is current is not known: {why}.",
                g.revision
            )),
            (None, why) => status.push(format!(
                "UNVERIFIED: no guide could be read: {}. Say so in your result; nothing here says that work on it is aligned.",
                why.as_deref().unwrap_or("its source said nothing")
            )),
        }
        let mut whole = false;
        if let Some(g) = &guide {
            status.extend(g.gaps.iter().map(|gap| format!("Gap: {gap}.")));
            match had.as_ref().map(|had| (had, g.changed.get(had))) {
                Some((_, Some(files))) if files.is_empty() => {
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
                    "The guide is not repeated here: this conversation does not work for it (the `project` tool sets that).".into(),
                ),
            }
            for m in marks.iter().filter_map(|m| m.revision.as_ref()) {
                match g.changed.get(m) {
                    Some(files) if files.is_empty() => {}
                    Some(files) => status.push(format!(
                        "NOT CURRENT: work that comes back to you here was done at revision {m}, and the guide changed since ({}). Reassess only what that affects before you use it.",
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
        let brief = match &guide {
            Some(g) => match &look.unverified {
                None => g.brief.clone(),
                Some(why) => format!("UNVERIFIED: {why}.\n{}", g.brief),
            },
            None => format!("Project {project}. {status}"),
        };
        (
            Some(Box::new(TurnProject {
                id: project.to_string(),
                revision: revision.clone(),
                unverified: look.unverified,
                given: guide.is_some() && (whole || had.is_some()),
                compacted: false,
                subagents: None,
                at_return: None,
            })),
            Some(Box::new(ProjectContext {
                id: project.to_string(),
                revision,
                status,
                guide: guide.filter(|_| whole).map(|g| g.text),
                brief,
            })),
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

    pub(crate) fn project_given(&mut self, sid: &SessionId, turn: &TurnId, subagents: bool) {
        if let Some(mut t) = self.state.turns.get(turn).cloned()
            && &t.session == sid
            && let Some(p) = t.project.as_mut()
        {
            p.subagents = Some(subagents);
            self.put_turn(t);
        }
    }

    /// The revision another entry worked a consultation at, told with its
    /// return.
    ///
    /// # Errors
    /// The store's.
    pub fn consultation_worked_at(
        &mut self,
        now: Timestamp,
        consultation: &ConsultationId,
        worked: &ProjectMark,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            if let Some(mut c) = core.state.consultations.get(consultation).cloned()
                && c.state == ConsultationState::Open
                && c.project.as_ref().is_some_and(|p| p.id == worked.id)
            {
                c.project = Some(worked.clone());
                core.put_consultation(c);
            }
            Ok(())
        })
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
                if self.guide_ready(&conv, project.as_deref(), &[]) {
                    return Some(event);
                }
                let Some(look) = self.looks.starts.get(&conv).map(|s| s.look) else {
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
            Ok(())
        })
    }

    /// What waited for a look goes on with this one: the result it was asked
    /// for first, then what came after it.
    fn take_held(&mut self, sid: &SessionId, look: &Look) {
        let Some(held) = self.looks.held.remove(sid) else {
            return;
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
        for event in held.events {
            if let Some(event) = self.hold_for_look(sid, event) {
                self.adapter_event(sid, event);
            }
        }
    }

    /// Nothing waits for a look any more here: a stop, a deadline or the end
    /// of the worker comes first. What was held goes on, unverified.
    pub(crate) fn release_held(&mut self, sid: &SessionId, why: &str) {
        // Each of the held events may be a result that would be held again.
        while self.looks.held.contains_key(sid) {
            self.take_held(sid, &Look::unverified(why));
        }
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
    }

    /// A turn ended: the session has the guide it was given, unless the
    /// harness refused the turn before reading it or compacted since.
    pub(crate) fn project_read(&mut self, turn: &Turn, result: &TurnResult) {
        let Some(p) = turn.project.as_ref().filter(|p| p.given && !p.compacted) else {
            return;
        };
        if matches!(result, TurnResult::RefusedBeforeWork { .. }) {
            return;
        }
        let Some(mut s) = self.state.sessions.get(&turn.session).cloned() else {
            return;
        };
        s.projects.retain(|m| m.id != p.id);
        s.projects.push(ProjectMark {
            id: p.id.clone(),
            revision: p.revision.clone(),
        });
        let over = s.projects.len().saturating_sub(GIVEN_MAX);
        s.projects.drain(..over);
        self.put_session(s);
    }

    /// What this turn's result says of its project: written with the result.
    pub(crate) fn project_says(&self, turn: &Turn) -> Option<String> {
        let Some(p) = &turn.project else {
            return self.no_project(turn);
        };
        let at = p
            .revision
            .as_ref()
            .map_or_else(String::new, |r| format!(", guide at revision {r}"));
        let state = match (&p.at_return, &p.unverified) {
            (Some(ProjectState::Current), _) => "current at its return".to_string(),
            (Some(ProjectState::Changed { revision, files }), _) => format!(
                "NOT CURRENT: the guide changed to revision {revision} ({}) and this result was not reassessed at it",
                named(files)
            ),
            (Some(ProjectState::Unverified { reason }), _) => {
                format!("UNVERIFIED at its return: {reason}")
            }
            (None, Some(why)) => format!("UNVERIFIED: {why}"),
            (None, None) => "UNVERIFIED: it was not looked at again at its return".into(),
        };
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
        Some(format!(
            "[Project {}{at}: {state}.{compacted}{subagents}]",
            p.id
        ))
    }

    /// An arbiter asked without a project says so: it had no project's guide.
    fn no_project(&self, turn: &Turn) -> Option<String> {
        self.config.projects.as_ref()?;
        let arbiter = |o: &Original| {
            matches!(o.author, Author::Session { arbiter: true, .. })
                || self
                    .requested(o)
                    .and_then(|c| self.state.consultations.get(&c))
                    .is_some_and(|c| c.scope == ConsultScope::Arbiter)
        };
        turn.originals
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .any(arbiter)
            .then(|| "[No project was named: this answer had no project's guide.]".into())
    }

    /// Whether this turn's project is not known to be current, which a
    /// person is told as well.
    pub(crate) fn project_warns(turn: &Turn) -> bool {
        turn.project
            .as_ref()
            .is_some_and(|p| p.at_return != Some(ProjectState::Current))
    }

    /// The guide changed while the turn worked, or a request's turn lost it
    /// to a compaction: its result goes back once to be reassessed, and is
    /// not delivered. False: it is delivered as it is, marked.
    pub(crate) fn reassess(&mut self, turn: &Turn) -> bool {
        let Some(p) = &turn.project else { return false };
        let originals: Vec<Original> = turn
            .originals
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .filter(|o| matches!(o.phase, Phase::Submitting | Phase::Accepted))
            .cloned()
            .collect();
        let rounds = originals
            .iter()
            .filter_map(|o| o.reassess.as_ref())
            .map(|r| r.rounds)
            .max()
            .unwrap_or(0);
        let asked = |o: &Original| matches!(o.author, Author::Session { .. }) || self.is_asked(o);
        let why = match &p.at_return {
            Some(ProjectState::Changed { revision, files }) => format!(
                "the guide of project {} changed while you worked, to revision {revision} ({}). Reassess only what that change affects",
                p.id,
                named(files)
            ),
            // Once: a turn that compacts each time would never end.
            _ if p.compacted
                && p.revision.is_some()
                && rounds == 0
                && originals.iter().any(asked) =>
            {
                format!(
                    "your harness compacted your context while you worked, so you finished from a summary. The guide of project {} is given whole again: check your result against it",
                    p.id
                )
            }
            _ => return false,
        };
        let stopped = self
            .state
            .conversations
            .get(&turn.conversation)
            .is_none_or(|c| c.stop.is_some());
        let waits = |o: &Original| {
            matches!(
                o.obligation.as_ref().map(|ob| &ob.state),
                Some(ObligationState::AwaitingConsultation { .. })
            )
        };
        if originals.is_empty()
            || stopped
            || turn.interrupt_requested.is_some()
            || rounds >= REASSESS_MAX
            || originals.iter().any(waits)
        {
            return false;
        }
        for mut o in originals {
            let reports = self.take_reports(&mut o, &turn.id);
            o.reassess = Some(Box::new(Reassess {
                turn: turn.id.clone(),
                rounds: rounds + 1,
                why: why.clone(),
                reports,
            }));
            let id = o.id.clone();
            self.put_original(o);
            self.force_phase(&id, Phase::Queued);
        }
        true
    }

    /// What the harness reads after the inputs of a turn that reassesses.
    pub(crate) fn reassess_note(o: &Original) -> Option<String> {
        let r = o.reassess.as_ref()?;
        Some(format!(
            "\n[core: you already worked on this and your result is held, not delivered (what you wrote to a person while you worked may have been read): {}. Do not repeat the rest. Then write the whole result again, corrected or confirmed, and say which.]",
            r.why
        ))
    }

    /// The result kept for the originals of a turn that was to reassess it
    /// and was cut.
    pub(crate) fn held_result(
        &self,
        turn: &Turn,
    ) -> Option<(Turn, Vec<ResultPart>, Vec<TurnFile>)> {
        let first = turn
            .originals
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .find_map(|o| o.reassess.as_ref())?;
        let kept = self.state.turns.get(&first.turn)?;
        let TurnState::Finished {
            result: TurnResult::Completed { parts, files },
            ..
        } = &kept.state
        else {
            return None;
        };
        Some((kept.clone(), parts.clone(), files.clone()))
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
    let files = look
        .guide
        .as_ref()
        .zip(p.revision.as_ref())
        .and_then(|(g, had)| Some((g, g.changed.get(had)?)));
    match files {
        None => unverified("the revision it worked at cannot be compared with the one there now"),
        Some((_, files)) if files.is_empty() => ProjectState::Current,
        Some((g, files)) => ProjectState::Changed {
            revision: g.revision.clone(),
            files: files.clone(),
        },
    }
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
