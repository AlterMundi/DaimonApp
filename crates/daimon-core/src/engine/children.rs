//! A conversation of its own for each project (#1784).
//!
//! Whoever is asked about many projects answers each one where its history
//! is. A request that names a project comes to the asked conversation's
//! address, and the core gives it to the conversation of that project,
//! opened at the first use: a session of the same being, with the same
//! standing text, workspace and harness, that is never addressed itself and
//! answers in its parent's name.
//!
//! What binds the parent binds its projects' conversations with it: a Stop, a
//! hold, a handover, the loop brake's count and the number of turns at once.
//! Each state has a way out the session can take itself: a project can be
//! worked in the main conversation again (`here`), which takes what waits
//! along, and its conversation can be renewed.

use std::collections::BTreeSet;

use serde::Serialize;

use super::queue::admission;
use super::{Core, commission::is_request};
use crate::contract::{HERE_ALL, PlaceKind as Place};
use crate::dossier::DossierFile;
use crate::error::CoreError;
use crate::ids::{ConversationId, OriginalId, SessionId, Timestamp};
use crate::model::{
    Author, CommissionState, Consultation, ConsultationState, Conversation, Original, Phase,
    ProjectMark, RefusalReason, ResolveAction, Session, SessionState, Turn, TurnResult, TurnState,
};
use crate::provenance::{Born, Provenance};

/// One project's conversation, as it stands.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectView {
    /// The project.
    pub project: String,
    /// The conversation that is asked.
    pub parent: ConversationId,
    /// The project's own; it may not be open yet.
    pub conversation: ConversationId,
    /// The main conversation works it.
    pub here: bool,
    /// Its session, if it has one, and how it stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// See `session`.
    pub session_state: String,
    /// The harness's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_session: Option<String>,
    /// Stopped with its parent.
    pub stopped: bool,
    /// A turn of it runs.
    pub running: bool,
    /// Requests that wait for a turn.
    pub queued: usize,
    /// Why they wait, where it is not only their turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for: Option<String>,
    /// What is not finished there, in words.
    pub open: Vec<String>,
    /// The revision of the notes in its dossier.
    pub notes: u64,
    /// How the dossier's files stand.
    pub file: DossierFile,
    /// The dossier holds what its files do not yet.
    pub unwritten: bool,
}

/// The id of a project's conversation.
pub(crate) fn child_id(parent: &ConversationId, project: &str) -> ConversationId {
    ConversationId::new(format!("{parent}#{project}"))
}

/// What the first prompt of a project's conversation begins with.
fn opening(parent: &ConversationId, project: &str) -> String {
    format!(
        "You are the same being as in conversation {parent}, in the conversation it keeps for project {project} alone. What is asked there about this project comes to you, and your answer goes to whoever asked in its name. Nobody writes to this conversation directly.\n\
         - The project's own criterion, named by its guide, rules. Where it has none, say so in the answer and judge by the general questions of your role.\n\
         - Each answer says what you judged (commit or tree), the verdict in its first line, its conditions, what you read this time and what you did not.\n\
         - The core records each request, each answer and the people's words. Keep the notes of the dossier up yourself, with the `dossier` tool and before you answer: standing instructions, decisions of the human as they said them, your own corrections, causes and round, what is open and with whom. Point at where the state is instead of copying it.\n\
         - You may consult others, register workers and use the harness's own subagents: give each the guide, its revision and the question, check what they bring, and sign the answer yourself.\n\
         - Goals and topics belong to the main conversation."
    )
}

impl Core {
    /// The conversation an address means outside: a project's own is its
    /// parent's.
    #[must_use]
    pub fn address_of(&self, id: &ConversationId) -> ConversationId {
        self.state
            .conversations
            .get(id)
            .and_then(|c| c.parent.clone())
            .unwrap_or_else(|| id.clone())
    }

    /// The conversations of a conversation's projects, in id order.
    pub(crate) fn children_of(&self, id: &ConversationId) -> Vec<ConversationId> {
        let of = |c: &&Conversation| c.parent.as_ref() == Some(id);
        let all = self.state.conversations.values().filter(of);
        all.map(|c| c.id.clone()).collect()
    }

    /// A conversation and those of its projects.
    pub(crate) fn family(&self, id: &ConversationId) -> Vec<ConversationId> {
        let mut all = vec![id.clone()];
        all.extend(self.children_of(id));
        all
    }

