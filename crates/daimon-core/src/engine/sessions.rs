//! The owner's view of a conversation's sessions, and the way back to an
//! earlier one (`owner-socket`).
//!
//! Binding is a session change as a renewal is (`engine::control`): the same
//! checks, the previous worker seen to end, the replaced session archived by
//! name. Only the native session is not a new one: it is that of a session
//! this conversation already had, so nobody else writes it, and binding the
//! replaced one undoes it. An archived session never comes back by itself:
//! only this, the operator's explicit word at rest (no turn, no goal), brings
//! it.

use serde::Serialize;

use super::Core;
use super::continuity::when;
use super::control::READ_BEFORE;
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConversationId, SessionId, Timestamp};
use crate::model::{Author, BoundAfter, GoalStatus, RefusalReason, Session, SessionState};

/// One session of a conversation: ids, state and counts, no text.
#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    /// Its name.
    pub session: SessionId,
    /// Its harness.
    pub harness: String,
    /// The harness's own id of it, once it opened.
    pub native_session: Option<String>,
    /// Its revision.
    pub revision: u64,
    /// `opening`, `open`, `fenced` or `archived`.
    pub state: &'static str,
    /// It is the one that serves.
    pub current: bool,
    /// The turns kept of it.
    pub turns: usize,
    /// It can be bound now, the conversation being at rest.
    pub bindable: bool,
}

impl Core {
    /// The sessions of a conversation, oldest first.
    pub fn sessions(&self, conversation: &ConversationId) -> Result<Vec<SessionView>, CoreError> {
        let conv = self.conversation(conversation)?;
        let mut all: Vec<&Session> = (self.state.sessions.values())
            .filter(|s| &s.conversation == conversation)
            .collect();
        all.sort_by_key(|s| s.revision);
        let turns = |s: &Session| {
            let all = self.state.turns.values();
            all.filter(|t| t.session == s.id).count()
        };
        Ok(all
            .into_iter()
            .map(|s| SessionView {
                session: s.id.clone(),
                harness: s.harness.0.clone(),
                native_session: s.native_session.clone(),
                revision: s.revision,
                state: match s.state {
                    SessionState::Opening => "opening",
                    SessionState::Open => "open",
                    SessionState::Fenced { .. } => "fenced",
                    SessionState::Archived => "archived",
                },
                current: conv.session.as_ref() == Some(&s.id),
                turns: turns(s),
                bindable: self.bindable(conversation, &s.id).is_ok(),
            })
            .collect())
    }

    /// The archived session `to`, when the conversation can go on with it.
    fn bindable(
        &self,
        conversation: &ConversationId,
        to: &SessionId,
    ) -> Result<Session, CoreError> {
        let refused = |why: String| Err(CoreError::Rejected(format!("{why}: nothing was bound")));
        let conv = self.conversation(conversation)?;
        let sessions = &self.state.sessions;
        let Some(target) = sessions.get(to).filter(|s| &s.conversation == conversation) else {
            return refused(format!(
                "{to} is not a session that {conversation} had; another writer may hold it, so it comes in only with a move of its own conversation to this core"
            ));
        };
        let current = conv.session.as_ref().and_then(|id| sessions.get(id));
        let Some(current) = current else {
            return Err(CoreError::NoHarness(conversation.clone()));
        };
        if target.native_session.is_none() {
            return refused(format!("{to} never opened, so it has no native session"));
        }
        if target.native_session == current.native_session {
            return refused(format!("{to} is the native session that serves already"));
        }
        if target.harness != current.harness {
            return refused(format!(
                "{to} is of {} and the conversation is on {}; switch the harness first, then bind it",
                target.harness, current.harness
            ));
        }
        // Its history would be this project's from then on.
        let others = self.of_other_projects(conversation);
        let native = |id: &SessionId| sessions.get(id).and_then(|s| s.native_session.as_ref());
        let of = |(id, _): &(&&SessionId, &&str)| native(id) == target.native_session.as_ref();
        if let Some((_, other)) = others.iter().find(of) {
            let now = self.project_of(conversation);
            let now = now.map_or("no project now".into(), |p| format!("project {p} now"));
            return refused(format!(
                "{to} worked for project {other} and the conversation has {now}; give it that project again first, in its settings"
            ));
        }
        // A harness may keep a session by the directory it worked in.
        match &target.workspace {
            Some(w) if *w != conv.workspace => refused(format!(
                "{to} worked in {w} and the conversation is in {}; move it there first, bind it, and move it again",
                conv.workspace
            )),
            _ => Ok(target.clone()),
        }
    }

    /// Whether the conversation can be bound to its archived session `to`
    /// now: the session that serves, which is to end first.
    pub fn check_bind(
        &self,
        conversation: &ConversationId,
        to: &SessionId,
        reason: &str,
    ) -> Result<SessionId, CoreError> {
        if reason.trim().is_empty() {
            return Err(CoreError::Rejected("a binding names its reason".into()));
        }
        self.bindable(conversation, to)?;
        // A goal goes on by itself: beside one the conversation is not at rest.
        if (self.state.goals.get(conversation)).is_some_and(|g| g.status != GoalStatus::Complete) {
            return Err(CoreError::Rejected(
                "the conversation has a goal, so it is not at rest; end it first (/goal clear): nothing was bound"
                    .into(),
            ));
        }
        self.check_change(&self.conversation(conversation)?, "bound")
    }

    /// Whether the conversation can be moved to another workspace now.
    pub fn check_relocate(&self, conversation: &ConversationId) -> Result<(), CoreError> {
        self.check_change(&self.conversation(conversation)?, "moved")
            .map(|_| ())
    }

    /// Goes on with the native session of `to`, an archived session of this
    /// conversation, by an explicit, attributed decision; the one that served
    /// is archived. The next prompt says what the bound one missed. The
    /// caller saw the previous worker end (`Host::bind_session`).
    pub fn bind_session(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        to: &SessionId,
        by: Author,
        reason: String,
    ) -> Result<SessionId, CoreError> {
        self.run(now, |core| {
            let previous = core.check_bind(conversation, to, &reason)?;
            core.previous_ended(&previous, "bound")?;
            let target = core.bindable(conversation, to)?;
            let conv = core.conversation(conversation)?;
            let sid = core.open_session(conv, target.harness.clone(), None, Some(&target));
            core.offer_retained(conversation, |r| r != RefusalReason::Quota);
            core.notice_home(
                conversation,
                Vec::new(),
                format!(
                    "Session bound: this conversation goes on in its earlier session {to}; {previous} is archived, and can be bound again. Reason: {reason}"
                ),
            );
            core.emit(EventKind::SessionRenewed {
                conversation: conversation.clone(),
                previous,
                session: sid.clone(),
                by,
                reason,
                bound: Some(to.clone()),
            });
            Ok(sid)
        })
    }

    /// What the first prompt of a bound session says before the record.
    pub(super) fn bound_head(&self, bound: &BoundAfter) -> String {
        let replaced = self.state.sessions.get(&bound.session);
        let native = replaced
            .and_then(|s| s.native_session.as_deref())
            .map_or_else(String::new, |n| format!(": native session {n}"));
        format!(
            "The owner bound this conversation back to this native session at {}. After your last turn here another one served it{native}, and what happened there is not in your context. {READ_BEFORE}\nBelow is the Gateway's record, verbatim and trimmed, the time of the other session included. Do not ask again for what the human already decided, and treat their requests as theirs.\n",
            when(bound.at)
        )
    }
}
