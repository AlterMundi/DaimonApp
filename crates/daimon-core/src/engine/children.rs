//! A conversation of its own for each project (#1784).
//!
//! A conversation has one project or none, for its whole life. A request that
//! names another one is worked where that project's history is: in the
//! conversation the one that was asked keeps for it, opened at the first use.
//! It is a session of the same being, with the same standing text, workspace
//! and harness, that is never addressed itself and answers in its parent's
//! name.
//!
//! What binds the parent binds its projects' conversations with it: a Stop, a
//! hold, a handover, the loop brake's count and the number of turns at once.
//! They read its Stop, its workspace and whether it is an arbiter from it.
//! Their work is never done by the parent: where they cannot serve, it waits.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::Serialize;

use super::Core;
use super::commission::is_request;
use super::crossing::Ending;
use super::queue::admission;
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConversationId, HarnessName, OriginalId, SessionId, Timestamp};
use crate::model::{
    AttemptState, Author, Consultation, Conversation, ConversationProject, GoalStatus,
    InterruptReason, Original, Phase, RefusalReason, Report, ReportState, Session, SessionState,
    Turn, TurnResult, TurnState, Visibility, WantedProject,
};

/// One project's conversation, as it stands.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectView {
    /// The project.
    pub project: String,
    /// The conversation that is asked.
    pub parent: ConversationId,
    /// The project's own.
    pub conversation: ConversationId,
    /// The revision of the first guide it was given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Its session, if it has one, and how it stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// See `session`.
    pub session_state: &'static str,
    /// The harness's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_session: Option<String>,
    /// Its harness is up.
    pub resident: bool,
    /// How often in a row its session did not open, in this process.
    pub failed_opens: u32,
    /// How many sessions it had, this one among them.
    pub sessions: usize,
    /// Where their harnesses keep their histories, as far as they said.
    #[serde(skip)]
    pub transcripts: Vec<String>,
    /// Stopped with its parent.
    pub stopped: bool,
    /// Set aside for an earlier release.
    pub aside: bool,
    /// A turn of it runs.
    pub running: bool,
    /// Requests that wait for a turn.
    pub queued: usize,
    /// Why they wait, where it is not only their turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for: Option<String>,
    /// What is not finished there, in words.
    pub open: Vec<String>,
    /// It is to go on in another session, and what of its harness holds that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_waits: Option<String>,
}

impl ProjectView {
    /// The same in one line, for the session that is asked.
    #[must_use]
    pub fn words(&self) -> String {
        let mut out = format!("- {}: ", self.project);
        out.push_str(match (self.aside, self.stopped, self.running) {
            (true, ..) => "set aside for an earlier release",
            (_, true, _) => "stopped",
            (_, _, true) => "working",
            _ if self.queued > 0 => "waiting",
            _ => "at rest",
        });
        if let Some(why) = &self.waits_for {
            let _ = write!(out, " ({why})");
        }
        if !self.open.is_empty() {
            let _ = write!(out, "; open: {}", self.open.join("; "));
        }
        if let Some(why) = &self.change_waits {
            let _ = write!(out, "; its new session waits for this to end: {why}");
        }
        out
    }
}

/// The project an owner's settings give a conversation, and how it stands.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectStands {
    /// What it works for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// What the settings say, where that is another: it changes once nothing
    /// of `open` is left.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted: Option<WantedProject>,
    /// What holds the change.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<String>,
}

/// The id of a project's conversation.
fn child_id(parent: &ConversationId, project: &str) -> ConversationId {
    ConversationId::new(format!("{parent}#{project}"))
}

/// What the first prompt of a project's conversation begins with.
fn opening(parent: &ConversationId, project: &str) -> String {
    format!(
        "You are the same being as in conversation {parent}, in the conversation it keeps for project {project} alone. What is asked there about this project comes to you, and your answer goes to whoever asked in its name. Nobody writes to this conversation directly.\n\
         - The project's own criterion, named by its guide, rules. Where it has none, say so in the answer and judge by the general questions of your role.\n\
         - Each answer says what you judged (commit or tree), the verdict in its first line, its conditions, what you read this time and what you did not.\n\
         - You may register workers and use the harness's own subagents: give each the guide, its revision and the question, check what they bring, and sign the answer yourself.\n\
         - Goals and topics belong to the main conversation."
    )
}

/// What a session that follows one whose history is gone is told: the
/// harness lost it, and the core has its own record.
fn lost(previous: &Session) -> String {
    let native = previous.native_session.as_deref().unwrap_or("unknown");
    format!(
        "The session of this conversation before now is gone: {} no longer has native session {native}. You begin with the project's guide and with nothing of what was read or done there, so do not rely on it: read again what you need, and say so where it matters. What was asked and answered here is still read with the `history` tool of the daimon server.",
        previous.harness
    )
}

