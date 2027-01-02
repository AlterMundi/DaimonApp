//! Human controls and the per-session controller: conversations, harness
//! selection, stop and resume, goals and the pre-continuation check, holds,
//! consultations, relocation, identity bindings, resolve actions and the
//! delivery receipts of transports.

use serde::{Deserialize, Serialize};

use super::hand_over::Hand;
use super::held::{Ask, Until};
use super::{ConformanceRecord, Core, Effect, Resume, binding_key, conformance_key};
use crate::contract::{
    ContinuationDecision, ContinuationRefusal, ControllerOp, ControllerRefusal, ControllerReply,
    GoalView, Request, TurnInput, continuation_prompt,
};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{
    AttemptId, ConsultationId, ConversationId, DeliveryId, HarnessName, HoldId, HumanId, Order,
    OriginalId, RequestId, SessionId, Timestamp, TurnId,
};
use crate::model::{
    Author, AuthorEvidence, BindingState, BoundAfter, ConsultScope, Consultation,
    ConsultationState, Conversation, Delivery, DeliveryKind, DeliveryState, Embodiment,
    FenceReason, Goal, GoalStatus, Handoff, Hold, HoldScope, InputKind, InterruptCause,
    InterruptReason, Obligation, ObligationState, Original, Phase, Producer, ProgressText,
    ProjectMark, Receipts, RefusalReason, ResolveAction, ReturnAddress, Session, SessionState,
    Spend, StopRecord, Surface, SurfaceEnvelope, Turn, TurnClock, TurnKind, TurnResult, TurnState,
    WakeClass,
};

/// What a goal waits for, from its stored turns (#1823, design §10.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryWait {
    /// Its last step is uncertain or kept for reconciliation: the human's
    /// next message (or evidence) ends the wait.
    Human,
    /// Its last steps were refused before work: retried at `due`.
    Retry {
        /// When the retry is due.
        due: Timestamp,
        /// Refusals before work in a row.
        refused: u32,
        /// The provider gave the reset (otherwise it is the core's backoff).
        explicit: bool,
        /// A routine-only turn ran after the refusal.
        routine: bool,
    },
    /// Nothing holds it.
    Free,
}

/// How a resume turn ended (`Core::resume_ended`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResumeEnd {
    /// It ran: the resume is done.
    Done,
    /// Refused before work, with the harness's reset time if it gave one.
    Refused(Option<Timestamp>),
    /// Never committed.
    Withdrawn,
}

/// A per-session controller capability, valid outside turns and refused
/// once the session's revision changes (A.3 Controller).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerToken {
    /// Session.
    pub session: SessionId,
    /// Revision it was issued at.
    pub revision: u64,
}

/// A new conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewConversation {
    /// Identifier.
    pub id: ConversationId,
    /// Owning engine or body.
    pub owner: String,
    /// Human participants.
    pub participants: Vec<HumanId>,
    /// Workspace.
    pub workspace: String,
    /// Identity it is served as.
    pub embodiment: Embodiment,
    /// True for an arbiter.
    pub arbiter: bool,
}

/// How a new session reads what it does not remember.
pub(crate) const READ_BEFORE: &str = "What was said there is read with the `history` tool of the daimon server, when earlier work of this conversation is needed.";

/// The continuity seed of a session that follows `previous`, where none is
/// given: the archived native session, and how
/// what was said there is read.
pub(crate) fn archived_seed(previous: &Session) -> String {
    let native = previous.native_session.as_deref().unwrap_or("unknown");
    let harness = previous.harness.as_str();
    format!(
        "Continuity seed: this conversation continues from native session {native} of {harness} (archived read-only). {READ_BEFORE}"
    )
}

/// The key that records that the item of `key` renewed its session.
pub(crate) fn renewed_key(key: &str) -> String {
    format!("{key}:renewed")
}

/// The reason a human's `/renew` gives: theirs, or that they asked for it.
pub fn human_renew_reason(reason: &str) -> String {
    match reason.trim() {
        "" => "the human asked for it".to_string(),
        given => given.to_string(),
    }
}

/// The keys of a mark: its own, and the one it is kept under when the store
/// refuses that row ([`Core::owe_mark`]).
pub(super) fn mark_keys(name: &str) -> [String; 2] {
    [format!("mark:{name}"), format!("mark-owed:{name}")]
}