    /// Something of a conversation or of its projects' may still run.
    pub(crate) fn family_runs(&self, id: &ConversationId) -> bool {
        self.family(id).iter().any(|c| self.may_run(c))
    }

    /// Whether this project has a conversation of its own beside this one.
    fn apart(&self, conv: &Conversation, project: &str) -> bool {
        self.config.project_conversations.is_some()
            && self.config.projects.is_some()
            && conv.parent.is_none()
            && !conv.here.iter().any(|h| h == HERE_ALL || h == project)
    }

    /// The conversation that works a request to `to` about a project: the
    /// project's own, opened now if this is its first, or `to`.
    pub(crate) fn worked_at(
        &mut self,
        to: &ConversationId,
        project: Option<&str>,
    ) -> ConversationId {
        let conv = self.state.conversations.get(to).cloned();
        let Some((conv, project)) = conv.zip(project) else {
            return to.clone();
        };
        // One that is being handed over takes everything along itself.
        if conv.harness.is_none()
            || !self.apart(&conv, project)
            || !self.handover_holds(to).is_empty()
        {
            return to.clone();
        }
        let id = child_id(to, project);
        if !self.state.conversations.contains_key(&id) {
            let harness = conv.harness.clone();
            let child = Conversation {
                id: id.clone(),
                parent: Some(to.clone()),
                project: Some(project.into()),
                harness: None,
                session: None,
                revision: 0,
                automatic: crate::model::Automatic::default(),
                untold_pause: None,
                kept_texts: Vec::new(),
                // What the person asked of the Stop is the parent's.
                stop: conv.stop.clone().map(|s| crate::model::StopRecord {
                    resume: None,
                    paused_goal: None,
                    ..s
                }),
                here: Vec::new(),
                renew: None,
                ..conv
            };
            self.put_conversation(child.clone());
            if let Some(harness) = harness {
                self.open_child(child, harness);
            }
        }
        id
    }

    /// Opens a native session of a project's conversation: it begins with
    /// what it is and with the dossier.
    fn open_child(&mut self, conv: Conversation, harness: crate::ids::HarnessName) {
        let (Some(parent), Some(project)) = (conv.parent.clone(), conv.project.clone()) else {
            return;
        };
        let mut seed = opening(&parent, &project);
        let (dossier, notes) = self.dossier_now(&conv.id);
        if let Some(dossier) = dossier {
            seed.push_str("\n\n");
            seed.push_str(&dossier);
        }
        let before = conv
            .session
            .as_ref()
            .and_then(|s| self.state.sessions.get(s))
            .map(super::control::archived_seed);
        if let Some(before) = before {
            seed.push_str("\n\n");
            seed.push_str(&before);
        }
        let sid = self.open_session(conv, harness, Some(seed));
        if let Some(mut s) = self.state.sessions.get(&sid).cloned() {
            s.notes = Some(notes);
            self.put_session(s);
        }
    }

    /// Whether a project's conversation may start a turn: its parent's turns
    /// and its siblings' count with it, and an account that is out for one is
    /// out for all.
    pub(crate) fn has_room(&self, conv: &Conversation) -> bool {
        let Some(parent) = &conv.parent else {
            return true;
        };
        self.crowded(parent).is_none() && self.quota_until(parent, conv).is_none()
    }

    /// The turns that run, where they are as many as may.
    fn crowded(&self, parent: &ConversationId) -> Option<usize> {
        let of = |t: &&Turn| self.address_of(&t.conversation) == *parent;
        let live = self.live_turns().filter(of).count();
        let most = self.config.project_conversations.unwrap_or(1).max(1);
        (live >= most).then_some(live)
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
        for c in self.state.conversations.values() {
            if c.parent.is_some() {
                let first = self.queued_of(&c.id).map(admission).min();
                projects.push((first.is_none(), first, c.id.clone()));
            } else {
                all.push(c.id.clone());
            }
        }
        projects.sort();
        all.extend(projects.into_iter().map(|(_, _, id)| id));
        all
    }