impl Core {
    /// The conversation an address means outside: a project's own is its
    /// parent's.
    #[must_use]
    pub fn address_of(&self, id: &ConversationId) -> ConversationId {
        let parent = self.state.projects.get(id).and_then(|p| p.parent.clone());
        parent.unwrap_or_else(|| id.clone())
    }

    /// The conversations a conversation keeps for projects, in id order.
    pub(crate) fn children_of(&self, id: &ConversationId) -> Vec<ConversationId> {
        let of = |p: &&ConversationProject| p.parent.as_ref() == Some(id);
        let all = self.state.projects.values().filter(of);
        all.map(|p| p.conversation.clone()).collect()
    }

    /// A conversation and those it keeps for projects.
    pub(crate) fn family(&self, id: &ConversationId) -> Vec<ConversationId> {
        let mut all = vec![id.clone()];
        all.extend(self.children_of(id));
        all
    }

    /// Something of a conversation or of its projects' may still run.
    pub(crate) fn family_runs(&self, id: &ConversationId) -> bool {
        self.family(id).iter().any(|c| self.may_run(c))
    }

    /// The conversation that works a request to `to` about this project:
    /// itself where it is of that project or none is named, else the one it
    /// keeps for it. Whom this core does not serve is asked as it is.
    pub(crate) fn route(&self, to: &ConversationId, project: Option<&str>) -> ConversationId {
        match project.filter(|_| self.state.conversations.contains_key(to)) {
            Some(project) if self.project_of(to).as_deref() != Some(project) => {
                child_id(&self.address_of(to), project)
            }
            _ => to.clone(),
        }
    }

    /// The same, opened now if this is its first request. Its session opens
    /// with its parent's harness, once that one has one ([`Self::changes`]).
    pub(crate) fn worked_at(
        &mut self,
        to: &ConversationId,
        project: Option<&str>,
    ) -> ConversationId {
        let id = self.route(to, project);
        if let (false, Some(project), Some(parent)) = (
            self.state.conversations.contains_key(&id),
            project,
            self.state.conversations.get(&self.address_of(to)).cloned(),
        ) {
            self.put_project(ConversationProject {
                conversation: id.clone(),
                project: Some(project.into()),
                parent: Some(parent.id.clone()),
                revision: None,
                since: self.now,
                wanted: None,
                aside: None,
                cut: Vec::new(),
                renew: None,
            });
            self.put_conversation(Conversation {
                id: id.clone(),
                harness: None,
                session: None,
                revision: 0,
                automatic: crate::model::Automatic::default(),
                untold_pause: None,
                kept_texts: Vec::new(),
                untold_cuts: Vec::new(),
                told_closed: false,
                // The parent's are its own.
                stop: None,
                workspace: String::new(),
                arbiter: false,
                ..parent
            });
        }
        id
    }

    /// Opens a native session of a project's conversation: it begins with
    /// what it is and where the one before is, or that it is gone.
    fn open_child(&mut self, conv: Conversation, harness: HarnessName, gone: bool) {
        let record = self.project_record(&conv.id);
        let (Some(parent), Some(project)) = (record.parent, record.project) else {
            return;
        };
        let mut seed = opening(&parent, &project);
        let before = conv.session.as_ref();
        if let Some(before) = before.and_then(|s| self.state.sessions.get(s)) {
            seed.push_str("\n\n");
            seed.push_str(&if gone {
                lost(before)
            } else {
                super::control::archived_seed(before)
            });
        }
        let sid = self.open_session(conv, harness, Some(seed), None);
        if gone && let Some(mut s) = self.state.sessions.get(&sid).cloned() {
            s.lost = true;
            self.put_session(s);
        }
    }

    /// The history of a session is gone, says its harness, and all that ran
    /// of it has ended. A project's conversation begins again by itself: the
    /// next answer and its parent's person are told. False: it is no such
    /// one, or the one before was gone too and this one never worked, so
    /// another would not open either.
    pub(crate) fn history_gone(&mut self, sid: &SessionId) -> bool {
        let Some(s) = self.state.sessions.get(sid).cloned() else {
            return false;
        };
        let Some(conv) = self.state.conversations.get(&s.conversation).cloned() else {
            return false;
        };
        let worked = |t: &Turn| {
            let TurnState::Finished { result, .. } = &t.state else {
                return false;
            };
            &t.session == sid && matches!(result, TurnResult::Completed { .. })
        };
        if !self.state.is_child(&conv.id)
            || conv.session.as_ref() != Some(sid)
            || self.left.contains(sid)
            || s.lost && !self.state.turns.values().any(worked)
        {
            return false;
        }
        // Nothing can say any more what became of a turn that was lost.
        if let Some(t) = self.live_turn(sid) {
            self.finish(&t.id, TurnResult::Uncertain);
        }
        self.close_attempts(sid);
        let id = conv.id.clone();
        self.notice_home(
            &id,
            Vec::new(),
            format!(
                "The history of this conversation is gone: {} no longer has it. It begins again by itself, with the project's guide, and its next answer says so.",
                s.harness
            ),
        );
        let conv = self.state.conversations.get(&id).cloned().unwrap_or(conv);
        self.open_child(conv, s.harness, true);
        self.offer_retained(&id, |r| r != RefusalReason::Quota);
        true
    }