impl Core {
    /// Creates a conversation. It serves nothing until a harness is
    /// selected: there is no default harness (F9).
    pub fn create_conversation(
        &mut self,
        now: Timestamp,
        new: NewConversation,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            if core.state.conversations.contains_key(&new.id) {
                return Err(CoreError::ConversationExists(new.id));
            }
            core.put_conversation(Conversation {
                id: new.id,
                owner: new.owner,
                participants: new.participants,
                workspace: new.workspace,
                embodiment: new.embodiment,
                harness: None,
                session: None,
                revision: 0,
                stop: None,
                pause: None,
                reachable: Vec::new(),
                arbiter: new.arbiter,
                automatic: crate::model::Automatic::default(),
                untold_pause: None,
                resumed: None,
                fence: None,
                kept_texts: Vec::new(),
                untold_cuts: Vec::new(),
                home_surface: None,
                told_closed: false,
                left_out: Vec::new(),
            });
            Ok(())
        })
    }

    /// Selects the harness by an explicit decision. A change opens a new
    /// session at a new revision, seeded, and archives the old one
    /// read-only. Needs the conversation at rest. `by`: who decided, when a
    /// person did; `None` for a selection from configuration (an entry's
    /// first binding), which is nobody's decision and is recorded as none.
    pub fn select_harness(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        harness: HarnessName,
        by: Option<Author>,
        seed: Option<String>,
    ) -> Result<SessionId, CoreError> {
        self.run(now, |core| {
            let conv = core.conversation(conversation)?;
            if let (Some(current), Some(sid)) = (&conv.harness, &conv.session) {
                if current == &harness {
                    return Ok(sid.clone());
                }
            }
            core.at_rest(&conv)?;
            let previous = conv.session.clone();
            let sid = core.open_session(conv, harness, seed, None);
            core.emit(EventKind::HarnessSelected {
                conversation: conversation.clone(),
                session: sid.clone(),
                previous,
                by,
                reason: None,
                sent_again: Vec::new(),
            });
            Ok(sid)
        })
    }

    /// Switches a bound conversation to another harness by an explicit,
    /// attributed decision with its reason: a new session of that harness at
    /// a new revision, seeded (the continuity seed when none is given), the
    /// old one archived read-only and the goal moved, as any harness change.
    /// Switching back later is the same operation: the archived session stays
    /// archived and another new one is opened. Refused, never queued, unless
    /// the conversation is wholly at rest (see [`Core::check_switch`]) and
    /// the previous session's worker was seen to end: the core then knows no
    /// worker of it (the host ends it first, `Host::switch_harness`). An
    /// active goal is carried across: its next continuation is the new
    /// session's.
    /// Refused for the harness it is on (a new native session on the same
    /// harness is `renew_session`). Messages the previous harness refused
    /// before work (kept until its reset) are offered to the new session at
    /// once. The human is told why at the conversation's home. The caller
    /// makes sure a worker for `harness` can start (the entry refuses a
    /// harness it has no adapter for).
    /// `send_again`: originals of this conversation whose outcome on the
    /// previous harness is unknown (uncertain, kept for reconciliation or
    /// unanswered) that the decider asks to be sent again to the new session,
    /// as `resolve(.., SendAgain)` does, in the same operation; each must be
    /// one of those, or nothing changes. Nothing else of unknown outcome is
    /// sent again: what may have had effects is never replayed on its own.
    #[allow(clippy::too_many_arguments)]
    pub fn switch_harness(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        harness: HarnessName,
        by: Author,
        reason: String,
        seed: Option<String>,
        send_again: Vec<OriginalId>,
    ) -> Result<SessionId, CoreError> {
        let handoff = Handoff::with(seed);
        self.switch_handing(now, conversation, harness, by, reason, handoff, send_again)
    }

    /// [`Core::switch_harness`] with all that the new session is handed: what
    /// is not carried on is kept in this same operation, or nothing is.
    #[allow(clippy::too_many_arguments)]
    pub fn switch_handing(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        harness: HarnessName,
        by: Author,
        reason: String,
        handoff: Handoff,
        send_again: Vec<OriginalId>,
    ) -> Result<SessionId, CoreError> {
        self.run(now, |core| {
            let previous = core.check_switch(conversation, &harness, &reason, &send_again)?;
            core.previous_ended(&previous, "switched")?;
            let mut conv = core.conversation(conversation)?;
            conv.leave_out(handoff.left_out);
            let seed = handoff.seed;
            let from = conv.harness.clone().unwrap_or_else(|| HarnessName::new("none"));
            let notice = format!(
                "Harness switched from {from} to {harness}: this conversation continues in a new native session; the previous one is archived read-only. Reason: {reason}"
            );
            let sid = core.open_session(conv, harness, seed, None);
            // What the previous harness refused before work (its quota, its
            // load) waits for that harness's reset no more: it is offered to
            // the new session now, in order (no handover hold is in place:
            // `check_switch`).
            core.offer_retained(conversation, |_| true);
            for id in &send_again {
                core.force_phase(id, Phase::Queued);
            }
            core.notice_home(conversation, Vec::new(), notice);
            core.emit(EventKind::HarnessSelected {
                conversation: conversation.clone(),
                session: sid.clone(),
                previous: Some(previous),
                by: Some(by),
                reason: Some(reason),
                sent_again: send_again,
            });
            Ok(sid)
        })
    }

    /// Whether [`Core::switch_harness`] would take this switch now, apart
    /// from the previous worker's end (which the host observes next):
    /// the previous session when it would. Changes nothing. Refused as any
    /// session change is ([`Core::check_renew`]); for an empty reason, the
    /// harness it is on, and a `send_again` original that is not of this
    /// conversation and of unknown outcome. An active goal is carried
    /// across: its next continuation is the new session's.
    pub fn check_switch(
        &self,
        conversation: &ConversationId,
        harness: &HarnessName,
        reason: &str,
        send_again: &[OriginalId],
    ) -> Result<SessionId, CoreError> {
        let conv = self.conversation(conversation)?;
        for id in send_again {
            let o = self.original(id)?;
            if &o.conversation != conversation {
                return Err(CoreError::Rejected(format!(
                    "{id} is not of this conversation: nothing was switched"
                )));
            }
            if !matches!(
                o.phase,
                Phase::Uncertain { .. } | Phase::Reconciliation { .. } | Phase::Unanswered { .. }
            ) {
                return Err(CoreError::Rejected(format!(
                    "{id} is {}, not of unknown outcome: nothing was switched",
                    o.phase.name()
                )));
            }
        }
        let (Some(from), Some(_)) = (&conv.harness, &conv.session) else {
            return Err(CoreError::NoHarness(conversation.clone()));
        };
        if reason.trim().is_empty() {
            return Err(CoreError::Rejected(
                "a harness switch names its reason".into(),
            ));
        }
        if from == harness {
            return Err(CoreError::Rejected(format!(
                "the conversation is already on harness {from}: nothing was switched (a new session on the same harness is a renewal)"
            )));
        }
        self.check_change(&conv, "switched")
    }

    /// Whether [`Core::renew_session`] would take this renewal now, apart
    /// from the previous worker's end (which the host observes next): the
    /// previous session when it would. Changes nothing. Refused for an
    /// empty reason, and as any session change is: while the conversation
    /// is not wholly at rest (a turn live, a stop settling, a worker told
    /// to end and not seen to, a turn a lost worker left, an exposure no
    /// worker answered for, a check out, background work the harness
    /// reported) and while a handover holds it (its copy is frozen:
    /// nothing it holds moves). An active goal is carried across.
    pub fn check_renew(
        &self,
        conversation: &ConversationId,
        reason: &str,
    ) -> Result<SessionId, CoreError> {
        let conv = self.conversation(conversation)?;
        if conv.harness.is_none() || conv.session.is_none() {
            return Err(CoreError::NoHarness(conversation.clone()));
        }
        if reason.trim().is_empty() {
            return Err(CoreError::Rejected(
                "a session renewal names its reason".into(),
            ));
        }
        self.check_change(&conv, "renewed")
    }

    /// What every session change needs, a renewal and a switch alike: a
    /// bound conversation wholly at rest that no handover holds. The
    /// previous session when it may change. `verb`: what was not done.
    pub(super) fn check_change(
        &self,
        conv: &Conversation,
        verb: &str,
    ) -> Result<SessionId, CoreError> {
        let (Some(from), Some(previous)) = (conv.harness.clone(), conv.session.clone()) else {
            return Err(CoreError::NoHarness(conv.id.clone()));
        };
        if !self.handover_holds(&conv.id).is_empty() {
            return Err(CoreError::Rejected(format!(
                "a handover holds the conversation (its copy is frozen): nothing was {verb}"
            )));
        }
        self.at_rest(conv)?;
        if self.may_run(&conv.id) {
            return Err(CoreError::Rejected(format!(
                "{}: nothing was {verb}",
                self.waits_for(&conv.id)
            )));
        }
        if let Some(work) = self
            .links
            .get(&previous)
            .and_then(|l| l.background.as_ref())
            .filter(|b| !b.is_empty())
        {
            return Err(CoreError::Rejected(format!(
                "the {from} harness reports background work still running ({}): nothing was {verb}",
                work.join(", ")
            )));
        }
        Ok(previous)
    }

    /// No work goes to a new session, nothing is offered or sent again,
    /// while the previous session's worker may still run: a session changes
    /// only once the core knows no worker of the previous one (the host
    /// ends it and observes its end first, `Host::renew_session`,
    /// `Host::switch_harness`). Fails closed: a worker the core still
    /// accounts for, also one told to end whose end was not proven, refuses
    /// the change, and that worker stays accounted for until it ends.
    pub(super) fn previous_ended(&self, previous: &SessionId, verb: &str) -> Result<(), CoreError> {
        if self.links.contains_key(previous) {
            return Err(CoreError::Rejected(format!(
                "the worker of {previous} has not been seen to end: nothing was {verb}"
            )));
        }
        Ok(())
    }

    /// Renews the conversation's native session on the same harness, by an
    /// explicit, attributed decision: a new session at a new revision,
    /// seeded as a harness change is (the continuity seed when none is
    /// given), and the old one archived read-only. The way out of a native
    /// thread the provider no longer takes (one it refuses as a whole).
    /// Refused, never queued, unless the conversation is wholly at rest
    /// (see [`Core::check_renew`]) and the previous session's worker was
    /// seen to end: the core then knows no worker of it (the host ends it
    /// first, `Host::renew_session`). An active goal is carried across:
    /// its next continuation is the new session's. The human is told why
    /// at the conversation's home.
    pub fn renew_session(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
        reason: String,
        seed: Option<String>,
    ) -> Result<SessionId, CoreError> {
        self.renew_handing(now, conversation, by, reason, Handoff::with(seed))
    }

    /// [`Core::renew_session`] with all that the new session is handed: what
    /// is not carried on is kept in this same operation, or nothing is.
    pub fn renew_handing(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
        reason: String,
        handoff: Handoff,
    ) -> Result<SessionId, CoreError> {
        self.run(now, |core| {
            core.renew_told(conversation, by, reason, handoff, None)
        })
    }

    /// Whether the goal a session change carried, or a restart recovered,
    /// waits for the entry to account for what its journal holds
    /// ([`CoreConfig::ingress_gate`]).
    pub fn ingress_owed(&self, conversation: &ConversationId) -> bool {
        self.ingress_owed.contains(conversation)
    }

    /// The entry says that nothing of the conversation waits in its journal
    /// any more (every human message, a voice being written down included,
    /// and every Stop or pause before now is applied): the goal a session
    /// change carried, or a restart recovered, may go on, under the same check as any continuation
    /// (a human's message first, a Stop, a pause, a wait, the brake). The
    /// entry asks it in the same operation of the host's thread as it looks
    /// at its journal, so nothing it had then is overtaken.
    pub fn ingress_accounted(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.ingress_owed.remove(conversation);
            Ok(())
        })
    }

    /// Offers now, in order, what was refused before work for such a reason
    /// and waits for its time (no handover hold is in place: every session
    /// change checks that).
    pub(super) fn offer_retained(
        &mut self,
        conversation: &ConversationId,
        reasons: impl Fn(RefusalReason) -> bool,
    ) {
        let retained = self.state.originals.values().filter(|o| {
            &o.conversation == conversation
                && matches!(o.phase, Phase::RetainedUnsent { reason, .. } if reasons(reason))
        });
        let retained: Vec<OriginalId> = retained.map(|o| o.id.clone()).collect();
        for id in retained {
            self.force_phase(&id, Phase::Queued);
        }
    }

    /// The renewal itself, inside an operation: told at the conversation's
    /// home, or once at `reply` (where the human asked for it).
    fn renew_told(
        &mut self,
        conversation: &ConversationId,
        by: Author,
        reason: String,
        handoff: Handoff,
        reply: Option<ReturnAddress>,
    ) -> Result<SessionId, CoreError> {
        let previous = self.check_renew(conversation, &reason)?;
        self.previous_ended(&previous, "renewed")?;
        let mut conv = self.conversation(conversation)?;
        conv.leave_out(handoff.left_out);
        let harness = conv
            .harness
            .clone()
            .ok_or_else(|| CoreError::NoHarness(conversation.clone()))?;
        let sid = self.open_session(conv, harness, handoff.seed, None);
        // What the previous session refused is offered to the new one now. A
        // quota is the harness's, and this is the same one: it waits on.
        self.offer_retained(conversation, |r| r != RefusalReason::Quota);
        let text = format!(
            "Session renewed: this conversation continues in a new native session on the same harness; the previous one is archived read-only. Reason: {reason}"
        );
        match reply {
            Some(address) => {
                self.notice(Some(conversation), address, Vec::new(), text);
            }
            None => {
                self.notice_home(conversation, Vec::new(), text);
            }
        }
        self.emit(EventKind::SessionRenewed {
            conversation: conversation.clone(),
            previous,
            session: sid.clone(),
            by,
            reason,
            bound: None,
        });
        Ok(sid)
    }

    /// The paired human's `/renew [REASON]` (the caller verified `by`): the
    /// same renewal as [`Core::renew_session`], with the core's continuity
    /// seed, through the same session-change path (`Host::renew_or_tell`
    /// ends the previous worker first). Never queued: while it may not
    /// change (a turn runs, a stop still settles, no native session is bound
    /// yet, the previous worker may still run), nothing changes. Either way
    /// exactly one reply goes to `reply`, where the command came from, and
    /// nothing to the conversation's home.
    pub fn renew_or_tell(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
        reason: &str,
        reply: ReturnAddress,
    ) -> Result<bool, CoreError> {
        reply.surface.admitted()?;
        let reason = human_renew_reason(reason);
        self.run(now, |core| {
            match core.renew_told(
                conversation,
                by,
                reason,
                Handoff::default(),
                Some(reply.clone()),
            ) {
                Ok(_) => Ok(true),
                Err(e) => core
                    .tell_not_renewed(now, conversation, reply, e)
                    .map(|()| false),
            }
        })
    }

    /// Whether the item of this key renewed its session
    /// ([`crate::host::Host::renew_or_tell`]), recorded with the renewal: what
    /// else the item asked for is still owed after a crash.
    pub fn renewed_by(&self, key: &str) -> Result<bool, CoreError> {
        self.applied(&renewed_key(key))
    }

    /// Tells the human, at `reply`, why their `/renew` changed nothing,
    /// for a refusal of the session change (it may be sent again later);
    /// any other error is returned as it is.
    pub fn tell_not_renewed(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        reply: ReturnAddress,
        error: CoreError,
    ) -> Result<(), CoreError> {
        reply.surface.admitted()?;
        let why = match &error {
            CoreError::Busy(_) => {
                "a turn is running; send /renew again once it has ended".to_string()
            }
            CoreError::StillStopping(_, why) => {
                format!("{why}; send /renew again once it has stopped")
            }
            CoreError::NoHarness(_) => "this conversation has no native session yet".to_string(),
            CoreError::Rejected(why) => {
                let why = why.split(": nothing was renewed").next().unwrap_or(why);
                format!("{why}; send /renew again once it has ended")
            }
            _ => return Err(error),
        };
        self.run(now, |core| {
            let text = format!("Not renewed: {why}. Nothing was changed.");
            core.notice(Some(conversation), reply, Vec::new(), text);
            Ok(())
        })
    }

    /// Refuses a session change beside something that runs: a live turn or
    /// a stop still settling.
    fn at_rest(&self, conv: &Conversation) -> Result<(), CoreError> {
        self.still_stopping(conv)?;
        if self.live_turn_of(&conv.id).is_some() {
            return Err(CoreError::Busy(conv.id.clone()));
        }
        Ok(())
    }

    /// Opens a new session of this harness at the conversation's next
    /// revision, seeded (the continuity seed when none is given), archives
    /// the old one read-only and moves the goal to the new one, with its
    /// next continuation. `bound`: an archived session whose native one it
    /// goes on with, instead of a new one.
    pub(super) fn open_session(
        &mut self,
        mut conv: Conversation,
        harness: HarnessName,
        seed: Option<String>,
        bound: Option<&Session>,
    ) -> SessionId {
        let previous = conv
            .session
            .clone()
            .and_then(|s| self.state.sessions.get(&s).cloned());
        if let Some(mut old) = previous.clone() {
            old.state = SessionState::Archived;
            old.workspace = self.workspace(&conv.id);
            self.put_session(old.clone());
            self.close_attempts(&old.id);
            self.effect(Effect::End {
                session: old.id.clone(),
                restart: false,
            });
            self.links.remove(&old.id);
            self.failures.remove(&old.id);
        }
        conv.revision += 1;
        let sid = SessionId::new(format!("{}~{}", conv.id, conv.revision));
        let replaced = previous.as_ref().map(|p| p.id.clone());
        let seed = seed.or_else(|| previous.map(|p| archived_seed(&p)));
        self.put_session(Session {
            id: sid.clone(),
            conversation: conv.id.clone(),
            harness: harness.clone(),
            native_session: bound.and_then(|b| b.native_session.clone()),
            revision: conv.revision,
            state: SessionState::Opening,
            seed,
            harness_version: None,
            identity: None,
            external_writes: false,
            relocating_to: None,
            compacted: bound.and_then(|b| b.compacted),
            transcript: bound.and_then(|b| b.transcript.clone()),
            workspace: None,
            bound_after: bound.and(replaced).map(|session| BoundAfter {
                session,
                at: self.now,
            }),
            restorations: bound.map_or_else(Vec::new, |b| b.restorations.clone()),
            not_restored: bound.and_then(|b| b.not_restored.clone()),
            guide: None,
            lost: false,
        });
        conv.harness = Some(harness);
        conv.session = Some(sid.clone());
        let id = conv.id.clone();
        self.put_conversation(conv);
        if let Some(mut g) = self.state.goals.get(&id).cloned() {
            let before = g.revision;
            g.session = sid.clone();
            g.revision += 1;
            g.updated_at = self.now;
            // What binds the goal at its revision moves with it: a wake no
            // turn took yet is still owed, a brake still holds. (A pause, a
            // wait, a refusal's retry and a Stop are not of the revision.)
            if let Some(w) = g.woken.as_mut().filter(|w| w.revision == before) {
                w.revision = g.revision;
            }
            if let Some(b) = g.braked.as_mut().filter(|b| b.revision == before) {
                b.revision = g.revision;
            }
            let active = g.status == GoalStatus::Active;
            self.put_goal(g);
            // The previous worker's stop hook went with it: nothing else
            // would ask for the goal's next continuation, so the core takes
            // it up once the new session is idle (`resume_goal_turn`), once,
            // after what is queued and under the same check as any
            // continuation (a human's message first, a wait, a brake, a
            // Stop). A step that ended uncertain still waits for a human.
            // An entry with a journal may hold the human's message (its
            // voice still being written down) or a Stop the core has not seen
            // yet: the goal waits for the entry to account for them first.
            if active {
                if self.config.ingress_gate {
                    self.ingress_owed.insert(id.clone());
                }
                self.arm_resume(&id);
            }
        }
        // One kept for a project starts when it has work (`wake_child`).
        if !self.state.is_child(&id) {
            self.start_worker(&sid);
        }
        sid
    }

    /// Sets the conversations this one may consult, from signed membership
    /// (F7: never a static list).
    pub fn set_reachable(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        reachable: Vec<ConversationId>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let mut conv = core.conversation(conversation)?;
            conv.reachable = reachable;
            core.put_conversation(conv);
            Ok(())
        })
    }

    /// Records the surface a conversation lives on, from its host's
    /// configuration (see [`Conversation::home_surface`]).
    pub fn set_home_surface(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        surface: Surface,
    ) -> Result<(), CoreError> {
        surface.admitted()?;
        self.run(now, |core| {
            let mut conv = core.conversation(conversation)?;
            if conv.home_surface != Some(surface) {
                conv.home_surface = Some(surface);
                core.put_conversation(conv);
            }
            Ok(())
        })
    }

    /// Whether the conversation is an arbiter, as its owner configures it.
    pub fn set_arbiter(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        arbiter: bool,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let mut conv = core.conversation(conversation)?;
            if conv.arbiter != arbiter {
                conv.arbiter = arbiter;
                core.put_conversation(conv);
            }
            Ok(())
        })
    }

    // ---- stop (C8) ------------------------------------------------------

    /// The human stops one conversation: its running turn is interrupted
    /// (natively or by the proven equivalent), its goal is paused durably,
    /// nothing new starts until [`Core::resume`], and the human is told.
    /// Other conversations are untouched.
    pub fn stop(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: &Author,
    ) -> Result<(), CoreError> {
        self.stop_from(now, conversation, by, None)
    }

    /// [`Core::stop`], with what the door it came through said of `by`.
    pub fn stop_from(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: &Author,
        evidence: Option<AuthorEvidence>,
    ) -> Result<(), CoreError> {
        self.stop_said(now, conversation, by, evidence, true)
    }

    /// The Stop that a conversation moved here with ([`Core::stopped_with`]),
    /// given by its journal too: whoever gave it knows, and nothing is said,
    /// also while the worker that just started was not asked yet.
    pub fn stop_moved(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: &Author,
    ) -> Result<(), CoreError> {
        self.stop_said(now, conversation, by, None, false)
    }

    fn stop_said(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: &Author,
        evidence: Option<AuthorEvidence>,
        say: bool,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let mut conv = core.conversation(conversation)?;
            conv.fence = Some(core.state.counter);
            core.put_conversation(conv.clone());
            let family = core.family(conversation);
            // A chain begun here loses its human authority now, in the stop's
            // own write: a result that arrives later (also after resume)
            // never sends the next hop (#1634).
            let chains: Vec<_> = core
                .state
                .consultations
                .values()
                .filter(|c| family.contains(&c.from) && !c.chain_revoked)
                .cloned()
                .collect();
            for mut c in chains {
                c.chain_revoked = true;
                core.put_consultation(c);
            }
            if conv.stop.is_none() {
                conv.stop = Some(StopRecord {
                    by: by.clone(),
                    evidence,
                    at: core.now,
                    confirmed_at: None,
                    said: false,
                    resume: None,
                    paused_goal: None,
                });
                core.put_conversation(conv.clone());
                core.emit(EventKind::StopChanged {
                    conversation: conversation.clone(),
                    stopped: true,
                    by: Some(by.clone()),
                    evidence,
                });
            } else if let Some(stop) = conv.stop.as_mut().filter(|s| s.resume.is_some()) {
                stop.resume = None;
                core.put_conversation(conv.clone());
            }
            let active = core
                .state
                .goals
                .get(conversation)
                .is_some_and(|g| g.status == GoalStatus::Active);
            if by.is_human() {
                core.hold_again(conversation, by);
            }
            core.pause_goal_inner(conversation, by);
            if active {
                // The goal this Stop paused: its Resume resumes it too.
                let mut conv = core.conversation(conversation)?;
                let revision = core.state.goals.get(conversation).map(|g| g.revision);
                if let Some(stop) = conv.stop.as_mut() {
                    stop.paused_goal = revision;
                    core.put_conversation(conv);
                }
            }
            for id in &family {
                core.stop_work(id);
            }
            // "Stopped" is said only once the stop is confirmed (pump).
            if say && core.family_runs(conversation) {
                core.say_stopped_again(conversation);
                core.notice_home(
                    conversation,
                    Vec::new(),
                    "Stopping: the current turn has been asked to stop.".into(),
                );
            }
            Ok(())
        })
    }

    /// Ends what a conversation that was just stopped runs and was to run.
    fn stop_work(&mut self, id: &ConversationId) {
        // What it asked for and was not started yet never starts.
        self.withdraw_topics(id);
        self.drop_given_again(id);
        // A check out for its goal's wait is part of what may still run.
        self.cancel_checks(id);
        let session = self.state.conversations.get(id).cloned();
        if let Some(t) = self.live_turn_of(id) {
            self.request_interrupt(&t, InterruptReason::Human);
        } else if let Some(sid) = session.and_then(|c| c.session) {
            // A request to continue that waits for a look: refused now.
            self.release_held(&sid, "it was stopped before the guide was looked at");
        }
    }

    /// Refuses what would go on beside something that was stopped and may run.
    fn still_stopping(&self, conv: &Conversation) -> Result<(), CoreError> {
        // Also one that was confirmed: what may run now came after that.
        if conv.stop.is_some() && self.family_runs(&conv.id) {
            let why = self.waits_for(&conv.id);
            return Err(CoreError::StillStopping(conv.id.clone(), why));
        }
        Ok(())
    }

    /// A stopped conversation is resumed (an operator's resume, whose actor
    /// the core does not know): [`Core::resume_as`] with the Stop's author.
    pub fn resume(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<(), CoreError> {
        let by = self
            .state
            .conversations
            .get(conversation)
            .and_then(|c| c.stop.as_ref())
            .map(|s| s.by.clone());
        match by {
            Some(by) => {
                self.resume_from(now, conversation, by, Some(AuthorEvidence::Presumed), None)
            }
            None => self.run(now, |core| {
                let conv = core.conversation(conversation)?;
                core.still_stopping(&conv)
            }),
        }
    }

    /// `by` resumes a stopped conversation. A goal this Stop paused (and
    /// nobody paused again since) is resumed with it, recorded as `by`'s, and
    /// goes on as a resumed goal does; a goal paused apart from the Stop, or
    /// changed since, stays as it is. Refused until the stop is confirmed:
    /// what was stopped may still run.
    pub fn resume_as(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
    ) -> Result<(), CoreError> {
        self.resume_from(now, conversation, by, None, None)
    }

    /// `asked`: when they asked for it; none: now.
    pub(crate) fn resume_from(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
        evidence: Option<AuthorEvidence>,
        asked: Option<Order>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.still_stopping(&core.conversation(conversation)?)?;
            core.resumed(conversation, asked);
            let mut conv = core.conversation(conversation)?;
            if let Some(stop) = conv.stop.take() {
                core.found.remove(conversation);
                let session = conv.session.clone();
                let restarted = core.workers_again(conversation);
                conv.automatic = crate::model::Automatic::default();
                core.put_conversation(conv);
                if !restarted
                    && let Some(sid) = session.as_ref()
                    && core.failures.get(sid).is_some_and(|f| f.retry_at.is_some())
                {
                    core.retry_open(sid);
                }
                core.emit(EventKind::StopChanged {
                    conversation: conversation.clone(),
                    stopped: false,
                    by: Some(by.clone()),
                    evidence,
                });
                let ours = core.state.goals.get(conversation).is_some_and(|g| {
                    g.status == GoalStatus::Paused && Some(g.revision) == stop.paused_goal
                });
                if ours {
                    core.resume_goal_inner(conversation, by);
                }
            }
            Ok(())
        })
    }

    /// For an entry that has no answer to give the human who asked: tells a
    /// resume by `by` that was refused ([`Core::resume_as`]) in the
    /// conversation. One that only a new worker holds up, with nothing seen at
    /// work, is not refused but done once that one confirms. If work is seen
    /// before that, it stands, and whoever asks again is told so.
    ///
    /// `asked`: when they wrote it; none: now. It ends the Stop, and takes the
    /// conversation out of a pause of everything ordered before that, not of
    /// one ordered after it.
    pub fn resume_or_tell(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
        asked: Option<Order>,
    ) -> Result<(), CoreError> {
        let again = by.clone();
        self.run(now, |core| match core.resume_from(now, conversation, by, None, asked) {
            Err(CoreError::StillStopping(id, why)) => {
                // One that waits already is told so, and this one counts too.
                let kept = core.resume_kept(&id);
                let later = core.resumes_later(&id, &again);
                if kept || later {
                    core.resumed(&id, asked);
                }
                if later && !kept {
                    return Ok(());
                }
                let text = if kept {
                    format!("Not resumed yet: {why}. You already asked: I resume it once it has stopped.")
                } else {
                    format!("Not resumed: {why}. I tell you when it has stopped; resume it then.")
                };
                if core.notice_home(&id, Vec::new(), text) {
                    if !kept {
                        core.say_stopped_again(&id);
                    }
                    Ok(())
                } else {
                    Err(CoreError::StillStopping(id, why))
                }
            }
            result => result,
        })
    }

    /// The human interrupts the turn that was running when they asked
    /// (`asked_at`), so that what they say next is answered next: that turn
    /// alone, as the old engine interrupts only the run selected at ingress
    /// (`SabioAstra` r6 #1797-2). Nothing is stopped or paused, no Resume is
    /// needed or consumed, and a Stop of the conversation, earlier or later,
    /// stays as it is. A turn that started after `asked_at` is not the one
    /// the human meant and runs on. Returns whether a turn was asked to stop.
    pub fn interrupt_turn(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        asked_at: Timestamp,
    ) -> Result<bool, CoreError> {
        self.run(now, |core| {
            core.conversation(conversation)?;
            let Some(t) = core.live_turn_of(conversation) else {
                return Ok(false);
            };
            if t.started_at > asked_at {
                return Ok(false);
            }
            core.request_interrupt(&t, InterruptReason::Human);
            Ok(true)
        })
    }

    // ---- goals ----------------------------------------------------------

    /// Sets the goal of a conversation's current session.
    pub fn set_goal(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        objective: String,
        by: Author,
    ) -> Result<GoalView, CoreError> {
        self.run(now, |core| {
            core.outside_input(conversation, &by);
            core.set_goal_inner(conversation, objective, by)
        })
    }

    pub(super) fn set_goal_inner(
        &mut self,
        conversation: &ConversationId,
        objective: String,
        by: Author,
    ) -> Result<GoalView, CoreError> {
        let conv = core_conv(self, conversation)?;
        let session = conv
            .session
            .clone()
            .ok_or_else(|| CoreError::NoHarness(conversation.clone()))?;
        let previous = self.state.goals.get(conversation).cloned();
        if let Some(previous) = &previous {
            self.keep_goal_of_steps(conversation, &previous.objective);
        }
        let goal = Goal {
            conversation: conversation.clone(),
            session,
            objective,
            revision: previous.as_ref().map_or(1, |g| g.revision + 1),
            status: GoalStatus::Active,
            paused_by: None,
            budget: previous.as_ref().and_then(|g| g.budget),
            accounting: previous.as_ref().map_or(Spend::default(), |g| g.accounting),
            native_goal_ref: previous.and_then(|g| g.native_goal_ref),
            updated_by: by,
            updated_at: self.now,
            decided_at: Some(self.now),
            braked: None,
            waiting: None,
            woken: None,
        };
        let view = goal_view(Some(&goal));
        self.put_goal(goal.clone());
        self.emit(EventKind::GoalChanged {
            conversation: conversation.clone(),
            revision: goal.revision,
            by: Some(goal.updated_by.clone()),
        });
        self.sync_goal(&goal.session);
        self.became_eligible(conversation, "the goal was set", None);
        Ok(view)
    }

    /// Another goal takes the place of this one: its steps whose end nobody
    /// knows, or that still run, keep what they were for.
    fn keep_goal_of_steps(&mut self, conversation: &ConversationId, objective: &str) {
        let open = |t: &&Turn| {
            let cut = matches!(
                &t.state,
                TurnState::Finished { result, .. } if *result == TurnResult::Uncertain
            );
            &t.conversation == conversation
                && matches!(t.kind, TurnKind::Continuation { .. })
                && t.replaced_goal.is_none()
                && (cut || t.is_live())
        };
        let steps: Vec<Turn> = self.state.turns.values().filter(open).cloned().collect();
        for mut turn in steps {
            turn.replaced_goal = Some(objective.to_string());
            self.put_turn(turn);
        }
    }

    /// Pauses the goal. The pause is durable: it survives restart and the
    /// expiry of any lease.
    pub fn pause_goal(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: &Author,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.conversation(conversation)?;
            core.pause_goal_inner(conversation, by);
            Ok(())
        })
    }

    /// A person pauses again, or stops, a conversation whose goal they had
    /// paused: that pause is as of now, and no earlier word of theirs lifts
    /// it. False when no pause of a person's is there.
    fn hold_again(&mut self, conversation: &ConversationId, by: &Author) -> bool {
        let g = self.state.goals.get(conversation).cloned();
        let Some(mut g) = g.filter(Goal::paused_by_person) else {
            return false;
        };
        g.paused_by = Some(by.clone());
        g.updated_by = by.clone();
        g.updated_at = self.now;
        self.put_goal(g);
        true
    }

    pub(super) fn pause_goal_inner(&mut self, conversation: &ConversationId, by: &Author) {
        if let Some(mut g) = self.state.goals.get(conversation).cloned() {
            if g.status == GoalStatus::Active {
                g.status = GoalStatus::Paused;
                g.waiting = None;
                g.paused_by = Some(by.clone());
                g.revision += 1;
                g.updated_by = by.clone();
                g.updated_at = self.now;
                let (session, revision) = (g.session.clone(), g.revision);
                self.put_goal(g);
                self.emit(EventKind::GoalChanged {
                    conversation: conversation.clone(),
                    revision,
                    by: Some(by.clone()),
                });
                self.sync_goal(&session);
            }
        }
    }

    /// Resumes a goal that is paused, or that the loop brake stopped.
    pub fn resume_goal(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            // The brake is read before the human's input lifts it.
            let input = by.clone();
            core.resume_goal_inner(conversation, by);
            core.outside_input(conversation, &input);
            Ok(())
        })
    }

    /// A goal that is paused, waits or was braked goes on, at a new
    /// revision; true when it changed. Whoever resumes it (the human, or the
    /// session itself, which manages its own goal: Nicolás, 2026-12-22).
    pub(super) fn resume_goal_inner(&mut self, conversation: &ConversationId, by: Author) -> bool {
        let Some(mut g) = self.state.goals.get(conversation).cloned() else {
            return false;
        };
        // The conversation's brake holds the goal too, marked on it or not
        // (a session's resume or replacement takes the marker and keeps the
        // spent counters).
        let brake = self.brake_holds(conversation);
        let braked = g.braked.take().is_some() || brake;
        let waited = g.waiting.take();
        let paused = g.status == GoalStatus::Paused;
        let dormant = self.may_not_run(&g);
        if !(paused || (g.status == GoalStatus::Active && (braked || waited.is_some() || dormant)))
        {
            return false;
        }
        let evidence = if matches!(by, Author::Human { .. }) {
            "a person resumed the goal"
        } else {
            "the session resumed the goal"
        };
        g.status = GoalStatus::Active;
        g.paused_by = None;
        g.revision += 1;
        g.updated_by = by.clone();
        g.updated_at = self.now;
        g.decided_at = Some(self.now);
        let (session, revision) = (g.session.clone(), g.revision);
        self.put_goal(g);
        self.emit(EventKind::GoalChanged {
            conversation: conversation.clone(),
            revision,
            by: Some(by),
        });
        self.sync_goal(&session);
        if waited.is_some() {
            self.cancel_checks(conversation);
        }
        let waited = waited.map(|w| w.reason);
        self.became_eligible(conversation, evidence, waited.as_deref());
        true
    }

    /// The one rule for every transition that makes a goal eligible to go on
    /// (set, replaced, resumed from a pause, a wait or the brake; by the human
    /// or the session, with a turn running or not): the goal's one stored
    /// wake is armed, so the core continues it once the conversation may run
    /// (after the running turn, after a Resume of a stopped conversation,
    /// after a restart). A stop hook that asks first takes the wake
    /// (`native`), and the core waits a grace after a turn ends for it, so the
    /// goal goes on exactly once either way. The core's continuation still
    /// passes the pre-continuation check: a spent brake, a step kept for
    /// reconciliation or a refusal's backoff hold it as before. A goal that
    /// `waited` is told why it had waited; any other gets the plain
    /// continuation.
    fn became_eligible(
        &mut self,
        conversation: &ConversationId,
        evidence: &str,
        waited: Option<&str>,
    ) {
        self.oblige(conversation, evidence, waited.unwrap_or(""), self.now, true);
        if waited.is_none()
            && let Some(mut g) = self.state.goals.get(conversation).cloned()
            && let Some(w) = g.woken.as_mut().filter(|w| w.revision == g.revision)
        {
            w.eligible = true;
            self.put_goal(g);
        }
    }

    /// Shows a change the session made to its own goal in the conversation,
    /// once, in the change's own write: visibility is the control.
    fn show_goal_change(&mut self, conversation: &ConversationId, what: &str) {
        let Some(g) = self.state.goals.get(conversation) else {
            return;
        };
        let text = format!(
            "The session {what} the goal (revision {}). Objective: {}",
            g.revision, g.objective
        );
        self.notice_home(conversation, Vec::new(), text);
    }

    /// The conversation's goal, as stored (also a paused or completed one).
    pub fn goal(&self, conversation: &ConversationId) -> Option<&Goal> {
        self.state.goals.get(conversation)
    }

    /// A person's goal command from a surface (`/goal`, `/goal pause|resume|clear`,
    /// `/goal OBJECTIVE`), applied as that person (`by`, verified by the
    /// entry). Setting a goal starts it, as resuming one does: the core
    /// continues it once the conversation may run. Returns what it did and
    /// what the person needs to know about it, for the answer.
    pub fn human_goal(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        op: HumanGoal,
        by: Author,
    ) -> Result<GoalReport, CoreError> {
        self.run(now, |core| {
            core.conversation(conversation)?;
            let before = core.state.goals.get(conversation).cloned();
            let status = before.as_ref().map(|g| g.status);
            let change = match op {
                HumanGoal::Show => match status {
                    Some(GoalStatus::Active | GoalStatus::Paused) => GoalChange::Shown,
                    _ => GoalChange::NoGoal,
                },
                HumanGoal::Set(objective) => {
                    core.set_goal(now, conversation, objective, by.clone())?;
                    GoalChange::Set
                }
                HumanGoal::Pause => match status {
                    Some(GoalStatus::Active) => {
                        core.pause_goal(now, conversation, &by)?;
                        GoalChange::Paused
                    }
                    Some(GoalStatus::Paused) => {
                        // An explicit pause during a Stop detaches the goal
                        // from that Stop: its Resume no longer resumes it.
                        // And one somebody else paused is theirs from now on:
                        // it does not go on when that other one lets go.
                        let mut conv = core.conversation(conversation)?;
                        let held = conv.stop.as_ref().is_some_and(|s| s.paused_goal.is_some());
                        let theirs = (before.as_ref().and_then(|g| g.paused_by.as_ref()))
                            .is_some_and(Author::is_human);
                        if held {
                            if let Some(stop) = conv.stop.as_mut() {
                                stop.paused_goal = None;
                            }
                            core.put_conversation(conv);
                        }
                        if held || !theirs {
                            if let Some(mut g) = core.state.goals.get(conversation).cloned() {
                                g.paused_by = Some(by.clone());
                                g.updated_by = by.clone();
                                g.updated_at = core.now;
                                g.revision += 1;
                                let (session, revision) = (g.session.clone(), g.revision);
                                core.put_goal(g);
                                core.emit(EventKind::GoalChanged {
                                    conversation: conversation.clone(),
                                    revision,
                                    by: Some(by),
                                });
                                core.sync_goal(&session);
                            }
                            GoalChange::Paused
                        } else {
                            // Theirs already, and said again: as of now.
                            core.hold_again(conversation, &by);
                            GoalChange::NotActive
                        }
                    }
                    _ => GoalChange::NoGoal,
                },
                // The human's resume releases whatever holds the goal: a
                // pause, the brake (its counters are started again) or a
                // wait, whatever the goal's status says. Only a goal nothing
                // holds is not paused.
                HumanGoal::Resume => {
                    let brake = core.brake_holds(conversation);
                    let lifted = before.as_ref().is_some_and(|g| {
                        g.status == GoalStatus::Paused
                            || (g.status == GoalStatus::Active
                                && (brake
                                    || g.braked.is_some()
                                    || g.waiting.is_some()
                                    || core.may_not_run(g)))
                    });
                    match status {
                        Some(GoalStatus::Active | GoalStatus::Paused) if lifted => {
                            core.resume_goal(now, conversation, by)?;
                            GoalChange::Resumed
                        }
                        Some(GoalStatus::Active) => GoalChange::NotPaused,
                        _ => GoalChange::NoGoal,
                    }
                }
                HumanGoal::Clear => match status {
                    Some(GoalStatus::Active | GoalStatus::Paused) => {
                        core.outside_input(conversation, &by);
                        core.cancel_checks(conversation);
                        core.clear_goal_inner(conversation, by);
                        GoalChange::Cleared
                    }
                    _ => GoalChange::NoGoal,
                },
            };
            let goal = core.state.goals.get(conversation).cloned();
            let stopped = core
                .state
                .conversations
                .get(conversation)
                .is_some_and(|c| c.stop.is_some());
            let running = core.live_turn_of(conversation).is_some();
            let braked = goal
                .as_ref()
                .is_some_and(|g| g.status == GoalStatus::Active)
                && core.brake_holds(conversation);
            let dormant = goal.as_ref().is_some_and(|g| core.never_ran(g));
            let away = (goal.as_ref()).is_some_and(|g| core.link(&g.session).descriptor.is_none());
            let goes_on = !braked
                && !dormant
                && goal
                    .as_ref()
                    .is_some_and(|g| g.status == GoalStatus::Active && g.waiting.is_none())
                && (core.resume.contains_key(conversation)
                    || goal.as_ref().and_then(|g| g.woken.as_ref()).is_some());
            let for_another = core.acts_for(conversation, None).is_some();
            Ok(GoalReport {
                change,
                goal,
                stopped,
                running,
                braked,
                goes_on,
                dormant,
                away,
                for_another,
            })
        })
    }

    pub(super) fn clear_goal_inner(
        &mut self,
        conversation: &ConversationId,
        by: Author,
    ) -> GoalView {
        if let Some(mut g) = self.state.goals.get(conversation).cloned() {
            g.status = GoalStatus::Complete;
            g.waiting = None;
            g.revision += 1;
            g.updated_by = by.clone();
            g.updated_at = self.now;
            let (session, revision) = (g.session.clone(), g.revision);
            self.put_goal(g);
            self.emit(EventKind::GoalChanged {
                conversation: conversation.clone(),
                revision,
                by: Some(by),
            });
            self.sync_goal(&session);
        }
        goal_view(self.state.goals.get(conversation))
    }

    /// Mirrors the goal into a harness that declares a native goal.
    pub(crate) fn sync_goal(&mut self, sid: &SessionId) {
        let link = self.link(sid);
        if !link.opened || link.caps().native_goal.is_none() {
            return;
        }
        let Some(s) = self.state.sessions.get(sid) else {
            return;
        };
        let goal = goal_view(self.state.goals.get(&s.conversation));
        self.send(sid, Request::GoalSync { goal });
    }

    /// The pre-continuation check (B4): continue only with the current goal
    /// revision, no pause, nothing stopped, held or fenced, no turn running
    /// and no human original pending — which goes first.
    pub(crate) fn continuation_check(
        &self,
        sid: &SessionId,
        goal_revision: u64,
    ) -> Result<(), ContinuationRefusal> {
        let session = self
            .state
            .sessions
            .get(sid)
            .ok_or(ContinuationRefusal::Held)?;
        let conv = self
            .state
            .conversations
            .get(&session.conversation)
            .ok_or(ContinuationRefusal::Held)?;
        if self.stopped(&conv.id)
            || self.paused(&conv.id)
            || self.ingress_owed.contains(&conv.id)
            || session.state != SessionState::Open
            || self.link(sid).leaving().is_some()
            || conv.session.as_ref() != Some(sid)
            || self.held(&conv.id, sid)
        {
            return Err(ContinuationRefusal::Held);
        }
        let goal = self
            .state
            .goals
            .get(&conv.id)
            .ok_or(ContinuationRefusal::NoGoal)?;
        if goal.status != GoalStatus::Active {
            return Err(ContinuationRefusal::NotActive);
        }
        if goal.revision != goal_revision {
            return Err(ContinuationRefusal::StaleRevision);
        }
        if goal.waiting.is_some() {
            return Err(ContinuationRefusal::Waiting);
        }
        let pending = self.state.originals.values().any(|o| {
            o.conversation == conv.id
                && (o.author.is_human() || o.refers_to.is_some())
                && matches!(
                    o.phase,
                    Phase::Queued | Phase::Submitting | Phase::RetainedUnsent { .. }
                )
        });
        if pending {
            return Err(ContinuationRefusal::PendingHumanOriginal);
        }
        if self.live_turn(sid).is_some() {
            return Err(ContinuationRefusal::Busy);
        }
        // The goal's wait binds a stop hook as it binds the core's own resume
        // (#1823, design §10.1 as corrected by SabioAstra r3): a human or
        // reconciliation wait, and an explicit future provider reset. The
        // core's own backoff after a refusal without a reset is not the
        // hook's wait (it may take over), unless routine attention ran since
        // the refusal: routine work never authorizes an early retry.
        match self.history_wait(&conv.id) {
            HistoryWait::Human => return Err(ContinuationRefusal::Waiting),
            HistoryWait::Retry {
                due,
                explicit,
                routine,
                ..
            } if due > self.now && (explicit || routine) => {
                return Err(ContinuationRefusal::Waiting);
            }
            _ => {}
        }
        if goal
            .braked
            .as_ref()
            .is_some_and(|b| b.revision == goal_revision)
            || self.loop_braked(conv)
        {
            return Err(ContinuationRefusal::Braked);
        }
        Ok(())
    }

    pub(crate) fn on_continuation_request(
        &mut self,
        sid: &SessionId,
        request: RequestId,
        goal_revision: u64,
    ) {
        // With the harness's background work pending the goal waits for its
        // end instead of continuing.
        // After a cut the goal's next turn is the core's own, which says so.
        let checked = self
            .continuation_check(sid, goal_revision)
            .and_then(|()| self.background_check(sid))
            .and_then(|()| self.no_cut_to_tell(sid))
            .and_then(|()| self.follows_first(sid))
            .and_then(|()| self.crosses_first(sid));
        let decision = match checked {
            Ok(()) => {
                let Some(session) = self.state.sessions.get(sid).cloned() else {
                    return;
                };
                // The stop hook asked: the core need not resume this goal.
                self.resume.remove(&session.conversation);
                self.native_took_wake(&session.conversation, goal_revision);
                let turn = TurnId::new(self.next_id("t"));
                let trial = self.trial_starts(&session.conversation);
                let speaks_to = self.goes_on_for(&session.conversation);
                let work = self.work(&session.conversation, &[]);
                let (of, project) = self.project_for_turn(sid, &session.conversation, &work);
                self.put_turn(Turn {
                    id: turn.clone(),
                    session: sid.clone(),
                    conversation: session.conversation.clone(),
                    kind: TurnKind::Continuation { goal_revision },
                    originals: Vec::new(),
                    state: TurnState::Running,
                    started_at: self.now,
                    deadline: self.turn_deadline(),
                    clock: TurnClock::at(self.listened),
                    interrupt_requested: None,
                    rest_requested: None,
                    progress: Vec::new(),
                    consultations: Vec::new(),
                    stopped_early: None,
                    refused: Vec::new(),
                    unread: Vec::new(),
                    read: Vec::new(),
                    heard: Vec::new(),
                    messages: 0,
                    project: of,
                    unguided: None,
                    project_line: None,
                    status_line: None,
                    compacting: None,
                    trial,
                    for_another: false,
                    replaced_goal: None,
                    for_pause: false,
                    closed: false,
                    speaks_to: Some(speaks_to),
                    took_unsaid: false,
                });
                self.count_continuation(&session.conversation, &turn);
                self.emit(EventKind::TurnStarted {
                    turn: turn.clone(),
                    conversation: session.conversation.clone(),
                });
                // A grant reaches the harness at once: so does the block.
                let continuity = self.continuity_with(sid, &turn, false);
                self.continuity_prepared(sid, &turn);
                // An older adapter would drop it: the next prepared turn says it.
                let reads = self.link(sid).descriptor;
                let note = if reads.is_some_and(|d| d.contract.reads_notes()) {
                    let aloud = self.heard_note(sid, &session.conversation, &turn, None);
                    let off = self.taken_off_note(&session.conversation, &turn);
                    let aloud = aloud.map(|note| format!("\n{note}"));
                    let notes: Vec<String> = aloud.into_iter().chain(off).collect();
                    (!notes.is_empty()).then(|| notes.concat())
                } else {
                    None
                };
                ContinuationDecision::Continue {
                    turn,
                    continuity,
                    project,
                    note,
                }
            }
            Err(reason) => {
                if reason == ContinuationRefusal::Braked
                    && let Some(s) = self.state.sessions.get(sid).cloned()
                {
                    self.pause_spent(&s.conversation);
                }
                ContinuationDecision::Refuse { reason }
            }
        };
        if let Some(s) = self.state.sessions.get(sid) {
            let conversation = s.conversation.clone();
            self.emit(EventKind::ContinuationDecided {
                conversation,
                decision: match &decision {
                    ContinuationDecision::Continue { .. } => "continue".into(),
                    ContinuationDecision::Refuse { reason } => format!("{reason:?}"),
                },
            });
        }
        self.send(sid, Request::Continuation { request, decision });
    }

    /// At a stop hook's request: a session that is not in its place goes
    /// there first, and the core resumes the goal after it.
    fn follows_first(&mut self, sid: &SessionId) -> Result<(), ContinuationRefusal> {
        let session = self.state.sessions.get(sid);
        let Some(id) = session.map(|s| s.conversation.clone()) else {
            return Ok(());
        };
        if self.in_place(sid) {
            return Ok(());
        }
        self.arm_resume(&id);
        Err(ContinuationRefusal::Held)
    }

    /// Whether the goal's next turn has nothing to say of a cut one.
    fn no_cut_to_tell(&self, sid: &SessionId) -> Result<(), ContinuationRefusal> {
        let session = self.state.sessions.get(sid);
        if session.is_some_and(|s| self.cut_untold(&s.conversation)) {
            return Err(ContinuationRefusal::Waiting);
        }
        Ok(())
    }

    /// Whether the conversation's last turn was cut, whoever asked for it, so
    /// that the goal's next one says it: once, for that one is then the last.
    /// A turn refused before any work and one of routine attention that ended
    /// well are looked through: the goal was told nothing by them.
    pub(crate) fn cut_untold(&self, conversation: &ConversationId) -> bool {
        self.last_cut(conversation).is_some()
    }

    /// The cut turn that [`Self::cut_untold`] is about.
    fn last_cut(&self, conversation: &ConversationId) -> Option<&Turn> {
        let cut = |t: &Turn| match &t.state {
            TurnState::Finished { result, .. } => match result {
                TurnResult::Uncertain => Some(true),
                // A step of the goal: a message is given again, and says it.
                TurnResult::Interrupted { .. } if t.cut_by_pause() => Some(t.originals.is_empty()),
                TurnResult::RefusedBeforeWork { .. } => None,
                _ if self.routine_only(t) => None,
                _ => Some(false),
            },
            _ => None,
        };
        (self.state.turns.values())
            .filter(|t| &t.conversation == conversation)
            .filter_map(|t| Some((t, cut(t)?)))
            .max_by_key(|(t, _)| (t.started_at, &t.id))
            .and_then(|(t, cut)| cut.then_some(t))
    }

    /// Whether the active goal goes on with nobody writing: it does not wait,
    /// and no stop, hold, brake or cut keeps it.
    pub(crate) fn goal_goes_on(&self, conversation: &ConversationId) -> bool {
        let goal = self.state.goals.get(conversation);
        let conv = self.state.conversations.get(conversation);
        goal.is_some_and(|g| {
            g.status == GoalStatus::Active && g.waiting.is_none() && g.braked.is_none()
        }) && conv.is_some_and(|c| {
            !self.stopped(&c.id)
                && !self.paused(&c.id)
                && c.session.as_ref().is_some_and(|s| !self.held(&c.id, s))
        }) && !self.brake_holds(conversation)
            && !self.cuts_stop(conversation)
    }

    /// The goals that go on by themselves here after a cut step, which an
    /// entry from before that leaves waiting for the person's next message
    /// (the rollback notes).
    pub fn goals_after_a_cut_step(&self) -> Vec<ConversationId> {
        let waits = |c: &&ConversationId| {
            self.goal_goes_on(c)
                && (self.last_cut(c))
                    .is_some_and(|t| matches!(t.kind, TurnKind::Continuation { .. }))
        };
        self.state.goals.keys().filter(waits).cloned().collect()
    }

    // ---- goal resume ----------------------------------------------------

    /// An active goal nobody set or resumed since the core runs goals on
    /// harnesses with no stop hook, on such a one: it was never going on, and
    /// a new release does not start it. Somebody does, by resuming it.
    fn never_ran(&self, g: &Goal) -> bool {
        g.status == GoalStatus::Active
            && g.decided_at.is_none()
            && self
                .link(&g.session)
                .descriptor
                .is_some_and(|d| d.capabilities.native_goal.is_none())
    }

    /// Whether a person's resume has something to start: a goal that
    /// [`Self::never_ran`], or, with no worker to tell, may not have.
    fn may_not_run(&self, g: &Goal) -> bool {
        let untold = self.link(&g.session).descriptor.is_none();
        let undecided = g.status == GoalStatus::Active && g.decided_at.is_none();
        self.never_ran(g) || (untold && undecided)
    }

    /// Marks the active goal of a conversation to be resumed by the core once
    /// the conversation is idle: no stop hook is left to ask for it.
    pub(crate) fn arm_resume(&mut self, conversation: &ConversationId) {
        let active = self
            .state
            .goals
            .get(conversation)
            .is_some_and(|g| g.status == GoalStatus::Active);
        if !active {
            return;
        }
        // Derived from the stored turns, so that a restart or a new worker
        // neither forgets a reset nor resumes a step that waits for a human.
        // A resume turn the gone worker ran is not waited for: it ended there.
        match self.resume_record(conversation) {
            Some((due, refused)) => {
                self.resume.insert(
                    conversation.clone(),
                    Resume {
                        due,
                        refused,
                        turn: None,
                    },
                );
            }
            None => {
                self.resume.remove(conversation);
            }
        }
    }

    /// What the stored turns of a conversation say of resuming its goal.
    /// `None` when the goal's last step is kept for reconciliation: the core
    /// said it does not repeat it, and the goal goes on after the human's next
    /// message. One that was cut is not repeated either: the goal goes on in a
    /// new turn that says so ([`Self::cut_untold`]). Otherwise when the resume is
    /// due and how many continuations were refused before work in a row: a
    /// refusal's reset, or its backoff, holds across restarts.
    pub(crate) fn resume_record(&self, conversation: &ConversationId) -> Option<(Timestamp, u32)> {
        match self.history_wait(conversation) {
            HistoryWait::Human => None,
            HistoryWait::Retry { due, refused, .. } => Some((due, refused)),
            HistoryWait::Free => Some((self.now, 0)),
        }
    }

    /// The active goals a binary without the wake class would resume
    /// earlier than this one (#1823 review, the rollback gate): that binary
    /// reads the same stored turns but takes a routine-only turn for an
    /// ordinary one, so it stops its scan there. Its wait is compared with
    /// this one's, effective deadline against effective deadline: a goal is
    /// named when this binary waits for a human and the parent would not,
    /// or when its retry is not yet due and the parent's is earlier (or
    /// none), including a routine turn inside a refusal streak, which
    /// shortens the parent's backoff (review r2). A goal with a binding
    /// wait and routine work not yet run is named too (review r3). Empty: a
    /// downgrade is safe now. Otherwise hold or pause these goals first.
    pub fn goals_waiting_behind_routine(&self) -> Vec<ConversationId> {
        let mut out = Vec::new();
        for (conversation, goal) in &self.state.goals {
            if goal.status != GoalStatus::Active {
                continue;
            }
            let earlier = match (
                self.history_wait(conversation),
                self.wait_scan(conversation, false),
            ) {
                (HistoryWait::Human, parent) => parent != HistoryWait::Human,
                (HistoryWait::Retry { due, .. }, HistoryWait::Free) => due > self.now,
                (HistoryWait::Retry { due, .. }, HistoryWait::Retry { due: parent, .. }) => {
                    due > self.now && parent < due
                }
                (HistoryWait::Retry { .. }, HistoryWait::Human) | (HistoryWait::Free, _) => false,
            };
            // A routine original not yet covered by a turn moves with the
            // store (rest permits a queued one): the parent would take its
            // turn for an ordinary one and end a binding wait it hides
            // (review r3). Conservative: any binding wait with routine work
            // still to run is named.
            let binding = match self.history_wait(conversation) {
                HistoryWait::Human => true,
                HistoryWait::Retry { due, .. } => due > self.now,
                HistoryWait::Free => false,
            };
            if earlier || (binding && self.routine_pending(conversation)) {
                out.push(conversation.clone());
            }
        }
        out
    }

    /// Whether a routine original of the conversation may still run (no
    /// automatic step has settled it).
    fn routine_pending(&self, conversation: &ConversationId) -> bool {
        self.state.originals.values().any(|o| {
            &o.conversation == conversation
                && o.wake == WakeClass::Routine
                && !o.phase.is_terminal()
                && !matches!(o.phase, Phase::Unanswered { .. })
        })
    }

    /// Whether a turn carried only routine attention (#1823): at least one
    /// original, and every one of them `Routine`. A continuation carries no
    /// original and is never one.
    fn routine_only(&self, t: &Turn) -> bool {
        !t.originals.is_empty()
            && t.originals.iter().all(|o| {
                self.state
                    .originals
                    .get(o)
                    .is_some_and(|o| o.wake == WakeClass::Routine)
            })
    }

    /// The goal's wait, from the stored turns, newest first (#1823, design
    /// §10.1). A turn that carried only routine attention is looked
    /// through, as a withdrawn one is: the wait before it, and its retry
    /// deadline, survive it (and its settlement, a restart, a renewal or a
    /// handover, since turns and originals are stored). Any other turn that
    /// is not a continuation (a human's message, evidence) ends the wait.
    pub(crate) fn history_wait(&self, conversation: &ConversationId) -> HistoryWait {
        self.wait_scan(conversation, true)
    }

    /// [`Self::history_wait`], or with `look_through_routine` false the
    /// reading of a binary without the wake class (a routine-only turn ends
    /// the scan as any other non-continuation turn does).
    fn wait_scan(&self, conversation: &ConversationId, look_through_routine: bool) -> HistoryWait {
        let mut turns: Vec<&Turn> = self
            .state
            .turns
            .values()
            .filter(|t| &t.conversation == conversation && t.state != TurnState::Withdrawn)
            .collect();
        turns.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
        let mut refused = 0u32;
        let mut latest: Option<(Option<Timestamp>, Timestamp)> = None;
        let mut routine = false;
        for t in turns {
            if look_through_routine && self.routine_only(t) {
                routine |= latest.is_none();
                continue;
            }
            let continuation = matches!(t.kind, TurnKind::Continuation { .. });
            match &t.state {
                TurnState::Finished {
                    result: TurnResult::RefusedBeforeWork { reset, .. },
                    at,
                } if continuation => {
                    latest.get_or_insert((*reset, *at));
                    refused += 1;
                }
                TurnState::Finished {
                    result:
                        TurnResult::Interrupted {
                            cause: InterruptCause::QuotaAfterWork { .. },
                            ..
                        },
                    ..
                } if continuation => return HistoryWait::Human,
                _ => break,
            }
        }
        match latest {
            Some((Some(reset), _)) => HistoryWait::Retry {
                due: reset,
                refused,
                explicit: true,
                routine,
            },
            Some((None, at)) => HistoryWait::Retry {
                due: at.plus(self.backoff(refused)),
                refused,
                explicit: false,
                routine,
            },
            None => HistoryWait::Free,
        }
    }

    /// The core resumes an active goal by itself, once per idle period: after
    /// it opened, after the worker that served the conversation went away on
    /// its own, or after each completed turn of a harness with no native goal
    /// (`finish`), nothing else would continue it until a human writes. The
    /// same pre-continuation check as a stop hook's request decides (B4), and
    /// the turn is counted by the loop brake as any continuation is. Called by
    /// the pump with the session open and ready, no turn live and nothing in
    /// the queue to run.
    pub(crate) fn resume_goal_turn(&mut self, conversation: &ConversationId, sid: &SessionId) {
        // A wake no turn took is continued, also after a restart.
        self.arm_wake(conversation);
        let Some(resume) = self.resume.get(conversation).cloned() else {
            return;
        };
        if resume.turn.is_some() || resume.due > self.now {
            return;
        }
        // A wake the stop hook may take (`native`): a hook asks right after
        // its turn ends, so the core waits a grace after the latest turn that
        // ended in this process (unless refused before work) before it
        // continues the goal itself; either way, once. With no such turn
        // (idle since the start, or after a restart) no hook is to come: it
        // goes on at once.
        let native_wake = self
            .state
            .goals
            .get(conversation)
            .and_then(|g| g.woken.as_ref())
            .is_some_and(|w| w.native);
        let hook_due = self
            .hook_window
            .get(conversation)
            .is_some_and(|at| self.listened_since(*at) < self.config.interrupt_grace_ms);
        let hooked = self.link(sid).caps().native_goal.is_some();
        if native_wake && hooked && hook_due {
            return;
        }
        // The harness's model still reads what ended, or the clock tells it
        // now: that result takes this wake.
        if native_wake && self.end_comes(conversation, resume.due) {
            return;
        }
        // A step that ended under reconciliation since it was armed (a
        // recovered turn, say) waits for a human.
        if self.resume_record(conversation).is_none() {
            self.resume.remove(conversation);
            return;
        }
        let wake = self.wake_prompt(conversation);
        let goal = (self.state.goals.get(conversation).cloned())
            .filter(|g| wake.is_some() || !self.never_ran(g));
        let Some(goal) = goal else {
            self.resume.remove(conversation);
            return;
        };
        match self.continuation_check(sid, goal.revision) {
            Ok(()) => {}
            // Opening, held or fenced, or its wait not over: it waits, and the
            // check runs again.
            Err(
                ContinuationRefusal::Held
                | ContinuationRefusal::Busy
                | ContinuationRefusal::Waiting,
            ) => return,
            Err(reason) => {
                // Paused, cleared, braked or a human first: what comes next
                // is theirs, and the stop hook's after it.
                self.resume.remove(conversation);
                if reason == ContinuationRefusal::Braked {
                    self.pause_spent(conversation);
                }
                return;
            }
        }
        // As at a stop hook's request: with the harness's background work
        // pending the goal parks until it ends (its end wakes it). A wait
        // that just ended (its deadline, say) is not parked again.
        if wake.is_none() && self.background_check(sid).is_err() {
            return;
        }
        let work = self.work(conversation, &[]);
        if !self.guide_ready(conversation, &work) {
            return;
        }
        let (of, project) = self.project_for_turn(sid, conversation, &work);
        let turn = TurnId::new(self.next_id("t"));
        let place = self.home_address(conversation).map(|home| {
            format!(
                "{:?} {} {:?}",
                home.surface,
                home.conversation,
                crate::model::Audience::Everyone
            )
        });
        // A turn of the core's own: no original is behind it, and its answer
        // goes to the conversation's home, as a granted continuation's does.
        // The input's ids name the turn; no attempt of an original is stored.
        let mut input = TurnInput {
            original: OriginalId::new(format!("{turn}-goal")),
            attempt: AttemptId::new(format!("{turn}-goal")),
            author: "core".into(),
            place,
            surface: None,
            client: None,
            speaker: None,
            forwarded: None,
            quoted: None,
            kind: InputKind::Text,
            text: wake
                .clone()
                .unwrap_or_else(|| continuation_prompt(&goal.objective)),
            attachments: Vec::new(),
        };
        if self.cut_untold(conversation) {
            input.text.push_str(super::queue::CUT_BEFORE);
        }
        if let Some(note) = self.taken_off_note(conversation, &turn) {
            input.text.push_str(&note);
        }
        if let Some(note) = self.heard_note(sid, conversation, &turn, None) {
            input.text = format!("{note}\n\n{}", input.text);
        }
        let trial = self.trial_starts(conversation);
        let speaks_to = self.goes_on_for(conversation);
        self.put_turn(Turn {
            id: turn.clone(),
            session: sid.clone(),
            conversation: conversation.clone(),
            kind: TurnKind::Continuation {
                goal_revision: goal.revision,
            },
            originals: Vec::new(),
            state: TurnState::Preparing,
            started_at: self.now,
            deadline: self.now.plus(self.config.prepare_deadline_ms),
            clock: TurnClock::at(self.listened),
            interrupt_requested: None,
            rest_requested: None,
            progress: Vec::new(),
            consultations: Vec::new(),
            stopped_early: None,
            refused: Vec::new(),
            unread: Vec::new(),
            read: Vec::new(),
            heard: Vec::new(),
            messages: 0,
            project: of,
            unguided: None,
            project_line: None,
            status_line: None,
            compacting: None,
            trial,
            for_another: false,
            replaced_goal: None,
            for_pause: false,
            closed: false,
            speaks_to: Some(speaks_to),
            took_unsaid: false,
        });
        if self.wake_binds(conversation) {
            self.wake_carried(conversation, &turn);
        }
        self.count_continuation(conversation, &turn);
        self.resume.insert(
            conversation.clone(),
            Resume {
                turn: Some(turn.clone()),
                ..resume
            },
        );
        self.emit(EventKind::TurnStarted {
            turn: turn.clone(),
            conversation: conversation.clone(),
        });
        self.emit(EventKind::ContinuationDecided {
            conversation: conversation.clone(),
            decision: "resume".into(),
        });
        // After a native compaction the resumed turn, too, begins with what
        // the harness lost, as a prepared turn of originals does (1.13, #1802).
        let continuity = self.continuity_with(sid, &turn, false);
        self.send(
            sid,
            Request::Prepare {
                turn,
                inputs: vec![input],
                continuity,
                project,
            },
        );
    }

    /// A resume turn ended. Refused before any work (a quota, a busy
    /// harness), the goal is resumed again later, each time later; withdrawn
    /// (a stop or a hold came first), once the check allows it. Otherwise the
    /// resume is done: what comes at the end of it is the stop hook's, or, on
    /// a harness with none, armed anew by `finish`.
    pub(crate) fn resume_ended(&mut self, turn: &Turn, end: ResumeEnd) {
        let ours = self.resume.get(&turn.conversation);
        if ours.is_none_or(|r| r.turn.as_ref() != Some(&turn.id)) {
            return;
        }
        let Some(mut r) = self.resume.remove(&turn.conversation) else {
            return;
        };
        r.turn = None;
        match end {
            ResumeEnd::Done => return,
            ResumeEnd::Refused(reset) => {
                r.refused += 1;
                let delay = self.backoff(r.refused);
                r.due = reset.unwrap_or_else(|| self.now.plus(delay));
            }
            ResumeEnd::Withdrawn => r.due = self.now,
        }
        self.resume.insert(turn.conversation.clone(), r);
    }

    // ---- controller -----------------------------------------------------

    /// A controller capability for the conversation's current session.
    pub fn controller_token(&self, conversation: &ConversationId) -> Option<ControllerToken> {
        let conv = self.state.conversations.get(conversation)?;
        Some(ControllerToken {
            session: conv.session.clone()?,
            revision: conv.revision,
        })
    }

    /// A controller call from outside any turn, within the caller's scope.
    pub fn controller(
        &mut self,
        now: Timestamp,
        token: &ControllerToken,
        op: ControllerOp,
    ) -> Result<ControllerReply, CoreError> {
        self.run(now, |core| {
            let current =
                core.state.sessions.get(&token.session).is_some_and(|s| {
                    s.revision == token.revision && s.state != SessionState::Archived
                });
            if !current {
                return Ok(ControllerReply::Refused {
                    reason: ControllerRefusal::StaleCapability,
                });
            }
            Ok(core.controller_op(&token.session, None, None, op))
        })
    }

    pub(crate) fn controller_op(
        &mut self,
        sid: &SessionId,
        turn: Option<&TurnId>,
        call: Option<&str>,
        op: ControllerOp,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return refused(ControllerRefusal::StaleCapability);
        };
        if session.state == SessionState::Archived {
            return refused(ControllerRefusal::StaleCapability);
        }
        let Some(conv) = self.state.conversations.get(&session.conversation).cloned() else {
            return refused(ControllerRefusal::StaleCapability);
        };
        // The turn that runs sets the limits of every call, whatever turn the
        // call names; only a call that names it has its authority.
        let live = self.live_turn(sid);
        let named = live.as_ref().filter(|t| turn == Some(&t.id));
        let ended = named.is_none()
            && turn
                .and_then(|t| self.state.turns.get(t))
                .is_some_and(|t| t.session == *sid);
        // An arbiter (or a turn answering an arbiter consultation) answers
        // once: no goal and no forwarding.
        // So does one answering an arbiter consultation of another entry
        // (#1783 review), which its request says.
        let arbiter_turn = self.arbiter(&conv.id)
            || live.as_ref().is_some_and(|t| {
                t.originals
                    .iter()
                    .filter_map(|o| self.state.originals.get(o))
                    .any(|o| {
                        matches!(o.author, Author::Session { arbiter: true, .. })
                            || o.consultation
                                .as_ref()
                                .and_then(|c| self.state.consultations.get(c))
                                .is_some_and(|c| {
                                    c.scope == ConsultScope::Arbiter && c.to == conv.id
                                })
                    })
            });
        if !matches!(op, ControllerOp::GoalGet | ControllerOp::History(_)) {
            if ended {
                return refused(ControllerRefusal::StaleCapability);
            }
            // What it was asked is its own to report, and its work to wait for.
            let own = matches!(
                op,
                ControllerOp::Worker { .. }
                    | ControllerOp::Report { .. }
                    | ControllerOp::Project { .. }
            );
            if arbiter_turn && !own && !self.passes_on(&op, live.as_ref()) {
                return refused(ControllerRefusal::OutOfScope);
            }
            // Stopped, or stopping: only the human's controls act.
            if self.must_rest(&conv.id) {
                return refused(ControllerRefusal::Paused);
            }
            // A message given again is for a paused goal alone: what else it
            // asked for was done in the turn that read it first. Nor is that
            // goal read before: the answer would come in another turn.
            let left = match &op {
                ControllerOp::TopicGoal { change, .. } => change.resumes(),
                ControllerOp::Report { .. } => true,
                _ => false,
            };
            if !left && live.as_ref().is_some_and(|t| self.gives_again(t)) {
                return refused(ControllerRefusal::OutOfScope);
            }
        }
        if self.state.is_child(&conv.id)
            && let Some(why) = main_only(&op)
        {
            return ControllerReply::NotDone { why: why.into() };
        }
        // A continuation works for the goal revision it was opened for, as
        // Prepared checks (review of #1798, round 4): once the goal was
        // replaced or cleared while it ran, none of its calls sets, clears,
        // pauses or parks the goal by mistake. Its way out: `goal_get` reads
        // the current goal and `goal_resume` adopts it for this turn (it is
        // never refused), after which every call acts on it.
        let stale_goal = live.as_ref().and_then(|t| match t.kind {
            TurnKind::Continuation { goal_revision } => {
                let current = self.state.goals.get(&conv.id).map(|g| g.revision);
                (current != Some(goal_revision)).then_some(())
            }
            TurnKind::Originals => None,
        });
        if stale_goal.is_some()
            && matches!(
                op,
                ControllerOp::GoalSet { .. }
                    | ControllerOp::GoalWait { .. }
                    | ControllerOp::GoalClear
                    | ControllerOp::GoalPause
            )
        {
            return refused(ControllerRefusal::GoalChanged);
        }
        // The session manages its own goal with full independence, whatever
        // its state and whoever paused or changed it, from any turn of this
        // conversation (Nicolás, 2026-12-22): every change records its real
        // author and is shown to the human once. Only the human's Stop of the
        // conversation (above) holds it.
        let session_author = Author::Conversation {
            id: conv.id.clone(),
        };
        let ok =
            |goal: Option<GoalView>, consultation: Option<ConsultationId>| ControllerReply::Ok {
                goal,
                consultation,
                topic: None,
                note: None,
            };
        match op {
            ControllerOp::History(ask) => self.recall_now(&conv.id, sid, turn, &ask),
            ControllerOp::GoalGet => ok(Some(goal_view(self.state.goals.get(&conv.id))), None),
            ControllerOp::GoalSet { objective } => {
                match self.set_goal_inner(&conv.id, objective, session_author) {
                    Ok(_) => {
                        self.continuation_follows(live.as_ref(), &conv.id);
                        self.show_goal_change(&conv.id, "set");
                        ok(Some(goal_view(self.state.goals.get(&conv.id))), None)
                    }
                    Err(_) => refused(ControllerRefusal::StaleCapability),
                }
            }
            ControllerOp::GoalPause => {
                let active = self
                    .state
                    .goals
                    .get(&conv.id)
                    .is_some_and(|g| g.status == GoalStatus::Active);
                if !active {
                    return refused(ControllerRefusal::NoGoal);
                }
                self.pause_goal_inner(&conv.id, &session_author);
                self.continuation_follows(live.as_ref(), &conv.id);
                self.show_goal_change(&conv.id, "paused");
                ok(Some(goal_view(self.state.goals.get(&conv.id))), None)
            }
            ControllerOp::GoalResume => {
                if self.resume_goal_inner(&conv.id, session_author) {
                    self.show_goal_change(&conv.id, "resumed");
                    // The session never resets the brake's counters: while
                    // they are spent the brake still binds, and the human
                    // is told.
                    if let Some(held) = self.still_held(&conv.id) {
                        self.notice_home(&conv.id, Vec::new(), held);
                    }
                }
                // The turn works for the current goal from now on.
                self.continuation_follows(live.as_ref(), &conv.id);
                match self.state.goals.get(&conv.id) {
                    // The session reads what the human does.
                    Some(g) if g.status == GoalStatus::Active => ControllerReply::Ok {
                        goal: Some(goal_view(Some(g))),
                        consultation: None,
                        topic: None,
                        note: self.still_held(&conv.id),
                    },
                    _ => refused(ControllerRefusal::NoGoal),
                }
            }
            ControllerOp::GoalWait {
                reason,
                on,
                deadline_ms,
                every_ms,
            } => {
                // A paused goal is resumed to wait: waiting is an active
                // goal's state.
                let paused = self
                    .state
                    .goals
                    .get(&conv.id)
                    .is_some_and(|g| g.status == GoalStatus::Paused);
                // Arguments first: a refused wait changes nothing.
                if let Some(why) = self.wait_refusal(&reason, &on, deadline_ms) {
                    return refused(why);
                }
                if paused {
                    let mut g = self.state.goals[&conv.id].clone();
                    g.status = GoalStatus::Active;
                    g.paused_by = None;
                    g.revision += 1;
                    g.updated_by = session_author.clone();
                    g.updated_at = self.now;
                    let (session, revision) = (g.session.clone(), g.revision);
                    self.put_goal(g);
                    self.emit(EventKind::GoalChanged {
                        conversation: conv.id.clone(),
                        revision,
                        by: Some(session_author),
                    });
                    self.sync_goal(&session);
                    self.continuation_follows(live.as_ref(), &conv.id);
                }
                let reply =
                    self.goal_wait(&conv.id, live.as_ref(), &reason, on, deadline_ms, every_ms);
                if paused && matches!(reply, ControllerReply::Ok { .. }) {
                    self.show_goal_change(&conv.id, "resumed, to wait,");
                }
                reply
            }
            ControllerOp::GoalClear => {
                let live_goal = self
                    .state
                    .goals
                    .get(&conv.id)
                    .is_some_and(|g| g.status != GoalStatus::Complete);
                let view = self.clear_goal_inner(&conv.id, session_author);
                self.continuation_follows(live.as_ref(), &conv.id);
                if live_goal {
                    self.show_goal_change(&conv.id, "cleared");
                }
                ok(Some(view), None)
            }
            ControllerOp::Consult {
                to,
                question,
                scope,
                visibility,
                project,
            } => {
                if question.trim().is_empty() {
                    return refused(ControllerRefusal::InvalidArguments);
                }
                let to = match self.asked_side(&conv, live.as_ref(), to, project.as_deref()) {
                    Ok(to) => to,
                    Err(reply) => return *reply,
                };
                let ask = Ask {
                    to: to.0,
                    question,
                    scope,
                    visibility,
                    project: to.1,
                    handed: None,
                };
                let reply = self.send_consult(&conv, live.as_ref(), named, ask);
                self.with_hold(reply)
            }
            ControllerOp::HandOver {
                to,
                message,
                scope,
                visibility,
                project,
            } => {
                let to = match self.asked_side(&conv, live.as_ref(), to, project.as_deref()) {
                    Ok(to) => to,
                    Err(reply) => return *reply,
                };
                let hand = Hand {
                    to: to.0,
                    message,
                    scope,
                    visibility,
                    project: to.1,
                };
                let reply = self.hand_over(&conv, live.as_ref(), named, hand);
                self.with_hold(reply)
            }
            ControllerOp::Worker {
                label,
                on,
                check_ms,
                every_ms,
            } => {
                // Registering work is never refused for lack of authority:
                // its end carries the one this turn has, or none.
                let link = match named.map(|t| self.chain_authority(&conv, t)) {
                    Some(Authority::Human(o)) => (Some(o), None),
                    Some(Authority::Goal(revision, author)) => (None, Some((revision, author))),
                    Some(Authority::Revoked | Authority::None) | None => (None, None),
                };
                self.register_worker(&conv, live.as_ref(), link, &label, on, check_ms, every_ms)
            }
            ControllerOp::Report {
                commission,
                state,
                text,
            } => self.report(&conv, live.as_ref(), &commission, state, &text),
            ControllerOp::Project { renew } => self.project_op(&conv, renew.as_deref()),
            ControllerOp::ForPerson { what, why } => {
                self.for_person(&conv, live.as_ref(), &what, &why)
            }
            // No human original is needed (Nicolás, 2026-12-19, #1778).
            ControllerOp::CreateTopic { name } => {
                self.request_topic(&conv, named.map(|t| &t.id), call, name)
            }
            ControllerOp::TopicGoal { to, change } => {
                self.ask_topic_goal(&conv, live.as_ref(), named, to, change)
            }
            ControllerOp::HeldConsult {
                to,
                question,
                scope,
                visibility,
                project,
                when,
                until_ms,
            } => {
                let to = match self.asked_side(&conv, live.as_ref(), to, project.as_deref()) {
                    Ok(to) => to,
                    Err(reply) => return *reply,
                };
                let ask = Ask {
                    to: to.0,
                    question,
                    scope,
                    visibility,
                    project: to.1,
                    handed: None,
                };
                let when = Until::All(when);
                self.hold_consult(&conv, live.as_ref(), named, ask, when, until_ms)
            }
        }
    }

    /// The human authority a turn consults under (#1634). A human original
    /// in the turn is its own authority. A chain's result (the return of a
    /// consultation) carries the authority that opened the chain: the human
    /// original it refers to, or the goal a human set, while that goal stays
    /// active at the revision the consultation was opened under; never once
    /// the human stopped the conversation after the chain began. A goal
    /// continuation carries the authority of the human who set the goal, at
    /// the revision it was checked against. Only for that chain: a turn
    /// with none of these has no human authority.
    /// A running continuation changed its own goal: it works for the new
    /// revision from then on, so its later calls are not taken as stale.
    fn continuation_follows(&mut self, live: Option<&Turn>, conversation: &ConversationId) {
        let Some(mut t) = live
            .filter(|t| matches!(t.kind, TurnKind::Continuation { .. }))
            .cloned()
        else {
            return;
        };
        let Some(goal_revision) = self.state.goals.get(conversation).map(|g| g.revision) else {
            return;
        };
        t.kind = TurnKind::Continuation { goal_revision };
        self.put_turn(t);
    }

    pub(super) fn chain_authority(&self, conv: &Conversation, turn: &Turn) -> Authority {
        let goal = |revision: u64| {
            self.state
                .goals
                .get(&conv.id)
                .filter(|g| {
                    g.status == GoalStatus::Active
                        && g.revision == revision
                        && g.updated_by.is_human()
                })
                .map(|g| Authority::Goal(revision, g.updated_by.clone()))
        };
        if let TurnKind::Continuation { goal_revision } = turn.kind {
            return goal(goal_revision).unwrap_or(Authority::None);
        }
        let mut revoked = false;
        for o in &turn.originals {
            let Some(o) = self.state.originals.get(o) else {
                continue;
            };
            // Only the paired human's original gives the turn their
            // authority (`human_authority`): a member of the tribe or another
            // person consults on nobody's behalf (#1879 review).
            if self.human_authority(o) {
                return Authority::Human(o.id.clone());
            }
            // Only the linked return of a consultation this conversation
            // made carries its chain: a consultation request that reached
            // this conversation (the question, not the answer) gives none
            // (SabioGPT on #1671).
            let Some(c) = o
                .consultation
                .as_ref()
                .and_then(|c| self.state.consultations.get(c))
                .filter(|c| {
                    c.from == conv.id && c.return_to == conv.id && super::brake::is_return(o)
                })
            else {
                continue;
            };
            if c.chain_revoked {
                revoked = true;
                continue;
            }
            if let Some(h) = &c.original {
                // The link inherits the human original's authority only where
                // that original has it now: one an earlier release opened for
                // a Tribu mention gives none, and its return consults as the
                // conversation (#1879 review r2).
                if o.refers_to.as_ref() == Some(h)
                    && self
                        .state
                        .originals
                        .get(h)
                        .is_some_and(|h| self.human_authority(h))
                {
                    return Authority::Human(h.clone());
                }
                continue;
            }
            if let Some(revision) = c.goal_revision {
                // The same goal: its revision and the human who set it.
                match goal(revision).filter(
                    |a| matches!(a, Authority::Goal(_, author) if *author == c.effective_author),
                ) {
                    Some(a) => return a,
                    // The end of its own work is no hop of a chain: with the
                    // goal changed, the session goes on as itself.
                    None if c.wait().is_some() => {}
                    None => revoked = true,
                }
            }
        }
        if revoked {
            Authority::Revoked
        } else {
            Authority::None
        }
    }

    /// Whom a call asks, by its arguments, and the project it is about. With
    /// no name it is the conversation's own side for that project. A private
    /// message is not passed on there: the turn that answers it says that no
    /// guide was applied.
    fn asked_side(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        to: ConversationId,
        project: Option<&str>,
    ) -> Result<(ConversationId, Option<String>), Box<ControllerReply>> {
        let not = |why: &str| Err(Box::new(ControllerReply::NotDone { why: why.into() }));
        let project = match project.map(|p| self.project_named(p)).transpose() {
            Ok(project) => project,
            Err(unknown) => return Err(Box::new(unknown.into())),
        };
        let unnamed = to.as_str().trim().is_empty();
        if !unnamed && (to != conv.id || project.is_none()) {
            return Ok((to, project));
        }
        let Some(project) = project else {
            return not("Name who is asked, or the project it is about.");
        };
        if self.state.is_child(&conv.id) {
            return not(
                "This is the conversation of one project: answer here, and say in your answer what is of another one, so that whoever asked asks there.",
            );
        }
        if self.project_of(&conv.id).as_ref() == Some(&project) {
            return not("This conversation works for that project itself: answer here.");
        }
        let private = live.is_some_and(|t| {
            let of = t
                .originals
                .iter()
                .filter_map(|o| self.state.originals.get(o));
            of.into_iter()
                .any(|o| matches!(o.audience, crate::model::Audience::Human { .. }))
        });
        if private {
            if let Some(mut t) = live.cloned() {
                t.unguided = Some(project);
                self.put_turn(t);
            }
            return not(
                "Only the person who wrote that message may see it, so it is not passed on. Answer it here, yourself: your answer says by itself that no project guide was applied, and what you say is no ruling of the project.",
            );
        }
        Ok((conv.id.clone(), Some(project)))
    }

    /// Passing a person's words on within one being is no forwarding: an
    /// arbiter does it too.
    fn passes_on(&self, op: &ControllerOp, live: Option<&Turn>) -> bool {
        let to = match op {
            ControllerOp::Consult { to, project, .. }
            | ControllerOp::HandOver { to, project, .. } => {
                to.as_str().trim().is_empty() && project.is_some()
            }
            _ => false,
        };
        to && live.is_some_and(|t| {
            let of = t
                .originals
                .iter()
                .filter_map(|o| self.state.originals.get(o));
            of.into_iter().any(|o| o.author.is_human())
        })
    }

    /// Queues what a consultation asks in its target, a conversation of this
    /// core.
    pub(super) fn queue_request(&mut self, c: &Consultation) {
        self.put_original(Original {
            id: c.request.clone(),
            conversation: c.to.clone(),
            author: Author::Conversation {
                id: self.address_of(&c.from),
            },
            surface: Surface::Internal,
            kind: InputKind::Text,
            text: c.question.clone(),
            attachments: Vec::new(),
            return_address: crate::model::ReturnAddress {
                surface: Surface::Internal,
                conversation: c.from.0.clone(),
                message: None,
            },
            audience: crate::model::Audience::Conversation { id: c.from.clone() },
            receipts: Receipts {
                reception: self.now,
                incorporation: None,
                publication: None,
                shown: None,
            },
            obligation: Some(Obligation {
                owner: c.to.clone(),
                state: ObligationState::Open,
            }),
            refers_to: None,
            consultation: Some(c.id.clone()),
            phase: Phase::Queued,
            attempts: Vec::new(),
            declined_by: Vec::new(),
            wake: crate::model::WakeClass::Evidence,
            dedup: None,
            envelope: SurfaceEnvelope::on_heard(c.on_heard.clone()),
            commission: None,
            again: None,
            speaks_to: None,
            project: c.project.clone(),
        });
        self.emit(EventKind::OriginalReceived {
            original: c.request.clone(),
            conversation: c.to.clone(),
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_consultation(
        &mut self,
        conv: &Conversation,
        live: Option<&Turn>,
        original: Option<OriginalId>,
        goal: Option<(u64, Author)>,
        ask: Ask,
    ) -> ConsultationId {
        let Ask {
            to,
            question,
            scope,
            visibility,
            project,
            ..
        } = ask;
        let to = self.worked_at(&to, project.as_deref());
        let question = self.asked_outside(&to, project.as_deref(), question);
        let project = project.map(|id| ProjectMark { id, revision: None });
        let cid = ConsultationId::new(self.next_id("c"));
        let (goal, another) = self.asked_for(&conv.id, live, goal);
        let effective_author = original
            .as_ref()
            .and_then(|o| self.state.originals.get(o))
            .map(Original::effective_author)
            .or_else(|| another.clone())
            .or_else(|| goal.as_ref().map(|(_, author)| author.clone()))
            .unwrap_or(Author::Conversation {
                id: conv.id.clone(),
            });
        let request = OriginalId::new(self.next_id("o"));
        let c = Consultation {
            id: cid.clone(),
            from: conv.id.clone(),
            to,
            also_for: another.filter(|_| original.is_some()),
            set_off_by: self.set_off_by(original.as_ref(), goal.is_some(), live),
            original: original.clone(),
            effective_author,
            return_to: conv.id.clone(),
            visibility,
            scope,
            question,
            request,
            state: ConsultationState::Open,
            deadline: self.now.plus(self.config.consultation_deadline_ms),
            result: Vec::new(),
            opened_at: self.now,
            answer: None,
            goal_revision: goal.map(|(revision, _)| revision),
            chain_revoked: false,
            depth: self.consult_depth(live),
            stopped_early: None,
            commission: None,
            project,
            left_at: self.revision_now(conv),
            withdrawn: false,
            goal_change: None,
            goal_ask: None,
            person_asked: None,
            shared_turn: Vec::new(),
            handed: None,
            answered_for: None,
            on_heard: self.heard_before(&conv.id, live),
        };
        // Outside this core (#1728) the request is the other engine's to keep.
        if self.state.conversations.contains_key(&c.to) {
            self.queue_request(&c);
        }
        self.put_consultation(c);
        if let Some(h) = original {
            if let Some(mut o) = self.state.originals.get(&h).cloned() {
                if let Some(ob) = o.obligation.as_mut() {
                    ob.state = ObligationState::AwaitingConsultation {
                        consultation: cid.clone(),
                    };
                }
                self.put_original(o);
            }
        }
        self.count_consult_round(&conv.id, live);
        if let Some(mut t) = live.cloned() {
            t.consultations.push(cid.clone());
            self.put_turn(t);
        }
        self.emit(EventKind::ConsultationOpened {
            consultation: cid.clone(),
        });
        cid
    }

    // ---- holds ----------------------------------------------------------

    /// Places a renewable hold. With `interrupt`, a running turn in its scope
    /// is asked to stop.
    pub fn place_hold(
        &mut self,
        now: Timestamp,
        scope: &HoldScope,
        owner: String,
        reason: String,
        ttl_ms: u64,
        interrupt: bool,
    ) -> Result<HoldId, CoreError> {
        self.run(now, |core| {
            let id = HoldId::new(core.next_id("h"));
            core.put_hold(Hold {
                id: id.clone(),
                scope: scope.clone(),
                owner,
                reason,
                expires_at: core.now.plus(ttl_ms),
            });
            core.emit(EventKind::Hold {
                hold: id.clone(),
                change: "placed".into(),
            });
            if interrupt {
                let live: Vec<Turn> = core
                    .state
                    .turns
                    .values()
                    .filter(|t| {
                        t.is_live()
                            && match scope {
                                HoldScope::Conversation { id } => {
                                    &core.address_of(&t.conversation) == id
                                }
                                HoldScope::Session { id } => &t.session == id,
                            }
                    })
                    .cloned()
                    .collect();
                for t in live {
                    core.request_interrupt(&t, InterruptReason::Hold);
                }
            }
            Ok(id)
        })
    }

    /// Renews a hold.
    pub fn renew_hold(
        &mut self,
        now: Timestamp,
        id: &HoldId,
        ttl_ms: u64,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let mut h = core
                .state
                .holds
                .get(id)
                .cloned()
                .ok_or_else(|| CoreError::UnknownHold(id.clone()))?;
            h.expires_at = core.now.plus(ttl_ms);
            core.put_hold(h);
            core.emit(EventKind::Hold {
                hold: id.clone(),
                change: "renewed".into(),
            });
            Ok(())
        })
    }

    /// Releases a hold.
    pub fn release_hold(&mut self, now: Timestamp, id: &HoldId) -> Result<(), CoreError> {
        self.run(now, |core| {
            if !core.state.holds.contains_key(id) {
                return Err(CoreError::UnknownHold(id.clone()));
            }
            core.drop_hold(id);
            core.emit(EventKind::Hold {
                hold: id.clone(),
                change: "released".into(),
            });
            Ok(())
        })
    }

    // ---- relocation -----------------------------------------------------

    /// Asks the adapter to move the session's working state. The
    /// conversation's workspace changes only when the adapter confirms (F9).
    pub fn relocate(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        workspace: String,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let conv = core.conversation(conversation)?;
            let sid = conv
                .session
                .clone()
                .ok_or_else(|| CoreError::NoHarness(conversation.clone()))?;
            if core.live_turn(&sid).is_some() {
                return Err(CoreError::Busy(conversation.clone()));
            }
            core.moved_before(&sid)?;
            if let Some(mut s) = core.state.sessions.get(&sid).cloned() {
                s.relocating_to = Some(workspace.clone());
                core.put_session(s);
            }
            if let Some(link) = core.links.get_mut(&sid).filter(|l| l.opened) {
                link.not_moved = None;
                core.send(&sid, Request::Relocate { workspace });
            }
            Ok(())
        })
    }

    /// Where its worker was asked to move the session, with no answer yet. A
    /// move is asked of a worker once it opened; until then it is only written
    /// down, and another takes its place.
    pub(crate) fn moving(&self, sid: &SessionId) -> Option<&String> {
        let session = self.state.sessions.get(sid)?;
        session
            .relocating_to
            .as_ref()
            .filter(|_| self.link(sid).opened)
    }

    /// One move at a time: of two, the answer to one would leave it unknown
    /// where the session is. None is asked of a worker that is to be replaced:
    /// with no answer to it, that one would count as moving and never be ended.
    pub(crate) fn moved_before(&self, sid: &SessionId) -> Result<(), CoreError> {
        if self.starts_again(sid) {
            return Err(CoreError::Rejected(
                "its harness must start again first, which it does by itself once it is at rest and the conversation is not stopped: nothing was moved; ask again then"
                    .into(),
            ));
        }
        match self.moving(sid) {
            Some(to) => Err(CoreError::Rejected(format!(
                "its harness was asked to move to {to} and has not answered yet: nothing was moved; ask again once it has"
            ))),
            None => Ok(()),
        }
    }

    /// Whether the session is where the core says it is, to be given work: a
    /// project's where its parent is, and none with a move that has no answer.
    pub(crate) fn in_place(&self, sid: &SessionId) -> bool {
        let session = self.state.sessions.get(sid);
        session.is_none_or(|s| s.relocating_to.is_none() && !self.away(s))
    }

    /// The harness was given what came after the move and said nothing of it,
    /// as an earlier adapter does where it was not confirmed. That is no yes
    /// and no no: another worker opens the session where it last was, once
    /// this one may be ended, and nothing is served until then.
    pub(crate) fn move_unanswered(&mut self, sid: &SessionId) {
        let Some(mut s) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        let Some(to) = s.relocating_to.take() else {
            return;
        };
        let why = if self.state.is_child(&s.conversation) {
            format!("it could not follow to {to}: its harness did not say whether it moved")
        } else {
            format!("its harness did not say whether it moved to {to}")
        };
        self.put_session(s);
        self.did_not_open(sid, &why);
        self.fence(sid, FenceReason::OpenFailed { reason: why });
    }

    /// The session stays where it was: its conversation keeps its workspace
    /// (F9). A project's is its parent's, so its session serves nothing from
    /// another: as one that does not open, it is tried again later each time,
    /// from where it is, and its human is told.
    pub(crate) fn not_moved(&mut self, mut s: Session, reason: &str) {
        let (sid, to) = (s.id.clone(), s.relocating_to.take());
        let child = to.filter(|_| self.state.is_child(&s.conversation));
        self.put_session(s);
        if let Some(to) = child {
            let reason = format!("it could not follow to {to}: {reason}");
            self.did_not_open(&sid, &reason);
            self.fence(&sid, FenceReason::OpenFailed { reason });
        }
    }

    pub(crate) fn on_relocated(&mut self, sid: &SessionId, workspace: String) {
        let Some(mut s) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        if s.relocating_to.as_ref() != Some(&workspace) {
            return;
        }
        s.relocating_to = None;
        let conversation = s.conversation.clone();
        let serves = self.state.conversations.get(&conversation);
        if serves.and_then(|c| c.session.as_ref()) != Some(sid) {
            // Another session serves since, where the conversation was.
            return self.put_session(s);
        }
        if self.state.is_child(&conversation) {
            // It is where its parent is, unless that one moved on meanwhile.
            let there = self.workspace(&self.address_of(&conversation));
            s.workspace = Some(workspace.clone()).filter(|w| Some(w) != there.as_ref());
            self.put_session(s);
            if self.in_place(sid) {
                self.failures.remove(sid);
                self.open_again(sid);
            }
            self.emit(EventKind::Relocated {
                conversation,
                workspace,
            });
            return;
        }
        self.put_session(s);
        self.projects_move(&conversation);
        if let Some(mut c) = self.state.conversations.get(&conversation).cloned() {
            // A session archived before they kept it worked where the
            // conversation is until this move, its first one since.
            let unsaid: Vec<Session> = (self.state.sessions.values())
                .filter(|s| s.conversation == conversation && s.workspace.is_none())
                .filter(|s| s.state == SessionState::Archived)
                .cloned()
                .collect();
            for mut old in unsaid {
                old.workspace = Some(c.workspace.clone());
                self.put_session(old);
            }
            c.workspace.clone_from(&workspace);
            let _ = self.hold_workspace(&workspace, true);
            self.put_conversation(c);
        }
        self.emit(EventKind::Relocated {
            conversation,
            workspace,
        });
    }

    // ---- identity bindings (F11) ----------------------------------------

    /// Records the result of an identity check, made asynchronously by the
    /// identity module. A refusal fences the conversations served as it.
    pub fn record_binding(
        &mut self,
        now: Timestamp,
        embodiment: &Embodiment,
        verified: bool,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let state = if verified {
                BindingState::Verified { at: core.now }
            } else {
                BindingState::Refused { at: core.now }
            };
            core.put_binding(binding_key(embodiment), state);
            if verified {
                // A renewed binding lifts the refusal (J2 expired_permits):
                // the sessions served as this embodiment serve again.
                let refused: Vec<SessionId> = core
                    .state
                    .conversations
                    .values()
                    .filter(|c| &c.embodiment == embodiment)
                    .filter_map(|c| c.session.clone())
                    .filter(|sid| {
                        core.state.sessions.get(sid).is_some_and(|s| {
                            s.state
                                == SessionState::Fenced {
                                    reason: crate::model::FenceReason::IdentityRefused,
                                }
                        })
                    })
                    .collect();
                for sid in refused {
                    if let Some(mut s) = core.state.sessions.get(&sid).cloned() {
                        s.state = if core.link(&sid).opened {
                            SessionState::Open
                        } else {
                            SessionState::Opening
                        };
                        core.put_session(s);
                        core.emit(EventKind::SessionState {
                            session: sid.clone(),
                            state: "binding renewed".into(),
                        });
                    }
                }
            }
            if !verified {
                let sessions: Vec<SessionId> = core
                    .state
                    .conversations
                    .values()
                    .filter(|c| &c.embodiment == embodiment)
                    .filter_map(|c| c.session.clone())
                    .collect();
                for sid in sessions {
                    core.fence(&sid, crate::model::FenceReason::IdentityRefused);
                }
            }
            Ok(())
        })
    }

    /// Records a passing conformance run for a harness version and profile.
    pub fn record_conformance(
        &mut self,
        now: Timestamp,
        harness: &str,
        version: &str,
        profile: &str,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.put_conformance(
                conformance_key(harness, version, profile),
                ConformanceRecord {
                    harness: harness.into(),
                    version: version.into(),
                    profile: profile.into(),
                    passed_at: core.now,
                },
            );
            let waiting: Vec<Session> = core
                .state
                .sessions
                .values()
                .filter(|s| {
                    s.state
                        == SessionState::Fenced {
                            reason: crate::model::FenceReason::NeedsConformance,
                        }
                })
                .cloned()
                .collect();
            for mut s in waiting {
                let matches = core.link(&s.id).descriptor.is_some_and(|d| {
                    d.harness == harness && d.version == version && d.profile == profile
                });
                if matches {
                    s.state = SessionState::Opening;
                    core.put_session(s);
                }
            }
            Ok(())
        })
    }

    /// Asks the session's adapter for a model-free probe.
    pub fn probe(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let conv = core.conversation(conversation)?;
            if let Some(sid) = conv.session {
                core.send(&sid, Request::Probe);
            }
            Ok(())
        })
    }

    // ---- resolve actions ------------------------------------------------

    /// A human settles an uncertain original, where the entry offers it: no
    /// conversation waits for it. `send_again` queues it again by the human's
    /// explicit decision; nothing is ever replayed automatically.
    pub fn resolve(
        &mut self,
        now: Timestamp,
        original: &OriginalId,
        action: ResolveAction,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let o = core.original(original)?;
            if !matches!(
                o.phase,
                Phase::Uncertain { .. } | Phase::Reconciliation { .. } | Phase::Unanswered { .. }
            ) {
                return Err(CoreError::NotUncertain(original.0.clone()));
            }
            let phase = if action == ResolveAction::SendAgain {
                Phase::Queued
            } else {
                Phase::Resolved { action }
            };
            core.force_phase(original, phase);
            Ok(())
        })
    }

    /// The deliveries of a conversation that may or may not have arrived,
    /// oldest first: each waits for [`Core::resolve_delivery`].
    #[must_use]
    pub fn uncertain_deliveries(&self, conv: &ConversationId) -> Vec<Delivery> {
        let of = |d: &Delivery| {
            let turn = d.turn.as_ref().and_then(|t| self.state.turns.get(t));
            d.conversation
                .as_ref()
                .or(turn.map(|t| &t.conversation))
                .map_or(d.destination.conversation == conv.0, |c| c == conv)
        };
        let mut out: Vec<Delivery> = self
            .state
            .deliveries
            .values()
            .filter(|d| matches!(d.state, DeliveryState::Uncertain { .. }) && of(d))
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        out
    }

    /// The messages of a human that the conversation's present session never
    /// answered for certain, oldest first: their work may have been done, in
    /// part or not at all, and nothing repeats it. Those of an earlier session
    /// are its history.
    #[must_use]
    pub fn unsettled_messages(&self, conv: &ConversationId, human: &Author) -> Vec<Original> {
        let session = self
            .state
            .conversations
            .get(conv)
            .and_then(|c| c.session.as_ref());
        let of_session = |o: &Original| {
            let last = o.attempts.last().and_then(|a| self.state.attempts.get(a));
            let turn = last.and_then(|a| self.state.turns.get(&a.turn));
            turn.is_some_and(|t| Some(&t.session) == session)
        };
        let mut out: Vec<Original> = self
            .state
            .originals
            .values()
            .filter(|o| &o.conversation == conv && &o.author == human)
            .filter(|o| {
                matches!(
                    o.phase,
                    Phase::Uncertain { .. }
                        | Phase::Reconciliation { .. }
                        | Phase::Unanswered { .. }
                )
            })
            .filter(|o| of_session(o))
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.receipts.reception, &a.id).cmp(&(b.receipts.reception, &b.id)));
        out
    }

    /// Someone settles an uncertain delivery: journaled with who and why.
    /// Sent again, it is owed as any other: the same path, a new receipt.
    /// `attempt` is the one that was looked at ([`DeliveryState::attempt`]):
    /// a request that comes late or twice never settles a later one.
    pub fn resolve_delivery(
        &mut self,
        now: Timestamp,
        (id, attempt): (&DeliveryId, &str),
        action: ResolveAction,
        by: Author,
        reason: String,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let mut d = delivery(core, id)?;
            match d.state.attempt() {
                None => return Err(CoreError::NotUncertain(id.0.clone())),
                Some(current) if current != attempt => {
                    return Err(CoreError::AnotherAttempt(id.clone()));
                }
                Some(_) => {}
            }
            let again = action == ResolveAction::SendAgain;
            if again && !core.sendable(&d) {
                return Err(CoreError::Rejected(format!("{id}: its file is not here")));
            }
            d.state = if again {
                DeliveryState::Pending
            } else {
                DeliveryState::Resolved { action }
            };
            core.put_delivery(d);
            if !again {
                core.stays_in_progress(id);
            }
            core.emit(EventKind::Delivery {
                delivery: id.clone(),
                state: if again { "pending" } else { "resolved" }.into(),
                by: Some(by),
                reason: Some(reason),
            });
            Ok(())
        })
    }

    // ---- delivery receipts (transports) ----------------------------------

    /// A notice from the core to an address, outside any turn: how an entry
    /// answers an operation it does not offer (a command it has no
    /// equivalent for) instead of dropping it or turning it into another one.
    pub fn notify(
        &mut self,
        now: Timestamp,
        address: crate::model::ReturnAddress,
        text: String,
    ) -> Result<(), CoreError> {
        address.surface.admitted()?;
        self.run(now, |core| {
            core.notice(None, address, Vec::new(), text);
            Ok(())
        })
    }

    /// The same, about a state that changes: `state` is written with the
    /// notice, as the last one told of `topic` ([`Core::told_state`]).
    pub fn notify_state(
        &mut self,
        now: Timestamp,
        address: crate::model::ReturnAddress,
        text: String,
        (topic, state): (&str, &str),
    ) -> Result<(), CoreError> {
        address.surface.admitted()?;
        self.run(now, |core| {
            core.notice(None, address, Vec::new(), text);
            core.meta_writes
                .push((format!("told:{topic}"), state.to_string()));
            Ok(())
        })
    }

    /// The same, without a notification of the surface.
    pub fn notify_quietly(
        &mut self,
        now: Timestamp,
        address: crate::model::ReturnAddress,
        text: String,
        (topic, state): (&str, &str),
    ) -> Result<(), CoreError> {
        address.surface.admitted()?;
        self.run(now, |core| {
            for id in core.notice(None, address, Vec::new(), text) {
                if let Some(mut d) = core.state.deliveries.get(&id).cloned() {
                    d.quiet = true;
                    core.put_delivery(d);
                }
            }
            core.meta_writes
                .push((format!("told:{topic}"), state.to_string()));
            Ok(())
        })
    }

    /// Keeps what the being sent over Matrix with its own hand (`obligation`
    /// names it, #1829) in the conversation that sent it: a notice already
    /// published there, of no turn, that answers nothing and waits for nothing.
    /// The same one again changes nothing. Gives its id.
    pub fn sent_over_matrix(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        obligation: &str,
        (text, at): (&str, Timestamp),
    ) -> Result<DeliveryId, CoreError> {
        let id = DeliveryId::over_matrix(obligation);
        if self.state.deliveries.contains_key(&id) {
            return Ok(id);
        }
        self.run(now, |core| {
            core.put_delivery(Delivery {
                id: id.clone(),
                conversation: Some(conversation.clone()),
                turn: None,
                covers: Vec::new(),
                destination: ReturnAddress {
                    surface: Surface::Matrix,
                    conversation: conversation.0.clone(),
                    message: None,
                },
                audience: crate::model::Audience::Everyone,
                part: 0,
                parts: 1,
                kind: DeliveryKind::Notice,
                text: text.to_owned(),
                file: None,
                state: DeliveryState::Published { message: None, at },
                created_at: at,
                late: None,
                said: None,
                progress: None,
                quiet: true,
                speaks_to: Some(crate::model::SpeaksTo::Another),
                cut: None,
                aloud: None,
            });
            Ok(())
        })?;
        Ok(id)
    }

    /// The state of `topic` that was told last, if any was.
    pub fn told_state(&self, topic: &str) -> Result<Option<String>, CoreError> {
        self.store.meta(&format!("told:{topic}"))
    }

    /// A record of the core's embedder under a name of its own, kept in this
    /// store and changed by nothing else; an earlier release ignores and
    /// keeps it.
    pub fn mark(&self, name: &str) -> Result<Option<String>, CoreError> {
        let [key, second] = mark_keys(name);
        match self.store.meta(&key)? {
            None => self.store.meta(&second),
            found => Ok(found),
        }
    }

    /// Writes it, in one commit; nothing is owed of it then.
    pub fn set_mark(&mut self, now: Timestamp, name: &str, value: String) -> Result<(), CoreError> {
        let [key, _] = mark_keys(name);
        self.run(now, |core| {
            core.meta_writes.push((key, value));
            Ok(())
        })?;
        self.owed_marks.remove(name);
        Ok(())
    }

    /// A first value that could not be written alone goes with the next
    /// commit, in its transaction, so nothing this core does from here on is
    /// kept without it. It never replaces one that is there. A store that
    /// refuses the record alone gets it under a second key, and refusing
    /// both fails no commit: it is owed to the next one.
    pub fn owe_mark(&mut self, name: &str, value: String) {
        self.owed_marks.insert(name.to_string(), value);
    }

    /// The number of the newest id this core gave: later ones are greater,
    /// also after a restart, whatever the clock says.
    pub fn sequence(&self) -> u64 {
        self.state.counter
    }

    /// The owner's standing identity as it is now: a session takes it when
    /// its next worker opens it. One that is open is not disturbed (#1605).
    /// `own`: where the being's own text is in it, in bytes.
    pub fn set_standing_identity(&mut self, text: String, own: Option<(usize, usize)>) {
        self.config.adapter.standing_identity = Some(text);
        self.config.adapter.own_text = own;
    }

    /// Deliveries a surface should publish, oldest first. A late text of a
    /// stopped or paused conversation waits for the human (#1680).
    pub fn pending_deliveries(&self, surface: Surface) -> Vec<Delivery> {
        let mut out: Vec<Delivery> = self
            .state
            .idx
            .pending
            .iter()
            .filter_map(|id| self.state.deliveries.get(id))
            .filter(|d| d.destination.surface == surface && d.state == DeliveryState::Pending)
            .filter(|d| !self.late_text_waits(d))
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        out
    }

    /// How the notice begins that this delivery is, or is a later part of:
    /// the parts of one are made together, in order.
    #[must_use]
    pub fn notice_begins<'a>(&'a self, d: &'a Delivery) -> &'a str {
        let same = |x: &&Delivery| {
            x.part == 0
                && x.id < d.id
                && (x.created_at, x.parts) == (d.created_at, d.parts)
                && x.destination == d.destination
        };
        let first = (d.part > 0)
            .then(|| self.notices(d.destination.surface).filter(same))
            .and_then(|all| all.max_by(|a, b| a.id.cmp(&b.id)));
        &first.unwrap_or(d).text
    }

    /// Every original, as recorded.
    pub fn originals(&self) -> impl Iterator<Item = &Original> {
        self.state.originals.values()
    }

    /// Something heard whose turn has others, heard before it: the first of
    /// them, which has the one answer of them all. None: it is the first
    /// itself, or its model has not read it yet.
    #[must_use]
    pub fn answered_with(&self, o: &Original) -> Option<&Original> {
        if matches!(
            o.phase,
            Phase::Queued | Phase::Submitting | Phase::RetainedUnsent { .. }
        ) {
            return None;
        }
        let turn = (self.state.turns.values())
            .filter(|t| t.originals.contains(&o.id) && !t.unread.contains(&o.id))
            .max_by_key(|t| (t.started_at, &t.id))?;
        let mut originals = turn.originals.iter();
        originals
            .find_map(|id| self.state.originals.get(id).filter(|o| o.heard().is_some()))
            .filter(|first| first.id != o.id)
    }

    /// Every delivery, as recorded.
    pub fn deliveries(&self) -> impl Iterator<Item = &Delivery> {
        self.state.deliveries.values()
    }

    /// Whether a turn has not ended: what it said may still prove to be its
    /// answer.
    #[must_use]
    pub fn turn_goes_on(&self, turn: &TurnId) -> bool {
        self.state.turns.get(turn).is_some_and(Turn::is_live)
    }

    /// The notices of the core's own (no turn wrote them) made since then for
    /// a conversation's own place on a surface, newest first.
    #[must_use]
    pub fn notices_here(
        &self,
        conv: &ConversationId,
        surface: Surface,
        since: Timestamp,
    ) -> Vec<&Delivery> {
        let mut here: Vec<&Delivery> = self
            .notices(surface)
            .filter(|d| d.destination.conversation == conv.0 && d.created_at >= since)
            .collect();
        here.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        here
    }

    /// Whether this person wrote in the conversation on that surface after
    /// that message of it, by the surface's own numbers.
    #[must_use]
    pub fn wrote_after(
        &self,
        conv: &ConversationId,
        (surface, person): (Surface, &Author),
        message: i64,
    ) -> bool {
        self.state.originals.values().any(|o| {
            let at = o.return_address.message.as_ref();
            &o.conversation == conv
                && o.surface == surface
                && &o.author == person
                && at
                    .and_then(|m| m.parse().ok())
                    .is_some_and(|m: i64| m > message)
        })
    }

    fn notices(&self, surface: Surface) -> impl Iterator<Item = &Delivery> {
        self.state.deliveries.values().filter(move |d| {
            d.destination.surface == surface && d.kind == DeliveryKind::Notice && d.turn.is_none()
        })
    }

    /// Records that a delivery is being handed to the surface. Must be
    /// committed before the surface call. Refused for a late text that must
    /// wait: a Stop may have come after the surface read it.
    pub fn delivery_sending(&mut self, now: Timestamp, id: &DeliveryId) -> Result<(), CoreError> {
        if self
            .state
            .deliveries
            .get(id)
            .is_some_and(|d| self.late_text_waits(d))
        {
            return Err(CoreError::DeliveryTransition(id.clone()));
        }
        self.delivery_transition(now, id, |d, now| match d.state {
            DeliveryState::Pending => Some(DeliveryState::Sending {
                since: now,
                edits: None,
            }),
            _ => None,
        })
    }

    /// The surface acknowledged the delivery.
    pub fn delivery_published(
        &mut self,
        now: Timestamp,
        id: &DeliveryId,
        message: Option<String>,
    ) -> Result<(), CoreError> {
        // One commit: the delivery's acknowledgement and the publication
        // receipts of the originals it covers (and only those) are written
        // together, so neither is durable without the other.
        self.run(now, |core| {
            core.delivery_transition(now, id, move |d, now| match d.state {
                DeliveryState::Sending { .. } | DeliveryState::Uncertain { .. } => {
                    Some(DeliveryState::Published { message, at: now })
                }
                _ => None,
            })?;
            let d = delivery(core, id)?;
            if matches!(d.kind, DeliveryKind::Answer | DeliveryKind::File) {
                for oid in &d.covers {
                    core.publication_receipt(oid);
                }
            }
            Ok(())
        })
    }

    /// The surface proved the delivery was not published (refused before
    /// accepting it); it is retried.
    pub fn delivery_unsent(&mut self, now: Timestamp, id: &DeliveryId) -> Result<(), CoreError> {
        self.delivery_transition(now, id, |d, _| match d.state {
            DeliveryState::Sending { .. } => Some(DeliveryState::Pending),
            _ => None,
        })
    }

    /// The delivery was handed over and its acknowledgement was lost: it
    /// stays uncertain. The turn's result and the conversation are untouched.
    pub fn delivery_unacknowledged(
        &mut self,
        now: Timestamp,
        id: &DeliveryId,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let lost = core.uncertain_attempt();
            core.delivery_transition(now, id, |d, _| match d.state {
                DeliveryState::Sending { .. } => Some(lost),
                _ => None,
            })?;
            let d = delivery(core, id)?;
            core.file_unconfirmed(&d);
            Ok(())
        })
    }

    /// A new uncertain attempt, numbered in the commit that writes it.
    pub(crate) fn uncertain_attempt(&mut self) -> DeliveryState {
        self.state.counter += 1;
        DeliveryState::Uncertain {
            since: self.now,
            revision: self.state.counter,
        }
    }

    pub(crate) fn delivery_transition(
        &mut self,
        now: Timestamp,
        id: &DeliveryId,
        f: impl FnOnce(&Delivery, Timestamp) -> Option<DeliveryState>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let mut d = delivery(core, id)?;
            let next = f(&d, core.now).ok_or_else(|| CoreError::DeliveryTransition(id.clone()))?;
            let was = std::mem::replace(&mut d.state, next);
            settle_progress(&mut d, was, core.now);
            let name = delivery_state(&d.state);
            core.put_delivery(d);
            core.emit(EventKind::Delivery {
                delivery: id.clone(),
                state: name.into(),
                by: None,
                reason: None,
            });
            Ok(())
        })
    }

    pub(crate) fn external_original(
        &mut self,
        sid: &SessionId,
        id: Option<String>,
        label: String,
        text: String,
    ) {
        let Some(mut s) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        let dedup = id.map(|id| format!("external:{id}"));
        if dedup.as_ref().is_some_and(|key| {
            let key = (s.conversation.clone(), Producer::Own, key.clone());
            self.state.dedup.contains_key(&key)
        }) {
            return;
        }
        s.external_writes = true;
        let conversation = s.conversation.clone();
        self.put_session(s);
        self.outside_input(
            &conversation,
            &Author::ExternalWriter {
                label: label.clone(),
            },
        );
        let id = OriginalId::new(self.next_id("o"));
        self.put_original(Original {
            id: id.clone(),
            conversation: conversation.clone(),
            author: Author::ExternalWriter { label },
            surface: Surface::Internal,
            kind: InputKind::Text,
            text,
            attachments: Vec::new(),
            return_address: crate::model::ReturnAddress {
                surface: Surface::Internal,
                conversation: conversation.0.clone(),
                message: None,
            },
            audience: crate::model::Audience::Everyone,
            receipts: Receipts {
                reception: self.now,
                incorporation: Some(self.now),
                publication: None,
                shown: None,
            },
            obligation: None,
            refers_to: None,
            consultation: None,
            phase: Phase::Answered,
            attempts: Vec::new(),
            declined_by: Vec::new(),
            wake: crate::model::WakeClass::Evidence,
            dedup,
            envelope: None,
            commission: None,
            again: None,
            speaks_to: None,
            project: None,
        });
        self.emit(EventKind::OriginalReceived {
            original: id,
            conversation,
        });
    }
}

