//! The way back to an earlier release, which does not know the conversations
//! kept for projects (#1784): it would neither run nor answer what is open
//! there. So it is a crossing like any other, at rest, and open work of a
//! project is not rest: it goes on here, named, until it ends. A request that
//! nobody began is not that work. Whoever opens the earlier release leaves it in
//! the conversation's own queue, with this one down ([`Core::leave_for_earlier`]),
//! and it returns to its project before this release serves again
//! ([`Core::serves_again`]). Nothing is cut, and none but a person's order closes
//! what does not end ([`Core::close_projects`]).

use super::commission::{is_reminder, outside_request};
use super::{Core, LeftThere};
use crate::error::CoreError;
use crate::ids::{ConversationId, OriginalId, Timestamp};
use crate::model::{
    AttemptState, InterruptCause, Original, Phase, Report, ReportState, TurnResult,
};

/// What the release that is wanted is for what is kept for projects, or for
/// what was heard.
pub(super) enum Way {
    /// None is, or it serves that too, or nothing is kept.
    On,
    /// It has not said yet whether it does.
    Unknown,
    /// One from before.
    Back,
}

/// What whoever asked reads of what a person closed.
fn closed(why: &str) -> String {
    format!(
        "Closed before its end, by a person's order: {why}. What was done so far stands, how far it got is not known, and nothing of it is done again. Ask again for what is still needed."
    )
}

fn declined(text: &str, at: Timestamp) -> Report {
    Report {
        state: ReportState::Declined,
        text: text.into(),
        at,
        turn: None,
        for_another: false,
        person_paused_at: None,
    }
}

impl Core {
    fn way(&self) -> Way {
        if !self.wanted() || !self.state.projects.values().any(|p| p.parent.is_some()) {
            return Way::On;
        }
        let next = self.config.successor.as_ref();
        match next.map(|s| s.serves_projects()) {
            None | Some(Some(true)) => Way::On,
            Some(None) => Way::Unknown,
            Some(Some(false)) => Way::Back,
        }
    }

    /// A request of another entry that no turn had yet.
    fn unbegun(&self, o: &Original) -> bool {
        let sent = |a| {
            let attempt = self.state.attempts.get(a);
            attempt.is_none_or(|a| a.state != AttemptState::NotSent)
        };
        outside_request(o).is_some()
            && !is_reminder(o)
            && matches!(o.phase, Phase::Queued | Phase::RetainedUnsent { .. })
            && !o.attempts.iter().any(sent)
    }

    /// What was begun in the conversations kept for projects and has not
    /// ended, of all the conversations here, in words.
    #[must_use]
    pub fn projects_begun(&self) -> Vec<(ConversationId, Vec<String>)> {
        let kept = self.state.projects.values().filter(|p| p.parent.is_some());
        kept.map(|p| {
            let open = self.open_words_but(&p.conversation, |o| self.unbegun(o));
            (p.conversation.clone(), open)
        })
        .filter(|(_, open)| !open.is_empty())
        .collect()
    }

    /// What of the projects holds the crossing, or of what was heard, in words.
    pub(super) fn projects_wait(&self) -> Option<String> {
        match self.way() {
            Way::On => self.heard_waits(),
            Way::Unknown => {
                Some("whether the other release serves the conversations kept for projects is not known yet, and is asked again".into())
            }
            Way::Back => self.projects_begun().first().map(|(id, open)| {
                self.of_project(
                    id,
                    format!("{} (the other release is from before projects, and does not serve it)", open.join("; ")),
                )
            }).or_else(|| self.heard_waits()),
        }
    }

    /// Whether that ends with no turn that runs now: no message is held for it.
    pub(super) fn projects_stay(&self) -> bool {
        match self.way() {
            Way::On => self.heard_stays(),
            Way::Unknown => true,
            Way::Back => {
                (self.projects_begun().iter()).any(|(id, _)| !self.may_run(id))
                    || self.heard_stays()
            }
        }
    }