    // ---- turns of a family ----------------------------------------------

    /// Whether a conversation may start a turn: one kept for a project counts
    /// its parent's turns and its siblings' with its own, and an account that
    /// is out for one is out for all.
    pub(crate) fn may_start(&self, conv: &Conversation) -> bool {
        let parent = self.address_of(&conv.id);
        parent == conv.id
            || self.crowded(&parent).is_none() && self.quota_until(&parent, conv).is_none()
    }

    /// The turns that run, where they are as many as may.
    fn crowded(&self, parent: &ConversationId) -> Option<usize> {
        let of = |t: &&Turn| self.address_of(&t.conversation) == *parent;
        let live = self.live_turns().filter(of).count();
        (live >= self.config.project_conversations.max(1)).then_some(live)
    }

    /// Until when the account they share is out, as the last refusal of any
    /// of them said, unless one of them was served since.
    fn quota_until(&self, parent: &ConversationId, conv: &Conversation) -> Option<Timestamp> {
        let family: BTreeSet<ConversationId> = self.family(parent).into_iter().collect();
        let same = |id: &ConversationId| {
            let c = self.state.conversations.get(id);
            c.is_some_and(|c| c.harness == conv.harness)
        };
        let ended = |t: &Turn| match &t.state {
            TurnState::Finished { result, at } => {
                Some((*at, matches!(result, TurnResult::RefusedBeforeWork { .. })))
            }
            _ => None,
        };
        let refused = |o: &Original| {
            let turns = o.attempts.iter().filter_map(|a| {
                let turn = &self.state.attempts.get(a)?.turn;
                ended(self.state.turns.get(turn)?)
            });
            turns.map(|(at, _)| at).max()
        };
        let retained = self.state.idx.retained.iter();
        let out = retained
            .filter_map(|id| self.state.originals.get(id))
            .filter(|o| family.contains(&o.conversation) && same(&o.conversation))
            .filter_map(|o| match o.phase {
                Phase::RetainedUnsent {
                    retry_at,
                    reason: RefusalReason::Quota,
                } if retry_at > self.now => Some((refused(o)?, retry_at)),
                _ => None,
            })
            .max()?;
        let served = self
            .state
            .turns
            .values()
            .filter(|t| family.contains(&t.conversation) && same(&t.conversation))
            .filter_map(ended)
            .any(|(at, refused)| !refused && at > out.0);
        (!served).then_some(out.1)
    }

    /// The order conversations are served in: whoever is asked first, then
    /// the projects by how long their oldest request waits.
    pub(crate) fn served_in_order(&self) -> Vec<ConversationId> {
        let (mut all, mut projects) = (Vec::new(), Vec::new());
        for id in self.state.conversations.keys() {
            if self.state.is_child(id) {
                let first = self.queued_of(id).map(admission).min();
                projects.push((first.is_none(), first, id.clone()));
            } else {
                all.push(id.clone());
            }
        }
        projects.sort();
        all.extend(projects.into_iter().map(|(_, _, id)| id));
        all
    }

    // ---- its session ----------------------------------------------------

    /// Whether a conversation is to go on in another session: a project's
    /// own that was asked to, or whose parent is on another harness; any
    /// other whose project changed in the settings, with nothing open.
    pub(crate) fn changes(&self, conv: &Conversation) -> bool {
        let Some(record) = self.state.projects.get(&conv.id) else {
            return false;
        };
        match &record.parent {
            Some(parent) => {
                let harness = |c: &Conversation| c.harness.clone();
                let asked = self.state.conversations.get(parent).and_then(harness);
                // Its first one opens for what waits there, not for a request
                // that was declined unread.
                let idle = conv.session.is_none() && self.queued_of(&conv.id).next().is_none();
                asked.is_some() && !idle && (record.renew.is_some() || asked != conv.harness)
            }
            None => record.wanted.is_some() && self.holds_change(record).is_empty(),
        }
    }

    /// What holds a change of project, in words.
    fn holds_change(&self, record: &ConversationProject) -> Vec<String> {
        let mut open = self.open_words(&record.conversation);
        let wanted = record.wanted.as_ref().and_then(|w| w.project.as_deref());
        open.extend(wanted.map_or_else(Vec::new, |p| self.open_apart(&record.conversation, p)));
        open
    }

    /// What is open in the conversation it keeps apart for a project, which
    /// would be its own if it got that project.
    fn open_apart(&self, conversation: &ConversationId, project: &str) -> Vec<String> {
        let id = child_id(conversation, project);
        if !self.state.is_child(&id) {
            return Vec::new();
        }
        let words = self.open_words(&id).into_iter();
        words.map(|w| format!("project {project}: {w}")).collect()
    }