fn core_conv(core: &Core, id: &ConversationId) -> Result<Conversation, CoreError> {
    core.conversation(id)
}

fn delivery(core: &Core, id: &DeliveryId) -> Result<Delivery, CoreError> {
    core.state
        .deliveries
        .get(id)
        .cloned()
        .ok_or_else(|| CoreError::UnknownDelivery(id.clone()))
}

/// The goal as the adapter sees it.
pub(crate) fn goal_view(goal: Option<&Goal>) -> GoalView {
    match goal {
        Some(g) => GoalView {
            objective: g.objective.clone(),
            revision: g.revision,
            status: Some(g.status),
            waiting: g
                .waiting
                .as_ref()
                .filter(|_| g.status == GoalStatus::Active)
                .map(crate::model::GoalWait::describe),
        },
        None => GoalView {
            objective: String::new(),
            revision: 0,
            status: None,
            waiting: None,
        },
    }
}

/// The human authority a turn consults under (`Core::chain_authority`).
pub(super) enum Authority {
    /// A human original: in the turn, or the one a chain's result refers to.
    Human(OriginalId),
    /// The goal a human set, at this revision, and that human.
    Goal(u64, Author),
    /// A chain's result whose authority ended (a stop, a withdrawn goal).
    Revoked,
    /// No human authority.
    None,
}

