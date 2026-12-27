//! A worker's restart at rest, for what only a new worker takes: a model or
//! an effort that a person chose (#1825). The next worker resumes the same
//! native session, so nothing is replayed or lost.

use super::Core;
use crate::error::CoreError;
use crate::ids::{ConversationId, SessionId, Timestamp};
use crate::model::SessionState;

impl Core {
    /// Asks for the conversation's worker to be replaced once it is at rest:
    /// before its next turn, unless its harness has work of its own in the
    /// background, whose process or result would be lost. That holds back the
    /// restart and no message: turns run on the present worker meanwhile.
    /// Returns what it waits for. Not stored: after a restart of the entry
    /// every worker is a new one.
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
            let waits = core.restart_waits(conversation, &sid);
            core.restarts.insert(sid);
            Ok(waits)
        })
    }

    /// Ends the worker that was to be replaced, before a turn starts on it.
    /// True where it did.
    pub(crate) fn restart_due(&mut self, id: &ConversationId, sid: &SessionId) -> bool {
        if !self.restarts.contains(sid) || self.restart_waits(id, sid).is_some() {
            return false;
        }
        self.end_worker(sid); // `worker_gone` forgets the restart.
        true
    }

    /// What a restart waits for, in words for a person: a turn, or a task of
    /// the harness that has not ended or whose end the model was not told.
    pub(crate) fn restart_waits(&self, id: &ConversationId, sid: &SessionId) -> Option<String> {
        if self.live_turn_of(id).is_some() {
            return Some("the turn that runs now".into());
        }
        if self.may_run(id) {
            return Some(self.waits_for(id));
        }
        self.background_of(id, sid)
    }

    /// The work of its harness that a restart would lose, in words.
    pub(crate) fn background_of(&self, id: &ConversationId, sid: &SessionId) -> Option<String> {
        if self.is_aside(id) && !self.links.contains_key(sid) {
            return None; // Its harness is gone, and its list with it.
        }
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