    /// The sessions of a conversation that worked for another project than the
    /// one it has now, each with that project. What a turn worked for is kept
    /// with it; a session none of whose turns had a project (all of those
    /// before a conversation was first given one) is of no other project, and
    /// goes with the conversation whatever it is given.
    pub(crate) fn of_other_projects(
        &self,
        conversation: &ConversationId,
    ) -> BTreeMap<&SessionId, &str> {
        let now = self.project_of(conversation);
        let turns = self.state.turns.values();
        turns
            .filter(|t| &t.conversation == conversation)
            .filter_map(|t| Some((&t.session, t.project.as_ref()?.id.as_str())))
            .filter(|(_, project)| now.as_deref() != Some(*project))
            .collect()
    }

    /// Where the first session of its project now is told to look for what
    /// was before: the last one that is not another project's.
    fn seed_of_project(&self, conversation: &ConversationId) -> Option<String> {
        let others = self.of_other_projects(conversation);
        let worked = |s: &&Session| self.state.turns.values().any(|t| t.session == s.id);
        let sessions = self.state.sessions.values();
        let last = sessions
            .filter(|s| &s.conversation == conversation && !others.contains_key(&s.id))
            .filter(worked)
            .max_by_key(|s| s.revision);
        match last {
            Some(last) => Some(super::control::archived_seed(last)),
            None if others.is_empty() => None,
            None => Some("The earlier sessions of this conversation worked for another project: this one does not continue them.".into()),
        }
    }

    /// Changes the session of a conversation that is to ([`Self::changes`]),
    /// at rest and with its worker seen to end. True: it is still to end.
    pub(crate) fn change_first(&mut self, conv: &Conversation) -> bool {
        if !self.changes(conv)
            || self.may_run(&conv.id)
            || !self.handover_holds(&conv.id).is_empty()
        {
            return false;
        }
        if let Some(sid) = &conv.session
            && let Some(link) = self.links.get(sid)
        {
            // What its harness still runs would be lost, and what nobody
            // knows of it too: the session goes on until it runs nothing. One
            // that did not open was given nothing.
            if link.opened {
                if self.background_of(&conv.id, sid).is_some() {
                    return false;
                }
                if !self.may_end(sid, Ending::Change) {
                    // Nothing more is given to it while it may still answer.
                    let link = self.links.get(sid);
                    let asked = link.and_then(|l| l.change_rest.as_ref());
                    return asked.is_some_and(|r| r.said.is_none());
                }
            }
            self.end_worker(sid);
            return true;
        }
        let mut record = self.project_record(&conv.id);
        if let Some(parent) = &record.parent {
            let asked = self.state.conversations.get(parent);
            let Some(harness) = asked.and_then(|c| c.harness.clone()) else {
                return false;
            };
            record.renew = None;
            self.put_project(record);
            self.open_child(conv.clone(), harness, false);
        } else {
            let Some(wanted) = record.wanted.take() else {
                return false;
            };
            self.project_changes(conv, record, wanted.project);
        }
        // What the session before refused is offered to this one; a quota is
        // the account's.
        self.offer_retained(&conv.id, |r| r != RefusalReason::Quota);
        false
    }

    /// The project of an ordinary conversation is another from now on, and so
    /// is its session: no history has two.
    fn project_changes(
        &mut self,
        conv: &Conversation,
        mut record: ConversationProject,
        project: Option<String>,
    ) {
        let now = match &project {
            Some(id) => format!("its project is {id} now"),
            None => "it has no project now".into(),
        };
        (record.project, record.revision, record.since) = (project, None, self.now);
        self.put_project(record);
        let (Some(previous), Some(harness)) = (conv.session.clone(), conv.harness.clone()) else {
            return;
        };
        let reason = format!("{now}, as its owner's settings say");
        let seed = self.seed_of_project(&conv.id);
        let sid = self.open_session(conv.clone(), harness, seed, None);
        self.notice_home(
            &conv.id,
            Vec::new(),
            format!(
                "Session renewed: this conversation continues in a new native session, for {reason}; the previous one is archived read-only."
            ),
        );
        self.emit(EventKind::SessionRenewed {
            conversation: conv.id.clone(),
            previous,
            session: sid,
            by: Author::Core,
            reason,
            bound: None,
        });
    }

    /// Whether the worker of a session that ended is not to be started
    /// again: its conversation opens another session, or has no work.
    pub(crate) fn stays_down(&self, conversation: &ConversationId) -> bool {
        let conv = self.state.conversations.get(conversation);
        conv.is_some_and(|c| self.rests(c) || self.changes(c) && !self.may_run(conversation))
    }

    /// Whether a project's conversation has nothing to do here: one that is
    /// set aside waits for another release.
    pub(crate) fn rests(&self, conv: &Conversation) -> bool {
        self.state.is_child(&conv.id)
            && (self.is_aside(&conv.id) || self.queued_of(&conv.id).next().is_none())
            && !self.may_run(&conv.id)
    }