/// A person's goal command ([`Core::human_goal`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HumanGoal {
    /// `/goal`: what the goal is.
    Show,
    /// `/goal OBJECTIVE`: sets (or replaces) the goal and starts it.
    Set(String),
    /// `/goal pause`.
    Pause,
    /// `/goal resume`: a paused goal, or one that waits or was braked, goes on.
    Resume,
    /// `/goal clear`.
    Clear,
}

/// What a person's goal command did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalChange {
    /// Shown; nothing changed.
    Shown,
    /// Set, at a new revision.
    Set,
    /// Paused, at a new revision.
    Paused,
    /// Not paused: it was not active (already paused).
    NotActive,
    /// Resumed, at a new revision.
    Resumed,
    /// Not resumed: nothing was paused, waiting or braked.
    NotPaused,
    /// Cleared, at a new revision.
    Cleared,
    /// There is no goal (none, or a completed one); nothing changed.
    NoGoal,
}

/// The outcome of [`Core::human_goal`], for the answer to the person.
#[derive(Debug, Clone, PartialEq)]
pub struct GoalReport {
    /// What it did.
    pub change: GoalChange,
    /// The goal after it.
    pub goal: Option<Goal>,
    /// The conversation itself is stopped: nothing runs until its Resume.
    pub stopped: bool,
    /// A turn runs now.
    pub running: bool,
    /// The loop brake holds the active goal: it goes on after the next
    /// message, request or result, or the human's `/goal resume`.
    pub braked: bool,
    /// The core will continue the goal (now, after the running turn, or
    /// after the conversation's Resume).
    pub goes_on: bool,
    /// Active, but kept from before goals went on by themselves on its
    /// harness: a `/goal resume` or a new goal starts it.
    pub dormant: bool,
    /// Its session has no worker now: nothing goes on until one is back.
    pub away: bool,
    /// Somebody else's words came last: it changes no other conversation's
    /// goal until the person writes there.
    pub for_another: bool,
}

