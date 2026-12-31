//! A worker's restart at rest, for what only a new worker takes: a model or
//! an effort that a person chose (#1825). The next worker resumes the same
//! native session, so nothing is replayed or lost. A project's conversation
//! follows its parent to another directory in the same way.

use super::Core;
use super::crossing::{End, SILENT};
use crate::error::CoreError;
use crate::ids::{ConversationId, SessionId, Timestamp};
use crate::model::{FenceReason, SessionState};

impl Core {
    /// Asks for the conversation's worker to be replaced once it is at rest:
    /// before its next turn, unless its harness has work of its own, whose
    /// process or result would be lost ([`Core::may_end`]). That holds back
    /// the restart and no message: turns run on the present worker meanwhile.
    /// Returns what the core itself knows that it waits for; what only the
    /// adapter knows is told once it says so. Not stored: after a restart of
    /// the entry every worker is a new one.
    pub fn restart_at_rest(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<Option<String>, CoreError> {
        self.run(now, |core| {
            let conv = core.conversation(conversation)?;
            core.restart_projects(conversation);
            let Some(sid) = conv.session else {
                return Ok(None);
            };
            let session = core.state.sessions.get(&sid);
            if session.is_none_or(|s| s.state == SessionState::Archived)
                || core.links.get(&sid).is_some_and(|l| l.ending.is_some())
            {
                return Ok(None); // The next worker is a new one already.
            }
            let waits = core.known_to_run(conversation, &sid);
            if let Some(link) = core.links.get_mut(&sid) {
                link.end_rest = None; // What it said before is not of now.
            }
            core.restarts.insert(sid, waits.is_some());
            Ok(waits)
        })
    }

    /// The same where nobody chose anything: the entry sees that the worker
    /// has what is no longer in use (its Matrix body), and says so for as long
    /// as it sees it. It is asked once, and no person is told that a choice of
    /// theirs waits. One that was asked already keeps what is known of it.
    pub fn restart_unasked(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let sid = core.conversation(conversation)?.session;
            if sid.as_ref().is_some_and(|s| core.restarts.contains_key(s)) {
                return Ok(());
            }
            core.restart_at_rest(now, conversation)?;
            if let Some(told) = sid.and_then(|s| core.restarts.get_mut(&s)) {
                *told = true; // There is nothing to tell.
            }
            Ok(())
        })
    }

    /// Ends the worker that is to be replaced, before a turn starts on it.
    /// True where it takes nothing now: it ends, or may still say that it
    /// rests.
    pub(crate) fn restart_first(&mut self, id: &ConversationId, sid: &SessionId) -> bool {
        let Some(told) = self.restarts.get(sid).copied() else {
            return false;
        };
        match self.may_end(id, sid) {
            End::Now => self.end_worker(sid), // `worker_gone` forgets the restart.
            End::Asked => {}
            End::Waits => {
                self.tell_what_holds(id, sid, told);
                return false;
            }
        }
        true
    }

    /// Its worker goes on, for what it runs or for want of its adapter's word.
    /// The person who chose something is told that once. A session that serves
    /// nothing meanwhile counts as one that does not open, so that it is seen:
    /// one that is fenced, and a project's whose adapter says nothing.
    fn tell_what_holds(&mut self, id: &ConversationId, sid: &SessionId, told: bool) {
        let Some(why) = self.end_waits(id) else {
            return;
        };
        let Some(session) = self.state.sessions.get(sid) else {
            return;
        };
        let fenced = matches!(session.state, SessionState::Fenced { .. });
        if fenced || (self.away(session) && why.starts_with(SILENT)) {
            let failure = self.failures.get(sid);
            if failure.is_none_or(|f| f.retry_at.is_none()) {
                let reason =
                    format!("its harness is to start again first, and is not ended: {why}");
                self.did_not_open(sid, &reason);
            }
        } else if !told && !self.state.is_child(id) {
            let told = self.notice_home(
                id,
                Vec::new(),
                format!(
                    "What you chose needs a new start of the harness, which waits for this: {why}. Until then turns run as before."
                ),
            );
            self.restarts.insert(sid.clone(), told);
        }
    }

    /// A session that is shut, and whose worker once opened it, opens again
    /// with another, once this one may be ended.
    pub(crate) fn restart_shut(&mut self, id: &ConversationId, sid: &SessionId) {
        if self.starts_again(sid) && self.link(sid).leaving().is_none() && !self.stopped(id) {
            self.restart_first(id, sid);
        }
    }

    /// Whether the session is shut and still has the worker that once opened it.
    pub(crate) fn starts_again(&self, sid: &SessionId) -> bool {
        let shut = (self.state.sessions.get(sid)).is_some_and(|s| {
            matches!(
                &s.state,
                SessionState::Fenced {
                    reason: FenceReason::OpenFailed { .. }
                }
            )
        });
        shut && self.link(sid).opened
    }

    /// What the core itself knows to run, in words for a person: a turn, or a
    /// task of the harness that has not ended or whose end the model was not
    /// told. Nothing known is no rest: only the adapter says that.
    pub(crate) fn known_to_run(&self, id: &ConversationId, sid: &SessionId) -> Option<String> {
        if self.live_turn_of(id).is_some() {
            return Some("the turn that runs now".into());
        }
        if let Some(to) = self.moving(sid) {
            return Some(format!("its move to {to}"));
        }
        if self.may_run(id) {
            return Some(self.waits_for(id));
        }
        self.background_of(id, sid)
    }

    /// The work of its harness that a restart would lose, in words.
    pub(crate) fn background_of(&self, id: &ConversationId, sid: &SessionId) -> Option<String> {
        let listed = self.links.get(sid).and_then(|l| l.background.clone());
        let mut tasks = listed.unwrap_or_default();
        for c in self.harness_work(id) {
            let (label, end) = c
                .commission
                .map(|m| (m.label.unwrap_or_default(), m.ended))
                .unwrap_or_default();
            if let Some(end) = end.filter(|e| e.stalled.is_some()) {
                let long = super::deadline::span(self.now.0.saturating_sub(end.due.0));
                tasks.push(format!(
                    "{label} (it ended, and for {long} the harness's own run that reads of it has not)"
                ));
            } else if !tasks.contains(&label) {
                tasks.push(label);
            }
        }
        (!tasks.is_empty()).then(|| format!("background work: {}", tasks.join("; ")))
    }
}