    /// Starts the worker of a project's conversation when there is work for
    /// it: one with nothing to do has none.
    pub(crate) fn wake_child(&mut self, conv: &Conversation, session: &Session) {
        let failed = self.failures.get(&session.id);
        let retries = failed.is_some_and(|f| f.retry_at.is_some());
        let serves = match &session.state {
            SessionState::Opening | SessionState::Open => true,
            SessionState::Fenced { reason } => reason.next_worker_opens(),
            SessionState::Archived => false,
        };
        if self.state.is_child(&conv.id)
            && serves
            && !retries
            && (!self.stopped(&conv.id) || self.may_run(&conv.id))
            && !self.links.contains_key(&session.id)
            && !self.rests(conv)
            && self.handover_holds(&conv.id).is_empty()
        {
            self.start_worker(&session.id);
        }
    }

    /// Ends the harness of a project's conversation that had nothing to do,
    /// nor its harness, for [`super::CoreConfig::project_rest_ms`], and whose
    /// adapter says then that it runs nothing ([`Core::may_end`]). The next
    /// request starts it again with the same session.
    pub(crate) fn end_resting(&mut self) {
        let now = self.listened;
        let up: Vec<SessionId> = self.links.keys().cloned().collect();
        for sid in up {
            let conv = self.state.sessions.get(&sid).map(|s| &s.conversation);
            let conv = conv.and_then(|c| self.state.conversations.get(c));
            let rests = conv.is_some_and(|c| self.rests(c));
            let Some(link) = self.links.get_mut(&sid) else {
                continue;
            };
            let works = link.background.as_ref().is_some_and(|b| !b.is_empty());
            if !rests || works || !link.opened || link.restoring.is_some() {
                (link.idle, link.idle_rest) = (None, None);
                continue;
            }
            let since = *link.idle.get_or_insert(now);
            if now.0.saturating_sub(since.0) >= self.config.project_rest_ms
                && self.may_end(&sid, Ending::Idle)
            {
                if let Some(link) = self.links.get_mut(&sid) {
                    (link.idle, link.idle_rest) = (None, None);
                }
                self.end_worker(&sid);
            }
        }
    }

    /// The workers of the projects' conversations are replaced too, each once
    /// it is at rest ([`Core::restart_at_rest`]).
    pub(crate) fn restart_projects(&mut self, parent: &ConversationId) {
        for id in self.children_of(parent) {
            let conv = self.state.conversations.get(&id);
            let Some(sid) = conv.and_then(|c| c.session.clone()) else {
                continue;
            };
            if self.links.get(&sid).is_some_and(|l| l.ending.is_none()) {
                self.restarts.insert(sid);
            }
        }
    }

    /// The parent moves to another directory: the sessions of its projects
    /// still are in this one, and move before their next turn.
    pub(crate) fn projects_move(&mut self, parent: &ConversationId) {
        for id in self.children_of(parent) {
            let here = self.workspace(&id);
            let conv = self.state.conversations.get(&id);
            let session = conv.and_then(|c| self.state.sessions.get(c.session.as_ref()?));
            if let Some(mut s) = session.filter(|s| s.native_session.is_some()).cloned() {
                s.workspace = here;
                self.put_session(s);
            }
        }
        self.restart_projects(parent);
    }

    /// The session of a project's conversation opened where it was: it goes
    /// to where its parent is now.
    pub(crate) fn follow_parent(&self, s: &mut Session) {
        if !self.state.is_child(&s.conversation) {
            return;
        }
        let there = self.workspace(&self.address_of(&s.conversation));
        if s.workspace == there {
            s.workspace = None;
        }
        s.relocating_to = s.workspace.as_ref().and(there);
    }

    /// The way back to a session of its own project from the `project` call.
    pub(crate) fn renew_child(
        &mut self,
        conversation: &ConversationId,
        project: &str,
    ) -> Result<String, String> {
        let at = self.address_of(conversation);
        // One that has a conversation is renewed also when it is no longer on
        // the owner's list.
        let mut id = child_id(&at, project);
        if !self.state.is_child(&id) {
            let named = self.project_named(project).map_err(|u| u.to_string())?;
            id = child_id(&at, &named);
        }
        if !self.state.is_child(&id) {
            return Err(format!(
                "project {project} has no conversation of its own here yet, so there is nothing to renew"
            ));
        }
        let mut record = self.project_record(&id);
        record.renew = Some("asked for".into());
        self.put_project(record);
        Ok(format!(
            "Project {project}: a new native session opens once nothing runs in it; what is open goes on there, and the one before is kept, read-only."
        ))
    }

    // ---- the project an owner's settings give ----------------------------