    /// What a project's conversation does before anything else: gives its
    /// work back where the project is worked in the main one, and changes its
    /// session where it must. True: nothing more of it now.
    pub(crate) fn child_first(&mut self, conv: &Conversation) -> bool {
        let (Some(parent), Some(project)) = (&conv.parent, &conv.project) else {
            return false;
        };
        let Some(asked) = self.state.conversations.get(parent).cloned() else {
            return true;
        };
        if !self.handover_holds(parent).is_empty() {
            return false;
        }
        if !self.apart(&asked, project) {
            // What runs is let end; nothing new starts (`child_leaves`).
            let rests = !self.may_run(&conv.id);
            if rests {
                self.give_back(conv, &asked);
            }
            return rests;
        }
        let changes = conv.renew.is_some() || asked.harness != conv.harness;
        if !changes || self.may_run(&conv.id) {
            return false;
        }
        let Some(harness) = asked.harness.clone() else {
            return false;
        };
        if let Some(sid) = &conv.session
            && self.links.contains_key(sid)
        {
            self.end_worker(sid);
            return true;
        }
        let mut conv = conv.clone();
        conv.renew = None;
        let id = conv.id.clone();
        self.open_child(conv, harness);
        // What the session before refused is offered to this one; a quota is
        // the account's.
        self.offer_retained(&id, |r| r != RefusalReason::Quota);
        true
    }

    /// Whether the worker of a session that ended is not to be started
    /// again: its conversation opens another session, or works no more.
    pub(crate) fn child_done(&self, conversation: &ConversationId) -> bool {
        let conv = self.state.conversations.get(conversation);
        conv.is_some_and(|c| self.child_leaves(c)) && !self.may_run(conversation)
    }

    /// Whether a project's conversation starts nothing more: its work goes
    /// to the main one, or to another session, once it is at rest.
    pub(crate) fn child_leaves(&self, conv: &Conversation) -> bool {
        let parent = conv
            .parent
            .as_ref()
            .and_then(|p| self.state.conversations.get(p));
        let Some((parent, project)) = parent.zip(conv.project.as_deref()) else {
            return false;
        };
        conv.renew.is_some() || parent.harness != conv.harness || !self.apart(parent, project)
    }

    /// Starts the worker of a project's conversation when there is work for
    /// it: one where nothing waits has none.
    pub(crate) fn wake_child(&mut self, conv: &Conversation, session: &Session) {
        let waits = self
            .failures
            .get(&session.id)
            .is_some_and(|f| f.retry_at.is_some());
        let serves = matches!(session.state, SessionState::Opening | SessionState::Open);
        if conv.parent.is_some()
            && serves
            && !waits
            && !self.links.contains_key(&session.id)
            && !self.rests(conv)
            && !self.dormant(&conv.id)
        {
            self.start_worker(&session.id);
        }
    }

    /// Whether a session's worker is started only for work: a project's
    /// conversation where nothing waits needs none.
    pub(crate) fn rests(&self, conv: &Conversation) -> bool {
        conv.parent.is_some()
            && self.queued_of(&conv.id).next().is_none()
            && !self.may_run(&conv.id)
    }

    /// What of a project's conversation is not finished.
    fn unfinished(&self, id: &ConversationId) -> (Vec<OriginalId>, Vec<Consultation>) {
        let asked: Vec<Consultation> = self
            .state
            .idx
            .asked
            .iter()
            .filter_map(|c| self.state.consultations.get(c))
            .filter(|c| &c.from == id || &c.to == id)
            .cloned()
            .collect();
        let serves = |o: &Original| asked.iter().any(|c| c.request == o.id);
        let owed = |o: &Original| o.commission.as_ref().is_some_and(|m| !m.state.closes());
        let originals = self
            .state
            .originals
            .values()
            .filter(|o| &o.conversation == id)
            .filter(|o| !o.phase.is_terminal() || serves(o) || owed(o))
            .map(|o| o.id.clone())
            .collect();
        (originals, asked)
    }

    /// Everything unfinished of a project's conversation goes to the one that
    /// was asked, as if it had come there. Its history stays where it is.
    fn give_back(&mut self, child: &Conversation, parent: &Conversation) {
        let (originals, asked) = self.unfinished(&child.id);
        for mut c in asked {
            if c.from == parent.id && c.to == child.id {
                // The human's words, or a request without its project's own
                // conversation: whoever passed them on answers them.
                self.settle_request(&c);
                self.answer_here(&c, "The project is worked in this conversation now.");
                continue;
            }
            let own = c.from == child.id;
            if own {
                c.from = parent.id.clone();
                c.return_to = parent.id.clone();
            }
            if c.to == child.id {
                c.to = parent.id.clone();
            }
            self.put_consultation(c);
        }
        for id in originals {
            let Ok(mut o) = self.original(&id) else {
                continue;
            };
            let settled = matches!(o.phase, Phase::Resolved { .. });
            if settled {
                continue;
            }
            o.conversation = parent.id.clone();
            if let Some(ob) = o.obligation.as_mut() {
                ob.owner = parent.id.clone();
            }
            if o.project.is_none() {
                o.project = child
                    .project
                    .clone()
                    .map(|id| ProjectMark { id, revision: None });
            }
            self.store_original(o);
        }
    }

