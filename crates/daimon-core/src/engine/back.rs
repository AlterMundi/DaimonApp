//! The way back to an earlier release, which does not know the conversations
//! kept for projects (#1784): it would neither run nor answer what is open
//! there. So it is a crossing like any other, at rest, and open work of a
//! project is not rest: it goes on here, named, until it ends. A request that
//! nobody began is not that work. It crosses with the conversation, which has
//! it in its own queue there, and returns to its project before this release
//! serves again ([`Core::comes_back`]). Nothing is cut, and none but a person's order
//! closes what does not end ([`Core::close_projects`]).

use super::commission::{is_reminder, outside_request};
use super::{Core, LeftThere};
use crate::error::CoreError;
use crate::ids::{ConversationId, OriginalId, Timestamp};
use crate::model::{
    AttemptState, InterruptCause, Original, Phase, Report, ReportState, TurnResult,
};

/// What the release that is wanted is for what is kept for projects.
enum Way {
    /// None is, or it serves that too, or nothing is kept.
    On,
    /// It has not said yet whether it does.
    Unknown,
    /// One from before.
    Back,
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
    fn begun(&self) -> impl Iterator<Item = (&ConversationId, Vec<String>)> {
        let kept = self.state.projects.values().filter(|p| p.parent.is_some());
        kept.map(|p| {
            let open = self.open_words_but(&p.conversation, |o| self.unbegun(o));
            (&p.conversation, open)
        })
        .filter(|(_, open)| !open.is_empty())
    }

    /// What of the projects holds the crossing, in words.
    pub(super) fn projects_wait(&self) -> Option<String> {
        match self.way() {
            Way::On => None,
            Way::Unknown => {
                Some("whether the other release serves the conversations kept for projects is not known yet, and is asked again".into())
            }
            Way::Back => self.begun().next().map(|(id, open)| {
                self.of_project(
                    id,
                    format!("{} (the other release is from before projects, and does not serve it)", open.join("; ")),
                )
            }),
        }
    }

    /// Whether that ends with no turn that runs now: no message is held for it.
    pub(super) fn projects_stay(&self) -> bool {
        match self.way() {
            Way::On => false,
            Way::Unknown => true,
            Way::Back => self.begun().any(|(id, _)| !self.may_run(id)),
        }
    }

    /// At rest, with an earlier release wanted: leaves what it reads. Where
    /// this one goes on after all, that is taken away again.
    pub(super) fn gives_back(&mut self) {
        if matches!(self.way(), Way::Back) && self.crossing_waits().is_none() {
            self.leave_for_earlier();
        } else if self.config.successor.is_some() {
            self.comes_back();
        }
    }

    /// This release serves here again. Called before anything is dispatched.
    ///
    /// # Errors
    /// The store's.
    pub fn serves_again(&mut self, now: Timestamp) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.comes_back();
            Ok(())
        })
    }

    /// Takes away what was left for an earlier release. A request that still
    /// nobody began goes to the conversation of its project, with the key it is
    /// known by. One that was begun there is of whoever began it.
    fn comes_back(&mut self) {
        self.stand_ins(false);
        for (id, left) in std::mem::take(&mut self.state.left_there) {
            self.dirty.insert(("left_there", id.0.clone()));
            let there = self.state.originals.get(&id).cloned();
            let there =
                there.filter(|o| self.unbegun(o) && self.state.is_child(&left.conversation));
            if let Some(mut o) = there {
                o.project = left.project;
                self.moves(o, left.conversation);
            }
        }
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

    fn leave_for_earlier(&mut self) {
        let all = self.state.originals.values();
        let waits = all.filter(|o| self.state.is_child(&o.conversation) && self.unbegun(o));
        let waits: Vec<Original> = waits.cloned().collect();
        for o in waits {
            let left = LeftThere {
                original: o.id.clone(),
                conversation: o.conversation.clone(),
                project: o.project.clone(),
            };
            self.dirty.insert(("left_there", o.id.0.clone()));
            self.state.left_there.insert(o.id.clone(), left);
            let to = self.address_of(&o.conversation);
            self.moves(o, to);
        }
        self.stand_ins(true);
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

    /// Whether an earlier release would find here what it needs to know of
    /// the requests that the projects' conversations had.
    #[must_use]
    pub fn left_for_earlier(&self) -> bool {
        self.state.given_back || self.requests_kept().is_empty()
    }

    /// Closes what is open in the conversations kept for projects, by the
    /// order of a person, so that an earlier release can serve at once: what a
    /// turn began is cut where it is, whoever asked reads why in the report
    /// that closes their request, and what nobody began goes on there. For a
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
            let begun: Vec<_> = core.begun().map(|(id, open)| (id.clone(), open)).collect();
            for (id, _) in &begun {
                core.close_project(id, why);
            }
            let still: Vec<String> = core.begun().flat_map(|(_, open)| open).collect();
            if !still.is_empty() {
                return Err(CoreError::Rejected(format!(
                    "this did not close: {}",
                    still.join("; ")
                )));
            }
            core.leave_for_earlier();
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
        let text = format!(
            "Closed before its end, by a person's order: {why}. What was done so far stands, how far it got is not known, and nothing of it is done again. Ask again for what is still needed."
        );
        for o in &originals {
            let report = Report {
                state: ReportState::Declined,
                text: text.clone(),
                at: self.now,
                turn: None,
                for_another: false,
                person_paused_at: None,
            };
            self.report_apart(o, report);
        }
        for c in &asked {
            self.settle(c, ReportState::Declined, &text);
        }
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