    /// The owner's settings give a conversation this project, or none. One
    /// that did nothing yet has it from now on. In any other it never changes
    /// under what is open: that is named, once to its person and in
    /// [`Core::project_stands`], and it changes by itself, with a new
    /// session, when nothing is.
    ///
    /// # Errors
    /// No such conversation, or the store's.
    pub fn set_project(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        project: Option<String>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.conversation(conversation)?;
            let mut record = core.project_record(conversation);
            if record.parent.is_some() {
                return Err(CoreError::Rejected(
                    "it is kept for one project, always".into(),
                ));
            }
            if record.project == project {
                if record.wanted.take().is_some() {
                    core.put_project(record);
                }
                return Ok(());
            }
            let state = &core.state;
            let began = (state.originals.values()).any(|o| &o.conversation == conversation)
                || (state.turns.values()).any(|t| &t.conversation == conversation);
            let apart = project.as_deref();
            let apart = apart.map_or_else(Vec::new, |p| core.open_apart(conversation, p));
            if !began && apart.is_empty() {
                (record.project, record.wanted, record.since) = (project, None, core.now);
                core.put_project(record);
                return Ok(());
            }
            let wanted = Some(WantedProject { project });
            if record.wanted == wanted {
                return Ok(());
            }
            record.wanted = wanted;
            let open = core.holds_change(&record);
            core.put_project(record.clone());
            if !open.is_empty() {
                let name = |p: Option<String>| p.map_or("no project".into(), |p| format!("project {p}"));
                let wanted = record.wanted.and_then(|w| w.project);
                core.notice_home(
                    conversation,
                    Vec::new(),
                    format!(
                        "The settings give this conversation {}, and it works for {}. It goes on so until nothing is open here, and then changes by itself, with a new session. Open: {}. Meanwhile, work of another project has its own conversation.",
                        name(wanted),
                        name(record.project),
                        open.join("; ")
                    ),
                );
            }
            Ok(())
        })
    }

    /// The project of a conversation, and what holds a change of it.
    #[must_use]
    pub fn project_stands(&self, conversation: &ConversationId) -> ProjectStands {
        let record = self.project_record(conversation);
        ProjectStands {
            open: match record.wanted {
                Some(_) => match self.holds_change(&record) {
                    open if open.is_empty() => {
                        self.change_waits(conversation).into_iter().collect()
                    }
                    open => open,
                },
                None => Vec::new(),
            },
            project: record.project,
            wanted: record.wanted,
        }
    }

    // ---- what is open ----------------------------------------------------

    /// What of a conversation is not finished.
    fn unfinished(&self, id: &ConversationId) -> (Vec<&Original>, Vec<&Consultation>) {
        let asked: Vec<&Consultation> = self
            .state
            .idx
            .asked
            .iter()
            .filter_map(|c| self.state.consultations.get(c))
            .filter(|c| &c.from == id || &c.to == id)
            .collect();
        let serves = |o: &Original| asked.iter().any(|c| c.request == o.id);
        let owed = |o: &Original| o.commission.as_ref().is_some_and(|m| !m.state.closes());
        // One with no answer is not taken up again by itself.
        let over =
            |o: &Original| o.phase.is_terminal() || matches!(o.phase, Phase::Unanswered { .. });
        let originals = self
            .state
            .originals
            .values()
            .filter(|o| &o.conversation == id)
            .filter(|o| !over(o) || serves(o) || owed(o))
            .collect();
        (originals, asked)
    }

    /// The same in words, with no text of what is private.
    fn open_words(&self, id: &ConversationId) -> Vec<String> {
        let (originals, asked) = self.unfinished(id);
        let mut out = Vec::new();
        if self.live_turn_of(id).is_some() {
            out.push("a turn runs".into());
        } else if self.may_run(id) {
            out.push(self.waits_for(id));
        }
        for o in originals {
            let stands = if o.phase.is_terminal() {
                "answered, not reported as finished"
            } else {
                o.phase.name()
            };
            let what = match (o.consultation.as_ref().filter(|_| is_request(o)), &o.author) {
                (Some(c), _) => {
                    let private = self.state.consultations.get(c);
                    let private = private.is_none_or(|c| c.visibility == Visibility::Private);
                    let of = Self::request_words(o).filter(|_| !private);
                    format!("commission {c}{}", of.unwrap_or_default())
                }
                (None, Author::Session { request, .. }) => format!("commission {request}"),
                _ => format!("message {}", o.id),
            };
            out.push(format!("{what} ({stands})"));
        }
        for c in asked.iter().filter(|c| &c.from == id) {
            let stand = c.stand().as_str();
            out.push(match c.commission.as_ref().and_then(|m| m.label.as_ref()) {
                Some(label) => format!("worker {} «{label}» ({stand})", c.id),
                None if c.wait().is_some() => format!("wait {} ({stand})", c.id),
                None => format!("request {} to {} ({stand})", c.id, self.address_of(&c.to)),
            });
        }
        if let Some(g) = self.state.goals.get(id)
            && g.status != GoalStatus::Complete
        {
            out.push("its goal".into());
        }
        let session = self
            .state
            .conversations
            .get(id)
            .and_then(|c| c.session.as_ref());
        let link = session.and_then(|s| self.links.get(s));
        for task in link
            .and_then(|l| l.background.as_ref())
            .into_iter()
            .flatten()
        {
            out.push(format!("in the background: {task}"));
        }
        out
    }

    fn request_words(o: &Original) -> Option<String> {
        let line = o.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let said = crate::segment::shortened(&line, 80, " [...]");
        (!said.is_empty()).then(|| format!(" «{said}»"))
    }

    /// What is unfinished in the conversations that a conversation keeps for
    /// projects, and not set aside: each one, in words.
    #[must_use]
    pub fn project_work(
        &self,
        conversation: &ConversationId,
    ) -> Vec<(ConversationId, Vec<String>)> {
        let at = self.children_of(conversation).into_iter();
        at.filter(|id| self.project_record(id).aside.is_none())
            .map(|id| (id.clone(), self.open_words(&id)))
            .filter(|(_, open)| !open.is_empty())
            .collect()
    }

    /// All the conversations kept for projects here, as they stand.
    #[must_use]
    pub fn projects(&self) -> Vec<ProjectView> {
        let all = self.state.projects.keys();
        all.filter_map(|id| self.project_view(id)).collect()
    }

    /// The conversations that a conversation keeps for projects.
    #[must_use]
    pub fn projects_of(&self, conversation: &ConversationId) -> Vec<ProjectView> {
        let at = self.children_of(conversation).into_iter();
        at.filter_map(|id| self.project_view(&id)).collect()
    }

    fn project_view(&self, id: &ConversationId) -> Option<ProjectView> {
        let record = self.state.projects.get(id)?;
        let (parent, project) = record.parent.clone().zip(record.project.clone())?;
        let conv = self.state.conversations.get(id)?;
        let session = conv.session.as_ref();
        let session = session.and_then(|s| self.state.sessions.get(s));
        let had = || {
            let all = self.state.sessions.values();
            all.filter(|s| &s.conversation == id)
        };
        let queued = self.queued_of(id).count();
        let waits_for = (queued > 0).then(|| {
            if conv.harness.is_none() {
                return Some("no harness is selected there".into());
            }
            if let Some(n) = self.crowded(&parent) {
                return Some(format!("{n} turns of this being run already"));
            }
            let count = self.count_of(conv);
            if let Some(held) = count.failing.as_ref().or(count.paused.as_ref()) {
                return Some(format!(
                    "a person's message, or the next try by itself: {}",
                    held.reason
                ));
            }
            let until = self.quota_until(&parent, conv)?;
            Some(format!("the account's quota, until {}", until.rfc3339()))
        });
        Some(ProjectView {
            revision: record.revision.clone(),
            session: session.map(|s| s.id.clone()),
            session_state: session.map_or("none", |s| match s.state {
                SessionState::Opening => "opening",
                SessionState::Open => "open",
                SessionState::Fenced { .. } => "fenced",
                SessionState::Archived => "archived",
            }),
            native_session: session.and_then(|s| s.native_session.clone()),
            resident: session.is_some_and(|s| self.links.contains_key(&s.id)),
            failed_opens: session
                .and_then(|s| self.failures.get(&s.id))
                .map_or(0, |f| f.count),
            sessions: had().count(),
            transcripts: had().filter_map(|s| s.transcript.clone()).collect(),
            stopped: self.stopped(id),
            aside: record.aside.is_some(),
            running: self.live_turn_of(id).is_some(),
            queued,
            waits_for: waits_for.flatten(),
            open: self.open_words(id),
            change_waits: self.changes(conv).then(|| self.change_waits(id)).flatten(),
            conversation: id.clone(),
            parent,
            project,
        })
    }

    // ---- the way back to an earlier release ------------------------------

    /// Sets a project's conversation aside, so that an earlier release, which
    /// does not know it, can serve: its turn ends, nothing more starts there,
    /// and whoever asked is told. All of it stays open, and goes on when this
    /// release starts again ([`Core::bring_back`]). Nobody else is stopped. A
    /// turn whose harness has work in the background is not cut, as that work
    /// would be lost with it: it ends by itself.
    ///
    /// # Errors
    /// It is no project's conversation, or the store's.
    pub fn set_aside(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<String, CoreError> {
        self.run(now, |core| {
            let mut record = core.project_record(conversation);
            if record.parent.is_none() {
                return Err(CoreError::Rejected(format!(
                    "{conversation} is not the conversation of a project"
                )));
            }
            if record.aside.is_none() {
                record.aside = Some(core.now);
                let live = core.live_turn_of(conversation);
                let live = live.filter(|t| core.works_behind(conversation, &t.session).is_none());
                // One that was asked to stop before is not cut by this.
                let cut = live.iter().filter(|t| t.interrupt_requested.is_none());
                // What was cut the last time and has not ended yet stays.
                let cut = cut.flat_map(|t| core.attempts_of(&t.id));
                record.cut.extend(cut.map(|a| a.original));
                core.put_project(record);
                let (originals, _) = core.unfinished(conversation);
                let open: Vec<Original> = originals.into_iter().cloned().collect();
                for o in &open {
                    core.tell_set_aside(o);
                }
                core.put_stand_ins(conversation);
                if let Some(t) = live {
                    core.request_interrupt(&t, InterruptReason::Hold);
                }
            }
            let session = core.state.conversations.get(conversation);
            let session = session.and_then(|c| c.session.as_ref());
            let works = session.and_then(|sid| core.works_behind(conversation, sid));
            let ends = match works {
                Some(works) => format!(" It is not cut, and holds the change of release until it ends: {works}."),
                None if core.may_run(conversation) => {
                    " Its turn was asked to end: wait until it has before this entry stops.".into()
                }
                None => String::new(),
            };
            Ok(format!(
                "{conversation} is set aside, with all that is open there; whoever asked was told. It goes on when this release starts again.{ends}"
            ))
        })
    }

    /// What its harness, which is up, runs in the background.
    fn works_behind(&self, id: &ConversationId, sid: &SessionId) -> Option<String> {
        self.links.get(sid)?;
        self.background_of(id, sid)
    }

    fn put_stand_ins(&mut self, id: &ConversationId) {
        let all = self.state.originals.values();
        let of: Vec<Original> = all.filter(|o| &o.conversation == id).cloned().collect();
        for o in &of {
            self.put_stand_in(o);
        }
    }

    pub(crate) fn tell_set_aside(&mut self, o: &Original) {
        let report = Report {
            state: ReportState::Progress,
            text: "Stopped for now: this daimon goes back to an earlier release, which does not serve this project's conversation. The request stays open with all that was done, and goes on by itself when the later release is back. Nothing is needed from you.".into(),
            at: self.now,
            turn: None,
            for_another: false,
            person_paused_at: None,
        };
        self.report_apart(o, report);
    }

    /// This release serves again: what was set aside goes on, and what was
    /// cut for it is given again ([`Self::take_back`]).
    ///
    /// # Errors
    /// The store's.
    pub fn bring_back(&mut self, now: Timestamp) -> Result<(), CoreError> {
        self.run(now, |core| {
            let aside = |p: &&ConversationProject| p.aside.is_some();
            let back: Vec<ConversationProject> = core
                .state
                .projects
                .values()
                .filter(aside)
                .cloned()
                .collect();
            for mut record in back {
                let id = record.conversation.clone();
                record.aside = None;
                core.put_project(record);
                core.put_stand_ins(&id);
            }
            Ok(())
        })
    }

    /// Gives again what setting its conversation aside cut, once its turn is
    /// seen to have stopped. How far one went whose end is not known, nobody
    /// can say: it is not repeated, and stays open for whoever asked.
    pub(crate) fn take_back(&mut self, id: &ConversationId) {
        let record = self.state.projects.get(id);
        let record = record.filter(|p| p.aside.is_none() && !p.cut.is_empty());
        let Some(mut record) = record.cloned() else {
            return;
        };
        let phase = |o: &OriginalId| self.state.originals.get(o).map(|o| &o.phase);
        let runs = |o: &OriginalId| matches!(phase(o), Some(Phase::Submitting | Phase::Accepted));
        let (waits, over): (Vec<_>, Vec<_>) = record.cut.drain(..).partition(runs);
        if over.is_empty() {
            return;
        }
        let again: Vec<_> = over
            .into_iter()
            .filter(|o| matches!(phase(o), Some(Phase::Interrupted)))
            .collect();
        record.cut = waits;
        self.put_project(record);
        for o in again {
            self.force_phase(&o, Phase::Queued);
        }
    }

    /// Whether this request is given again after that.
    pub(crate) fn taken_back(&self, o: &Original) -> bool {
        let given = o.attempts.iter().rev();
        let mut given = given.filter_map(|a| self.state.attempts.get(a));
        // One that was not sent gave the model nothing.
        let turn = given.find(|a| a.state != AttemptState::NotSent);
        let turn = turn.and_then(|a| self.state.turns.get(&a.turn));
        self.state.is_child(&o.conversation)
            && turn.is_some_and(|t| {
                let TurnState::Finished { result, .. } = &t.state else {
                    return false;
                };
                matches!(result, TurnResult::Interrupted { .. })
            })
    }

    /// A person stopped it: what was cut before is theirs to ask again.
    pub(crate) fn forget_cut(&mut self, id: &ConversationId) {
        let record = self.state.projects.get(id).filter(|p| !p.cut.is_empty());
        if let Some(mut record) = record.cloned() {
            record.cut.clear();
            self.put_project(record);
        }
    }

    /// Whether a conversation is set aside for an earlier release.
    pub(crate) fn is_aside(&self, conversation: &ConversationId) -> bool {
        let record = self.state.projects.get(conversation);
        record.is_some_and(|p| p.aside.is_some())
    }
}