    fn settle_request(&mut self, c: &Consultation) {
        if self
            .original(&c.request)
            .is_ok_and(|o| o.phase.is_terminal())
        {
            return;
        }
        self.release_obligation(&c.request);
        self.force_phase(
            &c.request,
            Phase::Resolved {
                action: ResolveAction::Dismissed,
            },
        );
    }

    /// A question a conversation passed to its project's own comes back to be
    /// answered where it was first read, with the project's guide.
    pub(crate) fn answer_here(&mut self, c: &Consultation, why: &str) {
        let project = c.project.as_ref().map(|p| p.id.clone());
        let named = project.as_deref().unwrap_or("this");
        let text = format!(
            "[core] {why} Answer it here, in this turn, with the guide of project {named} that comes with it. What was asked: «{}»",
            c.question
        );
        let by = Provenance::of(Born::Word {
            about: c.project.as_ref(),
        });
        self.give_result(&c.id, &by.tells(&text), CommissionState::Declined, None);
    }

    /// Whether this is such a question: its project's guide is given whole.
    pub(crate) fn answered_here(&self, o: &Original) -> bool {
        let Some(c) = o
            .consultation
            .as_ref()
            .filter(|_| !is_request(o) && o.author != Author::Core)
            .and_then(|c| self.state.consultations.get(c))
        else {
            return false;
        };
        c.from == o.conversation
            && c.commission
                .as_ref()
                .is_some_and(|m| m.state == CommissionState::Declined && m.wait.is_none())
            && matches!(c.state, ConsultationState::Returned { .. })
            && c.answer.is_none()
            && c.project
                .as_ref()
                .is_some_and(|p| c.to == child_id(&c.from, &p.id))
    }

    /// Says where a project is worked from now on, and gives back or renews
    /// what that asks for. `project`: none is every project. The words are
    /// what came of it.
    ///
    /// # Errors
    /// No such conversation or project, or no conversations of projects here.
    pub fn place_project(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        project: Option<&str>,
        place: Place,
    ) -> Result<String, CoreError> {
        self.run(now, |core| {
            core.place_inner(conversation, project, place)
                .map_err(CoreError::Rejected)
        })
    }

    pub(crate) fn place_inner(
        &mut self,
        conversation: &ConversationId,
        project: Option<&str>,
        place: Place,
    ) -> Result<String, String> {
        let at = self.address_of(conversation);
        let mut conv = self.conversation(&at).map_err(|e| e.to_string())?;
        let project = match project {
            None => None,
            // One that has a conversation can be placed also when it is no
            // longer on the owner's list.
            Some(p) if self.state.conversations.contains_key(&child_id(&at, p)) => Some(p.into()),
            Some(p) => Some(self.project_named(p).map_err(|u| u.to_string())?),
        };
        let name = project.clone().unwrap_or_else(|| HERE_ALL.into());
        let which = project
            .as_ref()
            .map_or("Every project".into(), |p| format!("Project {p}"));
        match place {
            Place::Here => {
                if project.is_none() {
                    conv.here.clear();
                }
                if !conv.here.iter().any(|h| *h == name || h == HERE_ALL) {
                    conv.here.push(name);
                }
                self.put_conversation(conv);
                Ok(format!(
                    "{which} is worked in the main conversation now. What waited goes there at once, and what runs once its turn ends; the history of its own conversation and its dossier stay."
                ))
            }
            Place::Own => {
                if project.is_some() && conv.here.iter().any(|h| h == HERE_ALL) {
                    return Err(
                        "every project is worked in the main conversation: give them all their own again, without naming one, then keep the ones you want here".into(),
                    );
                }
                conv.here.retain(|h| project.is_some() && *h != name);
                let on = self.config.project_conversations.is_some();
                self.put_conversation(conv);
                Ok(if on {
                    format!(
                        "{which} has its own conversation: the next request about it goes there, to the history it had."
                    )
                } else {
                    format!(
                        "{which} may have its own conversation, but this entry does not keep them now (its `project_conversations` setting is off): the main one works it."
                    )
                })
            }
            Place::Renew => {
                let children: Vec<ConversationId> = match &project {
                    Some(p) => vec![child_id(&at, p)],
                    None => self.children_of(&at),
                };
                let mut renewed = 0;
                for id in children {
                    if let Some(mut c) = self.state.conversations.get(&id).cloned() {
                        c.renew = Some("asked for".into());
                        self.put_conversation(c);
                        renewed += 1;
                    }
                }
                if renewed == 0 {
                    return Err(format!("{which} has no conversation to renew yet"));
                }
                Ok(format!(
                    "{which}: a new native session opens once nothing runs in it, with its dossier; the one before is kept, read-only."
                ))
            }
        }
    }