/// The name of a delivery's state in its events.
pub(crate) const fn delivery_state(state: &DeliveryState) -> &'static str {
    match state {
        DeliveryState::Pending => "pending",
        DeliveryState::Sending { .. } => "sending",
        DeliveryState::Published { .. } => "published",
        DeliveryState::Uncertain { .. } => "uncertain",
        DeliveryState::Resolved { .. } => "resolved",
    }
}

/// What a progress text (#1931) becomes with its new state. One that left an
/// edit unconfirmed may be in that message: it is written there again, or
/// taken out if its answer has a message of its own by now. One of those that
/// was in no edit is owed to nobody.
pub(crate) fn settle_progress(d: &mut Delivery, was: DeliveryState, now: Timestamp) {
    let moved = matches!(d.progress, Some(ProgressText::Moved { .. }));
    match (&d.state, was) {
        (
            DeliveryState::Pending,
            DeliveryState::Sending {
                edits: Some(message),
                ..
            },
        ) => {
            if moved {
                d.state = DeliveryState::Published {
                    message: Some(message),
                    at: now,
                };
            } else {
                d.progress = Some(ProgressText::Tried { message });
            }
        }
        (DeliveryState::Pending | DeliveryState::Uncertain { .. }, _) if moved => {
            d.state = DeliveryState::Resolved {
                action: ResolveAction::Dismissed,
            };
            d.progress = Some(ProgressText::Gone);
        }
        _ => {}
    }
}

/// Done, in words.
pub(crate) fn said(note: String) -> ControllerReply {
    ControllerReply::Ok {
        goal: None,
        consultation: None,
        topic: None,
        note: Some(note),
    }
}

/// Why a project's conversation does not do this itself, and what it does.
fn main_only(op: &ControllerOp) -> Option<&'static str> {
    match op {
        ControllerOp::GoalSet { .. }
        | ControllerOp::GoalClear
        | ControllerOp::GoalPause
        | ControllerOp::GoalResume
        | ControllerOp::TopicGoal { .. } => Some(
            "Goals belong to the main conversation, not to a project's: what is asked here is a commission, which stays open until you report it done.",
        ),
        ControllerOp::GoalWait { .. } => Some(
            "A project's conversation has no goal to park: register what you wait for with register_worker (a file, a unit or a time), report progress and end the turn; its end wakes you.",
        ),
        ControllerOp::CreateTopic { .. } => {
            Some("Topics belong to the main conversation: say in your answer that one is needed.")
        }
        _ => None,
    }
}