    /// This release serves here again: takes away what was left for an earlier
    /// one. A request that still nobody began goes to the conversation of its
    /// project, with the key it is known by. One that was begun there is of
    /// whoever began it.
    ///
    /// # Errors
    /// The store's.
    pub fn serves_again(&mut self, now: Timestamp) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.put_heard_back();
            core.stand_ins(false);
            for (id, left) in std::mem::take(&mut core.state.left_there) {
                core.dirty.insert(("left_there", id.0.clone()));
                let there = core.state.originals.get(&id).cloned();
                let there =
                    there.filter(|o| core.unbegun(o) && core.state.is_child(&left.conversation));
                if let Some(mut o) = there {
                    o.project = left.project;
                    core.moves(o, left.conversation);
                }
            }
            Ok(())
        })
    }

    /// Puts a request in the queue of another conversation of its family.
    fn moves(&mut self, mut o: Original, to: ConversationId) {
        if let Some(key) = &o.dedup {
            let was = (o.conversation.clone(), key.clone());
            self.state.dedup.remove(&was);
        }
        o.conversation = to;
        self.store_original(o);
    }

    /// Leaves what an earlier release reads, for whoever opens it with this one
    /// down: the only writer of it. Twice is as once. Until
    /// [`Core::serves_again`] takes it away, nothing is dispatched here.
    ///
    /// # Errors
    /// Something is open in a project's conversation, or the store's.
    pub fn leave_for_earlier(&mut self, now: Timestamp) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.nothing_begun()?;
            let all = core.state.originals.values();
            let waits = all.filter(|o| core.state.is_child(&o.conversation) && core.unbegun(o));
            let waits: Vec<Original> = waits.cloned().collect();
            for o in waits {
                let left = LeftThere {
                    original: o.id.clone(),
                    conversation: o.conversation.clone(),
                    project: o.project.clone(),
                };
                core.dirty.insert(("left_there", o.id.0.clone()));
                core.state.left_there.insert(o.id.clone(), left);
                let to = core.address_of(&o.conversation);
                core.moves(o, to);
            }
            core.stand_ins(true);
            Ok(())
        })
    }

    fn nothing_begun(&self) -> Result<(), CoreError> {
        let open = self.projects_begun().into_iter().flat_map(|(_, open)| open);
        let open: Vec<String> = open.collect();
        if open.is_empty() {
            return Ok(());
        }
        let open = open.join("; ");
        Err(CoreError::Rejected(format!("this is not closed: {open}")))
    }

    /// Whether the queue is an earlier release's now.
    pub(super) fn lent(&self) -> bool {
        self.state.given_back
            || !self.state.left_there.is_empty()
            || self.state.heard_aside.is_some()
    }

    /// Writes what stands in an earlier release for each request that the
    /// projects' conversations had, or removes it.
    fn stand_ins(&mut self, given: bool) {
        if self.state.given_back == given {
            return;
        }
        self.state.given_back = given;
        for id in self.requests_kept() {
            self.dirty
                .insert(("original", format!("{id}{}", super::STANDS)));
        }
    }

    fn requests_kept(&self) -> Vec<OriginalId> {
        let all = self.state.originals.values();
        all.filter(|o| self.state.is_child(&o.conversation) && outside_request(o).is_some())
            .filter(|o| o.dedup.is_some() && !is_reminder(o))
            .map(|o| o.id.clone())
            .collect()
    }

    /// Whether an earlier release needs something that was not left for it yet
    /// ([`Core::leave_for_earlier`]).
    #[must_use]
    pub fn owes_earlier(&self) -> bool {
        !self.state.given_back
            && self.state.left_there.is_empty()
            && !self.requests_kept().is_empty()
    }

    /// Closes what is open in the conversations kept for projects, by the
    /// order of a person, so that an earlier release can serve: what a
    /// turn began is cut where it is, whoever asked reads why in the report
    /// that closes their request, and what nobody began stays. So is what a
    /// turn has of what a microphone heard, and every request made on that, by
    /// this conversation or to it, begun or not ([`Core::heard_open`]). For a
    /// core whose harnesses are gone.
    ///
    /// # Errors
    /// Something of it did not close (nothing is changed then), or the store's.
    pub fn close_projects(
        &mut self,
        now: Timestamp,
        why: &str,
    ) -> Result<Vec<(ConversationId, Vec<String>)>, CoreError> {
        self.run(now, |core| {
            let mut begun = core.projects_begun();
            for (id, _) in &begun {
                core.close_project(id, why);
            }
            core.nothing_begun()?;
            let text = closed(why);
            let all: Vec<ConversationId> = core.state.conversations.keys().cloned().collect();
            for (id, c) in core.asked_on_heard() {
                core.settle(&c, ReportState::Declined, &text);
                begun.push((id, vec![format!("{c}, asked on what a microphone heard")]));
            }
            for id in &all {
                let (here, _) = core.unfinished(id);
                let here = here.into_iter().filter(|o| o.asked_on().is_some());
                for o in here.cloned().collect::<Vec<_>>() {
                    core.report_apart(&o, declined(&text, now));
                    let what = format!("{}, asked here on what a microphone heard", o.id);
                    begun.push((id.clone(), vec![what]));
                }
            }
            for (id, heard) in core.heard_begun() {
                let Ok(o) = core.original(&heard) else {
                    continue;
                };
                let here = o.heard().is_some();
                core.cut(&id, vec![o]);
                if here {
                    begun.push((id, vec![format!("{heard}, which a microphone heard")]));
                }
            }
            Ok(begun)
        })
    }

    fn close_project(&mut self, id: &ConversationId, why: &str) {
        let (originals, asked) = self.unfinished(id);
        let (originals, asked): (Vec<Original>, Vec<_>) = (
            originals
                .into_iter()
                .filter(|o| !self.unbegun(o))
                .cloned()
                .collect(),
            asked
                .iter()
                .filter(|c| &c.from == id)
                .map(|c| c.id.clone())
                .collect(),
        );
        let text = closed(why);
        for o in &originals {
            self.report_apart(o, declined(&text, self.now));
        }
        for c in &asked {
            self.settle(c, ReportState::Declined, &text);
        }
        self.cut(id, originals);
    }

    /// Ends what runs in a conversation whose harness is gone, and these of its
    /// originals with it.
    fn cut(&mut self, id: &ConversationId, originals: Vec<Original>) {
        let session = self.state.conversations.get(id);
        if let Some(sid) = session.and_then(|c| c.session.clone()) {
            while let Some(turn) = self.live_turn_of(id).map(|t| t.id.clone()) {
                self.finish(&turn, TurnResult::interrupted(InterruptCause::WorkerEnded));
            }
            self.close_attempts(&sid);
            self.left.remove(&sid);
        }
        for o in originals {
            let phase = self.state.originals.get(&o.id).map(|o| &o.phase);
            if phase.is_some_and(|p| !p.is_terminal()) {
                self.release_obligation(&o.id);
                self.force_phase(&o.id, Phase::Interrupted);
            }
        }
    }
}