    /// What is unfinished in the conversations of a conversation's projects,
    /// in words, by project.
    #[must_use]
    pub fn project_work(&self, conversation: &ConversationId) -> Vec<(String, Vec<String>)> {
        self.children_of(conversation)
            .iter()
            .filter_map(|id| {
                let project = self.state.conversations.get(id)?.project.clone()?;
                let open = self.open_words(id);
                (!open.is_empty()).then_some((project, open))
            })
            .collect()
    }

    fn open_words(&self, id: &ConversationId) -> Vec<String> {
        let (originals, asked) = self.unfinished(id);
        let mut out = Vec::new();
        if self.live_turn_of(id).is_some() {
            out.push("a turn runs".into());
        } else if self.may_run(id) {
            out.push(self.waits_for(id));
        }
        for o in originals.iter().filter_map(|o| self.state.originals.get(o)) {
            let stands = if o.phase.is_terminal() {
                "answered, not reported as finished"
            } else {
                o.phase.name()
            };
            out.push(format!("{} ({stands})", Self::request_named(o)));
        }
        for c in asked.iter().filter(|c| &c.from == id) {
            out.push(match c.commission.as_ref().and_then(|m| m.label.as_ref()) {
                Some(label) => format!("worker {} «{label}» ({})", c.id, c.stand().as_str()),
                None => format!("asked {} as {} ({})", c.to, c.id, c.stand().as_str()),
            });
        }
        out
    }

    /// How the projects of every conversation stand.
    #[must_use]
    pub fn projects(&self) -> Vec<ProjectView> {
        let mut ids: BTreeSet<ConversationId> = self.state.dossiers.keys().cloned().collect();
        let children = self.state.conversations.values();
        ids.extend(
            children
                .filter(|c| c.parent.is_some())
                .map(|c| c.id.clone()),
        );
        ids.iter().filter_map(|id| self.project_view(id)).collect()
    }

    fn project_view(&self, id: &ConversationId) -> Option<ProjectView> {
        let conv = self.state.conversations.get(id);
        let dossier = self.state.dossiers.get(id);
        let parent = conv
            .and_then(|c| c.parent.clone())
            .or_else(|| dossier.map(|d| d.parent.clone()))?;
        let project = conv
            .and_then(|c| c.project.clone())
            .or_else(|| dossier.map(|d| d.project.clone()))?;
        let session = conv
            .and_then(|c| c.session.as_ref())
            .and_then(|s| self.state.sessions.get(s));
        let asked = self.state.conversations.get(&parent);
        let queued = self.queued_of(id).count();
        let waits_for = conv.filter(|_| queued > 0).and_then(|c| {
            if let Some(n) = self.crowded(&parent) {
                return Some(format!("{n} turns of this being run already"));
            }
            let until = self.quota_until(&parent, c)?;
            Some(format!("the account's quota, until {}", until.rfc3339()))
        });
        Some(ProjectView {
            here: asked.is_none_or(|p| !self.apart(p, &project)),
            session: session.map(|s| s.id.clone()),
            session_state: session
                .map_or("none", |s| match s.state {
                    SessionState::Opening => "opening",
                    SessionState::Open => "open",
                    SessionState::Fenced { .. } => "fenced",
                    SessionState::Archived => "archived",
                })
                .into(),
            native_session: session.and_then(|s| s.native_session.clone()),
            stopped: conv.is_some_and(|c| c.stop.is_some()),
            running: self.live_turn_of(id).is_some(),
            queued,
            waits_for,
            open: self.open_words(id),
            notes: dossier.map_or(0, |d| d.revision),
            file: dossier.map(|d| d.file.clone()).unwrap_or_default(),
            unwritten: dossier.is_some_and(|d| d.file.seq < d.seq),
            conversation: id.clone(),
            parent,
            project,
        })
    }
}
