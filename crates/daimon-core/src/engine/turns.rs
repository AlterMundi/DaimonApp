//! Turns: adapter events, the single terminal outcome, results that are
//! written once, answers addressed from the originals they cover, and
//! recovery after a worker or the core went away.

use std::collections::BTreeMap;

use super::control::{ResumeEnd, delivery_state, settle_progress};
use super::door::{Stage, To};
use super::{Core, Effect, conformance_key};
use crate::contract::{
    AdapterEvent, CONTRACT_VERSION, ControllerOp, Holder, InterruptSupport, RecoveredTurn, Request,
    SteerAck,
};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{
    AttemptId, ConsultationId, ConversationId, Listened, OriginalId, SessionId, Timestamp, TurnId,
};
use crate::model::{
    AttemptState, AttemptVia, Audience, CommissionState, ConsultationState, Delivery, DeliveryKind,
    DeliveryState, EarlyStop, Evidence, EvidenceKind, Failures, FenceReason, InterruptCause,
    InterruptReason, ObligationState, Original, Phase, RefusalReason, RestoreCause, ResultPart,
    ReturnAddress, SessionState, SpeaksTo, Spend, Surface, Turn, TurnFile, TurnResult, TurnState,
};
use crate::provenance::{Born, Provenance, Statement};
use crate::segment::{Cut, Piece};

/// What a return appends to the consulted answer: the human's corrections
/// since the question, as context.
pub(crate) const CORRECTIONS: &str = "\n\nSince the question, the human also wrote: ";

impl Core {
    /// Handles one event from a session's worker.
    pub fn on_adapter(
        &mut self,
        now: Timestamp,
        session: &SessionId,
        event: AdapterEvent,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            if let Some(event) = core.hold_for_look(session, event) {
                core.adapter_event(session, event);
            }
            Ok(())
        })
    }

    /// The session's worker went away (exit, crash, closed pipe).
    pub fn on_adapter_exit(
        &mut self,
        now: Timestamp,
        session: &SessionId,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.looks_end(session);
            core.worker_gone(session, true);
            Ok(())
        })
    }

    /// The host tried to end a session's worker, and did not see that this
    /// process and all it started have ended. [`Core::on_adapter_exit`] says
    /// when it did.
    /// Also for a worker that never sent its descriptor: what may still run
    /// is accounted for until its end is observed (#1870 review).
    pub fn on_adapter_unended(&mut self, session: &SessionId, process: u32) {
        self.links.entry(session.clone()).or_default().unended = Some((process, self.listened));
    }

    /// The end of a worker nobody was to be told of (it was ended for a
    /// handover) is seen after all: the session has no worker any more. True
    /// when one is wanted since ([`Core::release_handover`]), and the host then
    /// says so by [`Core::on_adapter_exit`].
    pub fn on_adapter_end_seen(&mut self, session: &SessionId, process: u32) -> bool {
        let ended = |l: &&super::Link| l.unended.is_some_and(|(p, _)| p == process);
        let Some(link) = self.links.get(session).filter(ended) else {
            return false;
        };
        let wanted = link.ending.is_some();
        if !wanted {
            self.links.remove(session);
        }
        wanted
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn adapter_event(&mut self, sid: &SessionId, event: AdapterEvent) {
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        self.saw_work(sid, &event);
        self.after_rest(sid, &event);
        let failed = matches!(event, AdapterEvent::RelocateFailed { .. });
        let link = self.links.get_mut(sid);
        let unmoved = link.is_some_and(|l| std::mem::replace(&mut l.unmoved, failed));
        match event {
            AdapterEvent::Descriptor { descriptor } => self.on_descriptor(&session, descriptor),
            AdapterEvent::Opened {
                native_session,
                identity,
                recovered,
            } => {
                if !self.link(sid).open_sent {
                    return; // Not asked to open: nothing to accept.
                }
                let (kind, reported) = match identity {
                    crate::contract::IdentityCheck::Readback { identity } => ("readback", identity),
                    crate::contract::IdentityCheck::Attestation { identity } => {
                        ("attestation", identity)
                    }
                };
                let expected = self
                    .state
                    .conversations
                    .get(&session.conversation)
                    .map(|c| format!("{}@{}", c.embodiment.being, c.embodiment.embodiment));
                if expected.as_deref() != Some(reported.as_str()) {
                    // The session is not opened as someone else: its
                    // originals stay queued.
                    self.fence(sid, FenceReason::IdentityMismatch { reported });
                    return;
                }
                let mut s = session;
                let again = s.native_session.replace(native_session).is_some();
                s.identity = Some(format!("{kind}:{reported}"));
                // A worker that said why it did not open may wait for that to
                // end, and open then.
                if matches!(
                    s.state,
                    SessionState::Opening
                        | SessionState::Fenced {
                            reason: FenceReason::OpenFailed { .. }
                        }
                ) {
                    s.state = SessionState::Open;
                }
                self.follow_parent(&mut s);
                let relocating = s.relocating_to.clone();
                let conversation = s.conversation.clone();
                self.put_session(s);
                self.emit(EventKind::SessionState {
                    session: sid.clone(),
                    state: "open".into(),
                });
                // One that is to follow its parent serves only once it did.
                if relocating.is_none() || !self.state.is_child(&conversation) {
                    self.failures.remove(sid);
                    self.open_again(sid);
                } else if let Some(f) = self.failures.get_mut(sid) {
                    f.holder = None; // Nobody keeps it: it opened.
                }
                // Before the session serves: what this worker reports as lost
                // ran in an earlier one, and ends nothing here.
                self.apply_recovered(sid, recovered);
                self.close_attempts(sid);
                self.left.remove(sid);
                if let Some(link) = self.links.get_mut(sid) {
                    link.opened = true;
                    link.since = Some(self.now);
                    let cause = if again {
                        RestoreCause::Restarted
                    } else {
                        RestoreCause::Opened
                    };
                    link.began = Some((cause, self.now));
                }
                if let Some(workspace) = relocating {
                    self.send(sid, Request::Relocate { workspace });
                }
                self.sync_goal(sid);
            }
            AdapterEvent::OpenFailed {
                reason,
                ended,
                account,
                gone,
                waits,
                holder,
            } => {
                let link = self.links.entry(sid.clone()).or_default();
                if ended {
                    link.alone = true;
                    self.left.remove(sid);
                }
                // One that opened and then said so has its turn's own end,
                // but where it says it after a move: that one is open no more.
                if unmoved
                    && let Some(link) = self.links.get_mut(sid)
                    && std::mem::take(&mut link.opened)
                {
                    self.arm_resume(&session.conversation);
                }
                let opened = self.link(sid).opened;
                if gone && (self.history_gone(sid) || opened) {
                    return;
                }
                let link = self.links.entry(sid.clone()).or_default();
                link.gave_up = !waits;
                self.failures.entry(sid.clone()).or_default().holder = holder;
                self.did_not_open(sid, &reason);
                if let Some(f) = self.failures.get_mut(sid) {
                    f.account = account;
                }
                self.fence(sid, FenceReason::OpenFailed { reason });
            }
            AdapterEvent::Prepared { turn } => self.on_prepared(sid, &turn),
            AdapterEvent::ProjectGiven { turn, subagents } => {
                self.project_given(sid, &turn, subagents);
            }
            AdapterEvent::Accepted { turn, attempt } => {
                self.acknowledge(sid, Some(&turn), &attempt, SteerAck::Incorporated);
            }
            AdapterEvent::Steered {
                attempt,
                ack,
                unread,
            } => {
                if unread && self.unread_after(&attempt, ack) {
                    self.taken_unread(sid, &attempt);
                }
                self.acknowledge(sid, None, &attempt, ack);
            }
            AdapterEvent::SteerRead { attempt } => self.steer_read(sid, &attempt),
            AdapterEvent::Progress { turn, text } => self.draft(sid, &turn, text),
            AdapterEvent::Message { turn, number, text } => {
                self.message(sid, &turn, number, text);
            }
            AdapterEvent::Silent { turn } => self.silent(sid, &turn),
            AdapterEvent::Work { turn, spend, tools } => {
                let ours = self
                    .state
                    .turns
                    .get(&turn)
                    .is_some_and(|t| &t.session == sid);
                if let Some(n) = tools.filter(|_| ours) {
                    self.tools
                        .retain(|t, _| self.state.idx.live_turns.contains(t));
                    self.tools.insert(turn, n);
                }
                if let Some(mut g) = self
                    .state
                    .goals
                    .get(&session.conversation)
                    .filter(|_| ours && spend != Spend::default())
                    .cloned()
                {
                    g.accounting.tokens += spend.tokens;
                    g.accounting.seconds += spend.seconds;
                    self.put_goal(g);
                }
            }
            AdapterEvent::Outcome {
                turn,
                result,
                ran_tool,
                stopped_early,
            } => {
                if self
                    .state
                    .turns
                    .get(&turn)
                    .is_some_and(|t| t.session == *sid)
                {
                    self.count_idle(&turn, &result, ran_tool);
                    self.back_off_idle(&turn, &result, ran_tool);
                    self.stopped_early(&turn, stopped_early);
                    let refused = matches!(result, TurnResult::RefusedBeforeWork { .. });
                    self.continuity_refused(sid, &turn, refused);
                    self.finish(&turn, result);
                }
            }
            AdapterEvent::LateText { id, turn, text } => {
                self.late_text(&session, &id, turn.as_ref(), &text);
            }
            AdapterEvent::ControllerCall {
                call,
                turn,
                op: ControllerOp::History(ask),
            } => self.recall(sid, call, turn.as_ref(), ask),
            AdapterEvent::ControllerCall { call, turn, op } => {
                let reply = if self.link(sid).caps().controller_tools {
                    self.controller_op(sid, turn.as_ref(), Some(call.0.as_str()), op)
                } else {
                    crate::contract::ControllerReply::Refused {
                        reason: crate::contract::ControllerRefusal::NotDeclared,
                    }
                };
                self.send(sid, Request::Controller { call, reply });
            }
            AdapterEvent::ContinuationRequest {
                request,
                goal_revision,
            } => self.on_continuation_request(sid, request, goal_revision),
            AdapterEvent::GoalSynced { .. } => {}
            AdapterEvent::Relocated { workspace } => self.on_relocated(sid, workspace),
            AdapterEvent::RelocateFailed { workspace, reason } => {
                if workspace.is_none_or(|w| session.relocating_to.as_ref() == Some(&w)) {
                    if let Some(link) = self.links.get_mut(sid) {
                        link.not_moved = Some(reason.clone());
                    }
                    self.not_moved(session, &reason);
                }
            }
            AdapterEvent::Probed { result } => self.on_probed(sid, &result),
            AdapterEvent::Transcript { path } => {
                let mut s = session;
                if s.transcript.as_deref() != Some(path.as_str()) {
                    s.transcript = Some(path);
                    self.put_session(s);
                }
            }
            AdapterEvent::WriterYielded { handover, evidence } => {
                let now = self.now;
                if let Some(link) = self.links.get_mut(sid) {
                    link.writer_yield = Some((handover, evidence, now));
                }
            }
            AdapterEvent::ExternalOriginal { id, label, text } => {
                self.external_original(sid, id, label, text);
            }
            AdapterEvent::Halted {
                order,
                runs,
                background,
            } => self.on_halted(sid, order, runs, background),
            AdapterEvent::Rests { runs } => self.on_rests(sid, runs),
            AdapterEvent::Background {
                tasks,
                ids,
                ended,
                told,
                reading,
            } => {
                if let Some(link) = self.links.get_mut(sid) {
                    link.reading = reading;
                }
                self.on_background(sid, tasks, &ids, &ended, &told);
            }
            AdapterEvent::Compacting { turn, now } => self.compacting(sid, &turn, now),
            AdapterEvent::Compacted { turn } => {
                if let Some(turn) = turn {
                    self.compacting(sid, &turn, false);
                }
                self.on_compacted(sid);
            }
            AdapterEvent::RestoreRequest { request } => self.on_restore_request(sid, request),
            AdapterEvent::Restored { request, bytes } => self.on_restored(sid, &request, bytes),
            AdapterEvent::NotRestored { why } => self.not_restored(sid, why),
        }
    }

    /// The turn's latest draft. An adapter that names the audience of each
    /// part only in the outcome has none: nobody knows yet who may read it.
    pub(crate) fn draft(&mut self, sid: &SessionId, turn: &TurnId, text: String) {
        if self.link(sid).caps().part_audiences {
            return;
        }
        if let Some(mut t) = self.state.turns.get(turn).cloned() {
            if t.is_live() && &t.session == sid {
                t.progress.push(text);
                let keep = self.config.progress_keep;
                if t.progress.len() > keep {
                    let cut = t.progress.len() - keep;
                    t.progress.drain(..cut);
                }
                // A draft is replaceable: kept in memory, not written (a4).
                // Exposure, outcome, receipts and spend stay durable.
                self.put_turn_volatile(t);
            }
        }
    }

    fn on_descriptor(&mut self, session: &crate::model::Session, d: crate::contract::Descriptor) {
        let sid = session.id.clone();
        let compatible =
            d.contract.compatible_with(CONTRACT_VERSION) && d.capabilities.interrupt.is_some();
        let version_changed = session
            .harness_version
            .as_ref()
            .is_some_and(|v| v != &d.version);
        let conformant = !self.config.require_conformance
            || self
                .state
                .conformance
                .contains_key(&conformance_key(&d.harness, &d.version, &d.profile));
        let link = self.links.entry(sid.clone()).or_default();
        link.descriptor = Some(d.clone());
        link.open_sent = false;
        link.opened = false;
        link.probe = None;
        if d.harness != session.harness.0 {
            self.fence(
                &sid,
                FenceReason::HarnessMismatch {
                    declared: d.harness.clone(),
                },
            );
            self.effect(Effect::End {
                session: sid,
                restart: false,
            });
            return;
        }
        if !compatible {
            self.fence(&sid, FenceReason::IncompatibleContract);
            self.effect(Effect::End {
                session: sid,
                restart: false,
            });
            return;
        }
        let needs_probe = SessionState::Fenced {
            reason: FenceReason::NeedsProbe,
        };
        if version_changed || session.state == needs_probe {
            // F16: a harness version change re-runs probe and the profile.
            // A session still fenced for its probe is probed by every new
            // worker, also of the same version: the probe that fenced it may
            // have failed for a cause this worker no longer has.
            if session.state != needs_probe {
                self.fence(&sid, FenceReason::NeedsProbe);
            }
            self.send(&sid, Request::Probe);
            return;
        }
        if !conformant {
            self.fence(&sid, FenceReason::NeedsConformance);
            return;
        }
        let mut s = session.clone();
        if s.harness_version.is_none() {
            s.harness_version = Some(d.version);
        }
        // A new worker gets a new chance to open as the right identity.
        if matches!(
            s.state,
            SessionState::Fenced {
                reason: FenceReason::IdentityMismatch { .. }
                    | FenceReason::HarnessMismatch { .. }
                    | FenceReason::OpenFailed { .. }
                    | FenceReason::Uncertain { .. }
            }
        ) {
            s.state = SessionState::Opening;
        }
        if s != *session {
            self.put_session(s);
        }
    }

    fn on_probed(&mut self, sid: &SessionId, result: &crate::contract::ProbeResult) {
        let Some(mut s) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        let link = self.links.entry(sid.clone()).or_default();
        link.probe = Some(result.clone());
        link.probe_at = Some(self.now);
        let Some(d) = link.descriptor.clone() else {
            return;
        };
        if s.state
            != (SessionState::Fenced {
                reason: FenceReason::NeedsProbe,
            })
        {
            return;
        }
        if !result.healthy || result.version != d.version {
            // It stays fenced, and is not silent: it is tried again with a
            // new worker (and so a new probe), later each time, at once when
            // its human writes, and its human is told (#1665).
            let shown = |v: &str| {
                if v.trim().is_empty() {
                    "unknown".to_string()
                } else {
                    v.to_string()
                }
            };
            let why = if result.healthy {
                format!(
                    "its harness probe reports version {} where its worker declared {}",
                    shown(&result.version),
                    shown(&d.version)
                )
            } else {
                format!(
                    "its harness probe is unhealthy (version {})",
                    shown(&result.version)
                )
            };
            self.emit(EventKind::SessionState {
                session: sid.clone(),
                state: "probe failed".into(),
            });
            self.did_not_open_told(sid, &why, 1);
            return;
        }
        if let Some(f) = self.failures.get_mut(sid) {
            // It passed: no new worker is due for it.
            f.retry_at = None;
        }
        let conformant = !self.config.require_conformance
            || self
                .state
                .conformance
                .contains_key(&conformance_key(&d.harness, &d.version, &d.profile));
        s.harness_version = Some(d.version);
        s.state = if conformant {
            SessionState::Opening
        } else {
            SessionState::Fenced {
                reason: FenceReason::NeedsConformance,
            }
        };
        self.put_session(s);
        self.emit(EventKind::SessionState {
            session: sid.clone(),
            state: "probed".into(),
        });
    }

    fn on_prepared(&mut self, sid: &SessionId, turn: &TurnId) {
        let Some(mut t) = self.state.turns.get(turn).cloned() else {
            return;
        };
        if t.state != TurnState::Preparing || &t.session != sid {
            return;
        }
        // An adapter takes its requests in order: whatever became of a move
        // asked before this turn, it said it before this.
        let placed = self.in_place(sid);
        let fenced = (self.state.sessions.get(sid))
            .is_some_and(|s| matches!(s.state, SessionState::Fenced { .. }));
        // A stop, a hold or an interrupt requested before the adapter
        // prepared: nothing is committed. The turn is withdrawn (its originals
        // are proven unsent and wait) and the adapter drops what it prepared.
        let stopped = self.must_rest(&t.conversation);
        // A continuation is exposed only for the goal as it is now: active,
        // not waiting, at the revision it was checked against (a pause, a new
        // goal or a wait between Prepare and Prepared withdraws it).
        let stale_goal = match t.kind {
            crate::model::TurnKind::Continuation { goal_revision } => {
                !self.state.goals.get(&t.conversation).is_some_and(|g| {
                    g.status == crate::model::GoalStatus::Active
                        && g.waiting.is_none()
                        && g.revision == goal_revision
                })
            }
            crate::model::TurnKind::Originals => false,
        };
        if stopped
            || fenced
            || !placed
            || stale_goal
            || t.interrupt_requested.is_some()
            || self.held(&t.conversation, sid)
        {
            self.finish_withdrawn(&t);
            self.send(sid, Request::Interrupt { turn: turn.clone() });
            self.move_unanswered(sid);
            return;
        }
        // A continuation goes only to the goal it was decided for, as it is
        // now: paused, cleared or changed while the adapter prepared, its
        // prompt is withdrawn, and what comes next is the human's (as the
        // kit's own check before it gives a granted continuation).
        if let crate::model::TurnKind::Continuation { goal_revision } = t.kind {
            let current = self.state.goals.get(&t.conversation).is_some_and(|g| {
                g.status == crate::model::GoalStatus::Active && g.revision == goal_revision
            });
            if !current {
                self.finish_withdrawn(&t);
                self.resume.remove(&t.conversation);
                self.send(sid, Request::Interrupt { turn: turn.clone() });
                return;
            }
        }
        // Exposure is recorded (and committed) before commit is sent.
        for mut a in self.attempts_of(turn) {
            if a.state == AttemptState::Pending {
                a.state = AttemptState::ExposedUnconfirmed;
                a.evidence.push(Evidence {
                    at: self.now,
                    kind: EvidenceKind::Exposed,
                });
                self.put_attempt(a);
            }
        }
        t.state = TurnState::Running;
        self.put_turn(t);
        self.continuity_prepared(sid, turn);
        self.send(sid, Request::Commit { turn: turn.clone() });
    }

    pub(crate) fn attempts_of(&self, turn: &TurnId) -> Vec<crate::model::Attempt> {
        self.state
            .attempts
            .values()
            .filter(|a| &a.turn == turn)
            .cloned()
            .collect()
    }

    /// An acknowledgement of an attempt, on time or late. A late one adds
    /// evidence to the same attempt and never opens a new one (B2).
    fn acknowledge(
        &mut self,
        sid: &SessionId,
        turn: Option<&TurnId>,
        attempt: &AttemptId,
        ack: SteerAck,
    ) {
        let Some(mut a) = self.state.attempts.get(attempt).cloned() else {
            return;
        };
        // A receipt counts only for an attempt of a turn of the session that
        // sends it (and of the turn it names): a dissociated receipt changes
        // nothing anywhere.
        if turn.is_some_and(|t| t != &a.turn) {
            return;
        }
        let Some(turn) = self.state.turns.get(&a.turn).cloned() else {
            return;
        };
        if &turn.session != sid {
            return;
        }
        let late = !turn.is_live() || turn.state == TurnState::Recovering;
        match (a.state, ack) {
            (AttemptState::Incorporated | AttemptState::NotSent, _) => return,
            (_, SteerAck::Incorporated) => {
                a.state = AttemptState::Incorporated;
                a.evidence.push(Evidence {
                    at: self.now,
                    kind: if late {
                        EvidenceKind::LateAcknowledged
                    } else {
                        EvidenceKind::Acknowledged
                    },
                });
            }
            (_, SteerAck::Declined) => {
                a.state = AttemptState::NotSent;
                a.evidence.push(Evidence {
                    at: self.now,
                    kind: EvidenceKind::Declined,
                });
            }
        }
        let via = a.via;
        let state = a.state;
        let oid = a.original.clone();
        let current = self.current(&a);
        self.put_attempt(a);
        if !current {
            return;
        }
        if self.open_attempts(sid).is_empty()
            && let Some(link) = self.links.get_mut(sid)
        {
            link.steers_since = None;
        }
        let Some(mut o) = self.state.originals.get(&oid).cloned() else {
            return;
        };
        if state == AttemptState::NotSent {
            self.force_phase(&oid, Phase::Queued);
            return;
        }
        // Incorporated.
        if o.receipts.incorporation.is_none() {
            o.receipts.incorporation = Some(self.now);
        }
        self.put_original(o.clone());
        if !turn.originals.contains(&oid) || turn.read.contains(&oid) {
            let mut t = turn.clone();
            if !t.originals.contains(&oid) {
                t.originals.push(oid.clone());
            }
            // Read before this answer: it is one of the turn's like any other.
            t.read.retain(|o| o != &oid);
            self.put_turn(t);
        }
        if !late {
            self.set_phase(&oid, Phase::Accepted);
            return;
        }
        // Late: the turn already ended (or is being recovered).
        if let TurnState::Finished { result, .. } = &turn.state {
            match result {
                TurnResult::Completed { parts, files } => {
                    self.answer_late(&turn.id, &oid, parts, files);
                }
                TurnResult::Interrupted { cause, .. } if asked_to_stop(&turn) => {
                    self.after_cut(&turn, cause, &oid);
                    if matches!(cause, InterruptCause::QuotaAfterWork { .. })
                        && !self.owes_cut(&turn)
                    {
                        self.tell_quota(&turn, vec![oid.clone()]);
                    }
                }
                // What its turn told was not told for this one.
                _ => self.mark_uncertain(&oid, &turn),
            }
        } else if via == AttemptVia::Steer || o.phase == Phase::Submitting {
            self.set_phase(&oid, Phase::Accepted);
        }
    }

    /// Changes a phase without the uncertain guard (used when new evidence
    /// proves a fact about an uncertain original).
    pub(crate) fn force_phase(&mut self, id: &OriginalId, phase: Phase) {
        if let Some(mut o) = self.state.originals.get(id).cloned() {
            if o.phase != phase {
                o.phase = phase;
                let name = o.phase.name().to_string();
                self.put_original(o);
                self.emit(EventKind::PhaseChanged {
                    original: id.clone(),
                    phase: name,
                });
            }
        }
    }

    /// The wait before an original refused before work is offered again:
    /// `retry_backoff_ms` after its first refusal, doubled for each further
    /// refusal of the same original, at most `retry_backoff_max_ms`.
    /// Refusals are counted from its attempts (each one's turn ended
    /// `refused_before_work`), so the schedule survives a restart.
    fn retry_delay(&self, oid: &OriginalId) -> u64 {
        let refusals = self.state.originals.get(oid).map_or(0, |o| {
            o.attempts
                .iter()
                .filter_map(|a| self.state.attempts.get(a))
                .filter(|a| {
                    a.state == AttemptState::NotSent
                        && self.state.turns.get(&a.turn).is_some_and(|t| {
                            matches!(
                                t.state,
                                TurnState::Finished {
                                    result: TurnResult::RefusedBeforeWork { .. },
                                    ..
                                }
                            )
                        })
                })
                .count()
        });
        self.backoff(u32::try_from(refusals).unwrap_or(u32::MAX))
    }

    /// The wait after so many failures in a row.
    pub(crate) fn backoff(&self, failures: u32) -> u64 {
        let doublings = failures.saturating_sub(1).min(32);
        let base = self.config.retry_backoff_ms;
        base.saturating_mul(1u64 << doublings)
            .min(self.config.retry_backoff_max_ms.max(base))
    }

    /// Writes a turn's one result and settles what it covers. A turn that
    /// already has a result keeps it: an outcome is written once.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn finish(&mut self, tid: &TurnId, result: TurnResult) {
        let Some(mut turn) = self.state.turns.get(tid).cloned() else {
            return;
        };
        if !turn.is_live() {
            return;
        }
        let past_deadline = self.past_deadline(&turn);
        if matches!(
            &result,
            TurnResult::Interrupted { cause, .. }
                if !matches!(cause, InterruptCause::QuotaAfterWork { .. })
        ) {
            turn.stopped_early.clone_from(&past_deadline);
        }
        if let TurnResult::Completed { files, .. } = &result {
            turn.refused = self.take_files(&turn, files);
        }
        turn.for_another = self.acts_for(&turn.conversation, Some(&turn)).is_some();
        turn.compacts_no_more(self.now);
        turn.state = TurnState::Finished {
            result,
            at: self.now,
        };
        // A turn refused before any work leaves no stop hook to wait for:
        // the refusal's backoff decides when the goal is tried again.
        if !matches!(
            turn.state,
            TurnState::Finished {
                result: TurnResult::RefusedBeforeWork { .. },
                ..
            }
        ) {
            self.hook_window
                .insert(turn.conversation.clone(), self.listened);
        }
        // Also of a turn that was cut: what it reported goes out by itself.
        turn.project_line = self.project_says(&turn).map(Statement::new);
        self.put_turn(turn.clone());
        let TurnState::Finished { result, .. } = &turn.state else {
            return;
        };
        let hold = self.count_failure(&turn, result);
        let stops = self.count_cut(&turn, result);
        self.project_read(&turn, result);
        self.wake_ended(&turn, result);
        self.resume_ended(
            &turn,
            match result {
                TurnResult::RefusedBeforeWork { reset, .. } => ResumeEnd::Refused(*reset),
                _ => ResumeEnd::Done,
            },
        );
        // No stop hook asks for the goal's next step where the harness has no
        // native goal: the core takes it, once the conversation is idle.
        if matches!(result, TurnResult::Completed { .. })
            && self.link(&turn.session).caps().native_goal.is_none()
        {
            self.arm_resume(&turn.conversation);
        }
        // After a cut nothing is repeated, and an active goal goes on by itself
        // in a turn that says so: the core's, for no stop hook is let past it.
        // It is owed also after routine attention took a turn in between.
        if self.cut_untold(&turn.conversation) && !self.resume.contains_key(&turn.conversation) {
            self.arm_resume(&turn.conversation);
        }
        if *result == TurnResult::Uncertain {
            self.left.insert(turn.session.clone());
        }
        self.emit(EventKind::TurnFinished {
            turn: tid.clone(),
            result: result_name(result).into(),
        });
        let mut exposed = Vec::new();
        let mut not_sent = Vec::new();
        for mut a in self.attempts_of(tid) {
            match (a.state, a.via) {
                (AttemptState::Pending, _) => {
                    a.state = AttemptState::NotSent;
                    a.evidence.push(Evidence {
                        at: self.now,
                        kind: EvidenceKind::WithdrawnBeforeExposure,
                    });
                    not_sent.push(a.original.clone());
                }
                (AttemptState::ExposedUnconfirmed, AttemptVia::Submit) => match result {
                    TurnResult::Completed { .. } => {
                        a.state = AttemptState::Incorporated;
                        a.evidence.push(Evidence {
                            at: self.now,
                            kind: EvidenceKind::Acknowledged,
                        });
                    }
                    TurnResult::RefusedBeforeWork { .. } => {
                        a.state = AttemptState::NotSent;
                        a.evidence.push(Evidence {
                            at: self.now,
                            kind: EvidenceKind::Declined,
                        });
                        not_sent.push(a.original.clone());
                    }
                    TurnResult::Interrupted { .. } => {
                        a.state = AttemptState::Unknown;
                        a.evidence.push(Evidence {
                            at: self.now,
                            kind: EvidenceKind::NoAcknowledgement,
                        });
                        exposed.push(a.original.clone());
                    }
                    // Asked for, as a steer is.
                    TurnResult::Uncertain => {}
                },
                (AttemptState::Incorporated, _) => exposed.push(a.original.clone()),
                (AttemptState::ExposedUnconfirmed, AttemptVia::Steer)
                | (AttemptState::NotSent | AttemptState::Unknown, _) => {}
            }
            self.put_attempt(a);
        }
        match result {
            TurnResult::Completed { parts, files } => {
                self.answer(&turn, parts, files);
                for oid in &not_sent {
                    let waits = self.original(oid);
                    if waits.is_ok_and(|o| o.phase == Phase::Submitting) {
                        self.force_phase(oid, Phase::Queued);
                    }
                }
            }
            TurnResult::RefusedBeforeWork { reason, reset } => {
                // Taken by the harness, whatever the refusal says.
                for oid in &exposed {
                    self.mark_uncertain(oid, &turn);
                }
                let reset = *reset;
                let mut told = Vec::new();
                // A session that cannot serve may never do so again.
                let way_out = match reason {
                    RefusalReason::Unavailable => {
                        " If this goes on, /renew opens a new session and sends it there at once."
                    }
                    RefusalReason::Quota | RefusalReason::Busy => "",
                };
                for oid in &not_sent {
                    let retry_at = reset.unwrap_or_else(|| self.now.plus(self.retry_delay(oid)));
                    self.force_phase(
                        oid,
                        Phase::RetainedUnsent {
                            retry_at,
                            reason: *reason,
                        },
                    );
                    if let Ok(o) = self.original(oid) {
                        if o.author.is_human() && !told.contains(&o.return_address.conversation) {
                            told.push(o.return_address.conversation.clone());
                            self.notice(
                                Some(&o.conversation),
                                o.return_address.clone(),
                                vec![o.id.clone()],
                                format!(
                                    "Not started ({}). Your message is kept and is sent again at {}.{way_out}",
                                    reason_name(*reason),
                                    people_time(retry_at)
                                ),
                            );
                        }
                    }
                }
            }
            TurnResult::Interrupted { cause, parts } => {
                if let Some(stopped) = &turn.stopped_early {
                    self.tell_deadline(&turn, &exposed, parts, stopped);
                }
                for oid in &exposed {
                    self.after_cut(&turn, cause, oid);
                }
                if matches!(cause, InterruptCause::QuotaAfterWork { .. }) && !self.owes_cut(&turn) {
                    self.tell_quota(&turn, exposed.clone());
                }
                for oid in &not_sent {
                    self.force_phase(oid, Phase::Queued);
                }
            }
            TurnResult::Uncertain => {
                if past_deadline.is_some() {
                    self.deliver_last_draft(&turn, &exposed);
                }
                for oid in &exposed {
                    self.mark_uncertain(oid, &turn);
                }
                for oid in &not_sent {
                    self.force_phase(oid, Phase::Queued);
                }
                if turn.originals.is_empty() && !self.owes_cut(&turn) {
                    self.tell_lost_step(&turn);
                }
            }
        }
        self.commissions_after(&turn, result);
        self.tell_hold(&turn.conversation, hold);
        if stops {
            self.pause_cut(&turn.conversation);
        }
        let link = self.link(&turn.session);
        if !link.opened || link.leaving().is_some() {
            return;
        }
        if *result == TurnResult::Uncertain {
            // A native turn may still run in the worker that lost it: it is
            // ended, and nothing else is served until a new one opened.
            self.end_worker(&turn.session);
        } else if self.has_open(tid) {
            // The answer to a steer may cross the end of its turn.
            self.links.entry(turn.session).or_default().steers_since = Some(self.listened);
        }
    }

    /// What becomes of a message that a cut turn had taken in, whether that is
    /// known at its end or later: given again after a pause, once, unless the
    /// person was told before that nobody knows what came of it; else it is over.
    fn after_cut(&mut self, turn: &Turn, cause: &InterruptCause, oid: &OriginalId) {
        let phase = match cause {
            InterruptCause::QuotaAfterWork { .. } => Phase::Reconciliation {
                cause: cause.clone(),
            },
            // Nobody is told that it ended, for it did not.
            _ if turn.cut_by_pause() => {
                let told = |o: &Original| matches!(o.phase, Phase::Uncertain { .. });
                if !self.state.originals.get(oid).is_some_and(told) {
                    self.force_phase(oid, Phase::Queued);
                }
                return;
            }
            _ => Phase::Interrupted,
        };
        self.force_phase(oid, phase);
        self.release_obligation(oid);
    }

    fn tell_quota(&mut self, turn: &Turn, covers: Vec<OriginalId>) {
        self.notice_home(
            &turn.conversation,
            covers,
            "Se acabó el cupo de la cuenta mientras trabajaba en esto. Lo hecho hasta acá queda y no lo repito por mi cuenta. Escribime y sigo desde ahí, en cuanto haya una cuenta con cupo.\n\nThe account's quota ran out while I was working on this. What was done so far stands, and I do not repeat it by myself. Write to me and I go on from there, as soon as an account has quota.".into(),
        );
    }

    fn has_open(&self, turn: &TurnId) -> bool {
        let mut of_it = self.attempts_of(turn).into_iter();
        of_it.any(|a| a.state == AttemptState::ExposedUnconfirmed)
    }

    /// What a session's workers were sent in turns that are over and nobody
    /// answered. The worker that opens next is asked about it.
    pub(crate) fn open_attempts(&self, sid: &SessionId) -> Vec<crate::model::Attempt> {
        let over = |id: &TurnId| {
            let turn = self.state.turns.get(id);
            turn.is_some_and(|t| &t.session == sid && !t.is_live())
        };
        let waits = |a: &crate::model::Attempt| {
            let original = self.state.originals.get(&a.original);
            original
                .is_some_and(|o| o.phase == Phase::Submitting && o.attempts.last() == Some(&a.id))
        };
        self.state
            .attempts
            .values()
            .filter(|a| a.state == AttemptState::ExposedUnconfirmed && over(&a.turn) && waits(a))
            .cloned()
            .collect()
    }

    /// Whether the harness still owes an answer about a message that was sent
    /// into this turn, which is over: if it took it, what the turn said comes to
    /// answer that one too (`answer_late`). It ends as the attempt does, at the
    /// latest in [`Core::close_attempts`], or with a session that does not open:
    /// nobody knows when there is one to ask.
    #[must_use]
    pub fn may_answer_more(&self, turn: &TurnId) -> bool {
        let Some(sid) = self.state.turns.get(turn).map(|t| &t.session) else {
            return false;
        };
        let shut = self.failures.contains_key(sid)
            || (self.state.sessions.get(sid))
                .is_none_or(|s| matches!(s.state, SessionState::Fenced { .. }));
        !shut && self.open_attempts(sid).iter().any(|a| &a.turn == turn)
    }

    /// Whom the answer of this turn speaks to stays unknown: nobody says
    /// whether it took one message more. It is kept with each part.
    fn whom_unknown(&mut self, turn: &TurnId) {
        let said: Vec<Delivery> = self.of_turn(turn).cloned().collect();
        for mut d in said {
            d.speaks_to = Some(SpeaksTo::Unknown);
            self.put_delivery(d);
        }
    }

    /// A session does not open: what was sent into its turns and has no answer
    /// is as if it had none.
    pub(crate) fn unsettled_by(&mut self, sid: &SessionId) {
        for a in self.open_attempts(sid) {
            self.whom_unknown(&a.turn);
        }
    }

    /// Nobody is left to ask: what is still unanswered may have run, and is
    /// told. Whom the turn's answer speaks to is not known then.
    pub(crate) fn close_attempts(&mut self, sid: &SessionId) {
        for mut a in self.open_attempts(sid) {
            a.state = AttemptState::Unknown;
            a.evidence.push(Evidence {
                at: self.now,
                kind: EvidenceKind::NoAcknowledgement,
            });
            let (oid, turn) = (a.original.clone(), a.turn.clone());
            self.put_attempt(a);
            self.whom_unknown(&turn);
            if let Some(turn) = self.state.turns.get(&turn).cloned() {
                self.mark_uncertain(&oid, &turn);
            }
        }
    }

    pub(crate) fn release_obligation(&mut self, oid: &OriginalId) {
        if let Ok(mut o) = self.original(oid) {
            if let Some(ob) = o.obligation.as_mut() {
                if ob.state == ObligationState::Open {
                    ob.state = ObligationState::Released;
                    self.put_original(o);
                }
            }
        }
    }

    /// An original that may have run in `turn`, with no outcome: uncertain,
    /// told once and never sent again by itself.
    fn mark_uncertain(&mut self, oid: &OriginalId, turn: &Turn) {
        let since = self.now;
        if !self.set_phase(oid, Phase::Uncertain { since, told: true }) {
            return;
        }
        let Ok(mut o) = self.original(oid) else {
            return;
        };
        if !o.author.is_human() {
            if !self.owes_cut(turn) && !self.tell_uncertain_item(&o) {
                o.phase = Phase::Uncertain { since, told: false };
                self.put_original(o);
            }
            return;
        }
        let unconfirmed = matches!(
            &turn.state,
            TurnState::Finished { result, .. } if *result == TurnResult::Uncertain
        );
        let past = self.past_deadline(turn).filter(|_| unconfirmed);
        let why = past.map_or_else(String::new, |p| {
            format!("Stopped: {}, and it did not confirm the stop. ", p.reason)
        });
        let last = o.attempts.last().and_then(|a| self.state.attempts.get(a));
        // Others were written after it: which one is meant is not plain, and
        // it is given whole. Otherwise its first words say what is unfinished.
        let (what, whole) = if last.is_some_and(|a| a.via == AttemptVia::Steer) {
            (String::new(), format!("\n\n{}", o.text))
        } else {
            (quoted(&o.text), String::new())
        };
        let text = format!(
            "{why}The work on this message{what} was cut before its end, and I cannot confirm how far it got. I do not repeat it by myself, and the conversation goes on. If it is still needed, ask me to go on with it, or send it again.{whole}"
        );
        let (at, covers) = (o.return_address.clone(), vec![o.id.clone()]);
        self.notice(
            Some(&o.conversation),
            at,
            covers,
            crate::declaration::strip(&text),
        );
    }

    /// An item no human wrote here (a request, a question, a module's) is told
    /// where its conversation is read (#1667). False: nowhere yet.
    fn tell_uncertain_item(&mut self, o: &Original) -> bool {
        self.notice_home(
            &o.conversation,
            vec![o.id.clone()],
            "The work on an item that no person wrote here was cut before its end, and I cannot confirm how far it got. I do not repeat it by myself, and the conversation goes on. If it is still needed, ask me to go on with it.".into(),
        )
    }

    /// Names the goal the step was for, not one that took its place since, and
    /// says that a goal goes on by itself only when it does. What stops it is
    /// told apart, by what does.
    fn tell_lost_step(&mut self, step: &Turn) {
        let conversation = &step.conversation;
        let now = self.state.goals.get(conversation);
        let of_it = (step.replaced_goal.as_deref()).or(now.map(|g| g.objective.as_str()));
        let what = of_it.map_or_else(String::new, quoted);
        let goes_on = if self.goal_goes_on(conversation) {
            let which = if step.replaced_goal.is_some() {
                "The goal set since"
            } else {
                "The goal"
            };
            format!(" {which} goes on by itself, in a new turn that is told to check first.")
        } else {
            String::new()
        };
        self.notice_home(
            conversation,
            Vec::new(),
            format!(
                "A step of the goal{what} was cut before its end, and I cannot confirm how far it got. I do not repeat it by myself, and the conversation goes on.{goes_on}"
            ),
        );
    }

    /// A human wrote: what had no address to be told at is told now, and a
    /// session that did not open is tried at once.
    pub(crate) fn human_waits(&mut self, message: &OriginalId) {
        let Some(sid) = self
            .original(message)
            .ok()
            .filter(|o| o.author.is_human())
            .and_then(|o| {
                self.state
                    .conversations
                    .get(&o.conversation)?
                    .session
                    .clone()
            })
        else {
            return;
        };
        let now = self.now;
        if let Some(at) = self
            .failures
            .get_mut(&sid)
            .and_then(|f| f.retry_at.as_mut())
        {
            *at = now;
        }
        // Where a person wrote before, it was told when it happened.
        let Ok(written) = self.original(message) else {
            return;
        };
        let of_this = |o: &&Original| o.conversation == written.conversation;
        let mut people = self.state.originals.values().filter(of_this);
        if people.any(|o| o.author.is_human() && o.id != written.id) {
            return;
        }
        let untold: Vec<Original> = self
            .state
            .originals
            .values()
            .filter(of_this)
            .filter(|o| matches!(o.phase, Phase::Uncertain { told: false, .. }))
            .cloned()
            .collect();
        for mut o in untold {
            let now_told = self.tell_uncertain_item(&o);
            if let Phase::Uncertain { told, .. } = &mut o.phase {
                *told = now_told;
            }
            self.put_original(o);
        }
        // The step of a silent trial is told in the count of them.
        let owed = (self.state.conversations.get(&written.conversation))
            .map_or(Vec::new(), |c| c.untold_cuts.clone());
        let lost_step = |t: &Turn| {
            let uncertain = matches!(
                &t.state,
                TurnState::Finished { result, .. } if *result == TurnResult::Uncertain
            );
            t.conversation == written.conversation
                && t.originals.is_empty()
                && uncertain
                && !owed.contains(&t.id)
        };
        let lost = self.state.turns.values().filter(|t| lost_step(t));
        if let Some(step) = lost.max_by_key(|t| (t.started_at, &t.id)).cloned() {
            self.tell_lost_step(&step);
        }
    }

    /// Addresses a completed result from the originals it covers (F14):
    /// each covered original's answer goes to its own surface, each audience
    /// sees only its part, a consultation request returns to its owner.
    fn answer(&mut self, turn: &Turn, parts: &[ResultPart], files: &[TurnFile]) {
        let returns_covered: Vec<ConsultationId> = turn
            .originals
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .filter(|o| o.refers_to.is_some())
            .filter_map(|o| o.consultation.clone())
            .collect();
        let mut groups: BTreeMap<(Surface, String, Audience, bool), Vec<OriginalId>> =
            BTreeMap::new();
        let mut first_message: BTreeMap<(Surface, String, Audience, bool), Option<String>> =
            BTreeMap::new();
        let mut given: Vec<ConsultationId> = Vec::new();
        for oid in &turn.originals {
            let Ok(o) = self.original(oid) else { continue };
            if !matches!(o.phase, Phase::Submitting | Phase::Accepted) {
                continue;
            }
            if let Some(cid) = self.requested(&o) {
                // The question and a reminder of it have one answer.
                if !given.contains(&cid) {
                    let parts = self.naming_files(turn, parts, files);
                    let (state, lines) = self.said_of(&cid, &o.id, turn, &parts);
                    let stopped = turn.stopped_early.clone();
                    self.answered_for(&cid, turn.for_another);
                    self.consultation_return(&cid, turn, &parts, stopped, state, &lines);
                    given.push(cid);
                }
                self.answered(oid, &turn.id);
                continue;
            }
            if !self.answers_it(turn, parts, &o) {
                self.not_read_in_time(&o, &turn.id);
                continue;
            }
            let target = o.refers_to.clone().unwrap_or_else(|| oid.clone());
            // The original waits for its consultation's return, whatever the
            // consultation's state when this turn ends: only the turn that
            // takes the return answers it (a return that arrived before the
            // consulting turn finished must not let that turn's interim text
            // answer it). A turn covering the return itself answers it.
            let awaiting = self.original(&target).is_ok_and(|t| {
                matches!(
                    t.obligation.as_ref().map(|ob| &ob.state),
                    Some(ObligationState::AwaitingConsultation { consultation })
                        if !returns_covered.contains(consultation)
                )
            });
            if !awaiting && !self.has_for(turn, parts, files, &o) {
                // Nothing in this result may be shown to this original's
                // audience: its obligation stays open and visible.
                let to = To {
                    address: &o.return_address,
                    audience: &o.audience,
                    covers: &[],
                    whom: self.speaks_to(std::slice::from_ref(oid)),
                };
                self.deliver_files(turn, files, Stage::Interim, &to);
                self.unanswered(&o, &turn.id);
                if target != *oid {
                    if let Ok(h) = self.original(&target) {
                        self.unanswered(&h, &turn.id);
                    }
                    self.answered(oid, &turn.id);
                }
                continue;
            }
            let key = (
                o.return_address.surface,
                o.return_address.conversation.clone(),
                o.audience.clone(),
                awaiting,
            );
            first_message
                .entry(key.clone())
                .or_insert_with(|| o.return_address.message.clone());
            groups.entry(key).or_default().push(oid.clone());
            if awaiting && target != *oid {
                // This return was read and worked on: only the human's own
                // message still waits, for another one.
                self.answered(oid, &turn.id);
            } else if awaiting {
                self.set_phase(oid, Phase::Accepted);
            } else {
                self.answered(oid, &turn.id);
                if target != *oid {
                    if let Ok(h) = self.original(&target) {
                        first_message.insert(
                            (
                                o.return_address.surface,
                                o.return_address.conversation.clone(),
                                o.audience.clone(),
                                false,
                            ),
                            h.return_address.message.clone(),
                        );
                    }
                    self.answered(&target, &turn.id);
                    groups
                        .entry((
                            o.return_address.surface,
                            o.return_address.conversation.clone(),
                            o.audience.clone(),
                            false,
                        ))
                        .or_default()
                        .push(target);
                }
            }
        }
        if turn.originals.is_empty() {
            // A goal continuation: its text goes to the conversation's home.
            if let Some(home) = self.home_address(&turn.conversation) {
                let key = (
                    home.surface,
                    home.conversation.clone(),
                    Audience::Everyone,
                    false,
                );
                first_message.insert(key.clone(), None);
                groups.insert(key, Vec::new());
            }
        }
        for ((surface, conversation, audience, progress), covers) in groups {
            let message = first_message
                .get(&(surface, conversation.clone(), audience.clone(), progress))
                .cloned()
                .flatten();
            let named = (surface == Surface::Internal && !files.is_empty())
                .then(|| self.naming_files(turn, parts, files));
            let visible: Vec<&ResultPart> = named
                .as_deref()
                .unwrap_or(parts)
                .iter()
                .filter(|p| authorized(p, &audience))
                .collect();
            let address = ReturnAddress {
                surface,
                conversation: conversation.clone(),
                message,
            };
            let stage = if progress {
                Stage::Interim
            } else {
                Stage::Final
            };
            let to = To {
                address: &address,
                audience: &audience,
                covers: &covers,
                whom: self.answers_whom(turn, &covers),
            };
            let by = Provenance::of(Born::Turn(turn));
            let published = self.deliver_parts(&by, stage, &to, &visible);
            // A file sent with an interim text answers nothing yet.
            let covers = if progress { &[] } else { &covers[..] };
            self.deliver_files(turn, files, stage, &To { covers, ..to });
            for oid in covers.iter().filter(|_| published) {
                self.publication_receipt(oid);
            }
        }
        self.tell_unaddressed(turn, files);
    }

    /// Keeps the harness's early stop with the live turn it was reported
    /// for, before its outcome is written.
    fn stopped_early(&mut self, turn: &TurnId, stopped: Option<EarlyStop>) {
        if stopped.is_some()
            && let Some(mut t) = self.state.turns.get(turn).filter(|t| t.is_live()).cloned()
        {
            t.stopped_early = stopped;
            self.put_turn(t);
        }
    }

    /// A steer whose acknowledgement arrived after its turn completed: it is
    /// answered by that turn's result, on its own surface, without a second
    /// message where the turn already answered that destination.
    fn answer_late(
        &mut self,
        turn: &TurnId,
        oid: &OriginalId,
        parts: &[ResultPart],
        files: &[TurnFile],
    ) {
        let Ok(o) = self.original(oid) else { return };
        let Some(whole) = self.state.turns.get(turn).cloned() else {
            return;
        };
        if !self.answers_it(&whole, parts, &o) {
            self.not_read_in_time(&o, turn);
            return;
        }
        // The same audience decision as a normal finish: with no part
        // authorized for this original, its obligation stays open.
        if !self.has_for(&whole, parts, files, &o) {
            let to = To {
                address: &o.return_address,
                audience: &o.audience,
                covers: &[],
                whom: self.speaks_to(std::slice::from_ref(oid)),
            };
            self.deliver_files(&whole, files, Stage::Interim, &to);
            self.unanswered(&o, turn);
            return;
        }
        self.answered(oid, turn);
        let existing: Vec<Delivery> = self
            .state
            .deliveries
            .values()
            .filter(|d| {
                d.turn.as_ref() == Some(turn)
                    && matches!(d.kind, DeliveryKind::Answer | DeliveryKind::File)
                    && d.late.is_none()
                    && d.destination.surface == o.return_address.surface
                    && d.destination.conversation == o.return_address.conversation
                    && d.audience == o.audience
            })
            .cloned()
            .collect();
        if existing.is_empty() {
            let visible: Vec<&ResultPart> = parts
                .iter()
                .filter(|p| authorized(p, &o.audience))
                .collect();
            let to = To {
                address: &o.return_address,
                audience: &o.audience,
                covers: std::slice::from_ref(oid),
                whom: self.speaks_to(std::slice::from_ref(oid)),
            };
            let by = Provenance::of(Born::Turn(&whole));
            let published = self.deliver_parts(&by, Stage::Final, &to, &visible);
            self.deliver_files(&whole, files, Stage::Final, &to);
            if published {
                self.publication_receipt(oid);
            }
        } else {
            for mut d in existing {
                d.covers.push(oid.clone());
                d.speaks_to = Some(self.speaks_to(&d.covers));
                self.put_delivery(d);
            }
            // Every part may have been published before.
            self.publication_receipt(oid);
        }
    }

    fn answered(&mut self, oid: &OriginalId, turn: &TurnId) {
        if let Ok(mut o) = self.original(oid) {
            if let Some(ob) = o.obligation.as_mut() {
                ob.state = ObligationState::Answered { turn: turn.clone() };
            }
            self.put_original(o);
            self.force_phase(oid, Phase::Answered);
        }
    }

    /// The consulted side answered: its result becomes a return original of
    /// the owner, referring to the human original (never a copy of its
    /// obligation), and closes the consultation where it says so
    /// ([`super::commission`]). `lines`: what the turn reported beside it.
    pub(crate) fn consultation_return(
        &mut self,
        cid: &ConsultationId,
        turn: &Turn,
        parts: &[ResultPart],
        stopped: Option<EarlyStop>,
        state: CommissionState,
        lines: &[String],
    ) {
        let Some(mut c) = self.state.consultations.get(cid).cloned() else {
            return;
        };
        if c.state != ConsultationState::Open {
            return;
        }
        c.answer = Some(self.rendered(&c, parts));
        let returned = self.returned_text(&c, parts, stopped.as_ref(), lines);
        c.stopped_early = stopped;
        c.result = parts.to_vec();
        self.put_consultation(c);
        let told = Provenance::of(Born::Turn(turn)).tells(&returned);
        self.give_result(cid, &told, state, None);
    }

    /// What a result says to whoever asked.
    pub(crate) fn returned_text(
        &self,
        c: &crate::model::Consultation,
        parts: &[ResultPart],
        stopped: Option<&EarlyStop>,
        lines: &[String],
    ) -> String {
        let text = self.rendered(c, parts);
        // The status goes to the requester beside the authored answer, and
        // with a result it may not see any part of, not at all.
        let shown = parts.is_empty() || parts.iter().any(|p| self.shown(c, p));
        let returned = match stopped.filter(|_| shown) {
            Some(s) if parts.is_empty() => s.notice(false),
            Some(s) => format!("{text}\n\n{}", s.notice(true)),
            None => text,
        };
        std::iter::once(returned)
            .chain(lines.iter().cloned())
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Whether a part of a consulted result may go into its return.
    fn shown(&self, c: &crate::model::Consultation, part: &ResultPart) -> bool {
        let audience = c
            .original
            .as_ref()
            .and_then(|h| self.original(h).ok())
            .map_or(Audience::Everyone, |h| h.audience);
        authorized(part, &audience)
    }

    /// The return text of a consulted result: each part keeps its audience,
    /// so it carries only the parts authorized for the human original's
    /// audience (public parts when there is none); the whole result is kept
    /// on the consultation.
    pub(crate) fn rendered(&self, c: &crate::model::Consultation, parts: &[ResultPart]) -> String {
        let shown: Vec<&str> = parts
            .iter()
            .filter(|p| self.shown(c, p))
            .map(|p| p.text.as_str())
            .collect();
        let withheld = parts.len() - shown.len();
        let mut text = shown.join("\n\n");
        if withheld > 0 {
            text = format!(
                "{text}\n\n({withheld} part(s) of the consulted answer are not authorized for this audience and were withheld.)"
            );
        }
        text
    }

    /// No part of a result is authorized for this original's audience, or
    /// the harness stopped before writing any.
    fn unanswered(&mut self, o: &Original, turn: &TurnId) {
        self.force_phase(&o.id, Phase::Unanswered { turn: turn.clone() });
        if o.author.is_human() {
            let stopped = self
                .state
                .turns
                .get(turn)
                .filter(|t| t.wrote_nothing())
                .and_then(|t| t.stopped_early.as_ref());
            // The same request may be filtered again: nobody is told to repeat it.
            let next = if stopped.is_some_and(|s| s.reason == EarlyStop::SAFETY_STOPS) {
                ""
            } else {
                ": ask again if you still need it"
            };
            let why = stopped.map(|s| s.notice(false)).map_or_else(
                || {
                    let why = if self.had_files_for(turn, &o.audience) {
                        "There is no answer for you but files that could not be sent, so this"
                    } else {
                        "No part of the answer is authorized for you, so this"
                    };
                    why.to_string()
                },
                |notice| format!("{notice} This"),
            );
            self.notice(
                Some(&o.conversation),
                o.return_address.clone(),
                vec![o.id.clone()],
                format!("{why} message has no answer. The conversation goes on{next}."),
            );
        }
    }

    pub(crate) fn publication_receipt(&mut self, oid: &OriginalId) {
        let all_published = self
            .state
            .deliveries
            .values()
            .filter(|d| matches!(d.kind, DeliveryKind::Answer | DeliveryKind::File))
            .filter(|d| d.covers.contains(oid))
            .all(|d| matches!(d.state, DeliveryState::Published { .. }));
        if all_published {
            if let Ok(mut o) = self.original(oid) {
                if o.receipts.publication.is_none() {
                    o.receipts.publication = Some(self.now);
                    self.put_original(o);
                }
            }
        }
    }

    /// Evidence an adapter recovered after reopening: acknowledgements and
    /// outcomes from its native record. Turns with no evidence are uncertain
    /// if anything was exposed, withdrawn otherwise.
    fn apply_recovered(&mut self, sid: &SessionId, recovered: Vec<RecoveredTurn>) {
        let mut by_turn: BTreeMap<TurnId, RecoveredTurn> =
            recovered.into_iter().map(|r| (r.turn.clone(), r)).collect();
        // What the last worker died without reading never reached its harness:
        // it is proven unsent and waits again.
        for r in by_turn.values_mut() {
            let Some(given) = &r.given else { continue };
            for a in self.attempts_of(&r.turn) {
                if a.state == AttemptState::ExposedUnconfirmed && !given.contains(&a.id) {
                    r.attempts.push((a.id, SteerAck::Declined));
                }
            }
        }
        let waiting: Vec<Turn> = self
            .state
            .turns
            .values()
            .filter(|t| &t.session == sid && t.state == TurnState::Recovering)
            .cloned()
            .collect();
        for t in waiting {
            let evidence = by_turn.remove(&t.id);
            if let Some(ev) = &evidence {
                for (attempt, ack) in &ev.attempts {
                    self.acknowledge(sid, Some(&t.id), attempt, *ack);
                }
            }
            let stopped = evidence.as_ref().and_then(|e| e.stopped_early.clone());
            match evidence.and_then(|e| e.outcome) {
                Some(result) => {
                    self.stopped_early(&t.id, stopped);
                    self.finish(&t.id, result);
                }
                // The stop or hold asked for this turn to end; the worker
                // that ran it is gone (a new one just opened): interrupted.
                // Every attempt proven not sent (the harness never committed
                // the turn): withdrawn, its originals wait again.
                // Positive evidence only: the turn had attempts and every one
                // is proven not sent. A turn without attempts (a goal
                // continuation) that started natively stays uncertain.
                None if {
                    let attempts = self.attempts_of(&t.id);
                    !attempts.is_empty()
                        && attempts.iter().all(|a| a.state == AttemptState::NotSent)
                } =>
                {
                    let current = self.state.turns.get(&t.id).cloned().unwrap_or(t.clone());
                    self.finish_withdrawn(&current);
                }
                None => self.finish(&t.id, cut(&t)),
            }
        }
        // Late acknowledgements for turns already finished.
        for (turn, ev) in by_turn {
            for (attempt, ack) in &ev.attempts {
                self.acknowledge(sid, Some(&turn), attempt, *ack);
            }
        }
    }

    /// The session did not open, once more. It is tried again with a new
    /// worker, later each time, and its human is told once, from the second
    /// time on (#1665), until one opens ([`Self::open_again`]).
    pub(crate) fn did_not_open(&mut self, sid: &SessionId, reason: &str) {
        self.did_not_open_told(sid, reason, 2);
    }

    /// [`Self::did_not_open`], its human told from failure `tell_from` on: a
    /// failed probe is no chance, it is told the first time.
    fn did_not_open_told(&mut self, sid: &SessionId, reason: &str, tell_from: u32) {
        let mut f = self.failures.remove(sid).unwrap_or_default();
        f.count += 1;
        f.account = false;
        let wait = self.backoff(f.count);
        f.retry_at = Some(self.now.plus(wait));
        let reason: String = reason.chars().take(200).collect();
        let project = |id| self.project_of(id).filter(|_| self.state.is_child(id));
        if f.count >= tell_from
            && let Some(s) = self.state.sessions.get(sid)
            && let Some(mut c) = self.state.conversations.get(&s.conversation).cloned()
            && !c.told_closed
            && let text = f.holder.as_ref().map_or_else(
                || {
                    let asks = self.restarts.contains_key(sid);
                    does_not_open(&reason, project(&c.id).as_deref(), asks)
                },
                |h| held(h, self.state.is_child(&c.id)),
            )
            && self.notice_home(&c.id, Vec::new(), text)
        {
            c.told_closed = true;
            self.put_conversation(c);
        }
        self.failures.insert(sid.clone(), f);
        self.unsettled_by(sid);
    }

    /// A session opened: whoever was told that it does not is told so, once.
    pub(crate) fn open_again(&mut self, sid: &SessionId) {
        let Some(s) = self.state.sessions.get(sid) else {
            return;
        };
        let Some(mut c) = (self.state.conversations.get(&s.conversation))
            .filter(|c| c.told_closed)
            .cloned()
        else {
            return;
        };
        c.told_closed = false;
        let id = c.id.clone();
        self.put_conversation(c);
        self.notice_home(
            &id,
            Vec::new(),
            "The session of this conversation is open again: what waited goes on now.".into(),
        );
    }

    /// Tries again the sessions that did not open and are due. A stopped
    /// conversation's retry is held until it is resumed, but where its Stop
    /// waits for a worker and there is none ([`Self::stop_needs_worker`]).
    fn retry_opens(&mut self) {
        let now = self.now;
        let due: Vec<SessionId> = self
            .failures
            .iter()
            .filter(|(sid, f)| {
                f.retry_at.is_some_and(|at| at <= now)
                    && !self.state.sessions.get(*sid).is_some_and(|s| {
                        self.stopped(&s.conversation) && !self.stop_needs_worker(sid)
                    })
            })
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in due {
            self.retry_open(&sid);
        }
        self.held_under_a_stop();
    }

    /// Under a Stop the worker that waits for a holder is not replaced, so it
    /// does not fail again. Its person is told all the same, when the next try
    /// would have been.
    fn held_under_a_stop(&mut self) {
        let now = self.now;
        let due = |f: &Failures| {
            f.count == 1 && f.holder.is_some() && f.retry_at.is_some_and(|at| at <= now)
        };
        let due: Vec<SessionId> = (self.failures.iter())
            .filter(|(_, f)| due(f))
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in due {
            self.did_not_open(&sid, "");
        }
    }

    /// Whether something of this session may still run and no worker is there
    /// to find out what became of it: the last one died, never came to ask, or
    /// did not open and does not say that it waits. Without another a Stop
    /// could never be confirmed, nor taken back. One that opens, or says that
    /// it waits for the owner, is left to it.
    fn stop_needs_worker(&self, sid: &SessionId) -> bool {
        let link = self.link(sid);
        (!link.open_sent || link.gave_up)
            && (self.live_turn(sid).is_some()
                || self.left.contains(sid)
                || (!link.alone && !self.open_attempts(sid).is_empty()))
    }

    /// Tries one session that did not open again, keeping its back-off count.
    pub(crate) fn retry_open(&mut self, sid: &SessionId) {
        if let Some(f) = self.failures.get_mut(sid) {
            f.retry_at = None;
        }
        match self.links.get(sid) {
            // Its harness may run something: it ends as any other that is
            // replaced, at rest.
            Some(link) if link.opened => {
                self.restarts.entry(sid.clone()).or_insert(true);
            }
            // It was given nothing.
            Some(_) => self.end_worker(sid),
            None => self.start_worker(sid),
        }
    }

    pub(crate) fn start_worker(&mut self, sid: &SessionId) {
        if let Some(s) = self.state.sessions.get(sid)
            && s.state != SessionState::Archived
        {
            let harness = s.harness.clone();
            // That one is on its way is known, since these start when they
            // are needed.
            if self.state.is_child(&s.conversation) {
                self.links.entry(sid.clone()).or_default();
            }
            self.effect(Effect::Start {
                session: sid.clone(),
                harness,
            });
        }
    }

    /// The worker of a session is gone. `restart`: start another.
    pub(crate) fn worker_gone(&mut self, sid: &SessionId, restart: bool) {
        let replaced = self.restarts.remove(sid).is_some();
        let link = self.links.remove(sid).unwrap_or_default();
        let Some(mut session) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        // The move it was asked for went with it: the next one opens where
        // the session last was.
        if link.opened && session.relocating_to.take().is_some() {
            self.put_session(session.clone());
        }
        let resumable = link.caps().resume;
        if let Some(t) = self.live_turn(sid) {
            match (&t.state, t.interrupt_requested) {
                // It did not get ready in time (`on_tick`).
                (TurnState::Preparing, None) if self.time_is_over(&t) => self.finish(
                    &t.id,
                    TurnResult::RefusedBeforeWork {
                        reason: RefusalReason::Unavailable,
                        reset: None,
                    },
                ),
                (TurnState::Preparing, _) => self.finish_withdrawn(&t),
                // Another worker may own it: only an open session, or its
                // outcome, says how it ended.
                (TurnState::Recovering, _) => {}
                // A worker that was ended is seen to: what a person or a hold
                // stopped is over. Otherwise the next one says what became of it.
                (TurnState::Running, _)
                    if resumable && (link.ending.is_none() || !asked_to_stop(&t)) =>
                {
                    self.recovering(t);
                }
                // It died by itself: the pause that had asked it to end did not
                // see how it did.
                _ if t.cut_by_pause() && link.ending.is_none() => {
                    self.finish(&t.id, TurnResult::Uncertain);
                }
                _ => self.finish(&t.id, cut(&t)),
            }
        }
        // Its stop hook went with it.
        self.hook_window.remove(&session.conversation);
        if !restart || session.state == SessionState::Archived || self.stays_ended(sid, &link) {
            return;
        }
        // A worker that served and went away on its own, or was replaced at
        // rest, took its stop hook with it: the core resumes the goal once
        // the next one opened.
        if link.opened && (link.ending.is_none() || replaced) {
            self.arm_resume(&session.conversation);
        }
        let waits = |core: &Self| core.failures.get(sid).is_some_and(|f| f.retry_at.is_some());
        if !link.opened && link.ending.is_none() && !waits(self) {
            self.did_not_open(sid, "its worker ended before it opened");
            // Once may be chance: another starts at once.
            if let Some(f) = self.failures.get_mut(sid).filter(|f| f.count == 1) {
                f.retry_at = None;
            }
        }
        if !waits(self) && !self.stays_down(&session.conversation) {
            self.start_worker(sid);
        }
    }

    /// A running turn lost its worker or its core. It may go on in the
    /// worker that owns it, so its silence counts from now.
    fn recovering(&mut self, mut t: Turn) {
        t.state = TurnState::Recovering;
        t.deadline = self.turn_deadline();
        t.clock.worked = self.listened;
        // Nobody sees whether it still compacts; the next one says it again.
        t.compacts_no_more(self.now);
        self.put_turn(t);
    }

    /// A turn that was never committed: every attempt proven not sent.
    fn finish_withdrawn(&mut self, t: &Turn) {
        let mut t = t.clone();
        t.state = TurnState::Withdrawn;
        self.put_turn(t.clone());
        self.resume_ended(&t, ResumeEnd::Withdrawn);
        for mut a in self.attempts_of(&t.id) {
            if a.state == AttemptState::Pending {
                a.state = AttemptState::NotSent;
                a.evidence.push(Evidence {
                    at: self.now,
                    kind: EvidenceKind::WithdrawnBeforeExposure,
                });
                let oid = a.original.clone();
                self.put_attempt(a);
                self.force_phase(&oid, Phase::Queued);
            }
        }
        self.emit(EventKind::TurnFinished {
            turn: t.id.clone(),
            result: "withdrawn".into(),
        });
    }

    /// Recovery at open (see [`Core::open`]).
    pub(crate) fn recover(&mut self) {
        let mut newest: BTreeMap<SessionId, &Turn> = BTreeMap::new();
        for t in self.state.turns.values() {
            let known = newest.entry(t.session.clone()).or_insert(t);
            if known.started_at <= t.started_at {
                *known = t;
            }
        }
        newest.retain(|_, t| {
            matches!(&t.state, TurnState::Finished { result, .. } if *result == TurnResult::Uncertain)
        });
        self.left = newest.into_keys().collect();
        self.recover_topics();
        let sending: Vec<Delivery> = self
            .state
            .deliveries
            .values()
            .filter(|d| matches!(d.state, DeliveryState::Sending { .. }))
            .cloned()
            .collect();
        for mut d in sending {
            // An edit is made again; anything else may have arrived.
            let edits = matches!(d.state, DeliveryState::Sending { edits: Some(_), .. });
            let next = if edits {
                DeliveryState::Pending
            } else {
                self.uncertain_attempt()
            };
            let was = std::mem::replace(&mut d.state, next);
            settle_progress(&mut d, was, self.now);
            let id = d.id.clone();
            self.put_delivery(d.clone());
            self.emit(EventKind::Delivery {
                delivery: id,
                state: delivery_state(&d.state).into(),
                by: None,
                reason: None,
            });
            self.file_unconfirmed(&d);
        }
        let live: Vec<Turn> = self
            .state
            .turns
            .values()
            .filter(|t| t.is_live())
            .cloned()
            .collect();
        for t in live {
            if t.state == TurnState::Preparing {
                self.finish_withdrawn(&t);
            } else if t.state == TurnState::Running {
                self.recovering(t);
            }
        }
        // No stop hook outlives the process: every active goal is resumed by
        // the core once its conversation is idle (`resume_goal_turn`).
        let goals: Vec<ConversationId> = self.state.goals.keys().cloned().collect();
        // The entry's journal may hold what this core has not seen yet (a
        // human's voice still being written down, a Stop), and it is
        // replayed beside the recovered workers: with the gate, an active
        // goal waits for the entry to account for it first, as after a
        // session change (`ingress_accounted`). Not stored: rebuilt here.
        if self.config.ingress_gate {
            for (conversation, goal) in &self.state.goals {
                if goal.status == crate::model::GoalStatus::Active {
                    self.ingress_owed.insert(conversation.clone());
                }
            }
        }
        for conversation in goals {
            self.arm_resume(&conversation);
        }
        self.start_workers();
    }

    /// Deadlines, interrupts past their grace, retries, holds, consultations.
    pub(crate) fn on_tick(&mut self) {
        self.pauses_due();
        self.wait_tick();
        let (now, listened) = (self.now, self.listened);
        let grace = self.config.interrupt_grace_ms;
        let due: Vec<OriginalId> = self
            .state
            .idx
            .retained
            .iter()
            .filter_map(|id| self.state.originals.get(id))
            .filter(
                |o| matches!(o.phase, Phase::RetainedUnsent { retry_at, .. } if retry_at <= now),
            )
            // A copy under a handover or dormant hold stays exactly as it
            // was imported or exported (R2/R3 verify; nothing of a dormant
            // copy changes before the flip). It is retried once activated.
            .filter(|o| self.handover_holds(&o.conversation).is_empty())
            .map(|o| o.id.clone())
            .collect();
        for oid in due {
            self.force_phase(&oid, Phase::Queued);
        }
        let expired: Vec<crate::ids::HoldId> = self
            .state
            .holds
            .values()
            .filter(|h| h.expires_at <= now)
            .map(|h| h.id.clone())
            .collect();
        for id in expired {
            self.drop_hold(&id);
            self.emit(EventKind::Hold {
                hold: id,
                change: "expired".into(),
            });
        }
        self.check_commissions();
        self.looks_tick();
        self.end_resting();
        self.retry_opens();
        let unanswered: Vec<SessionId> = self
            .links
            .iter_mut()
            .filter_map(|(sid, l)| {
                let over = |at: &mut Listened| listened.0.saturating_sub(at.0) >= grace;
                l.steers_since.take_if(over).map(|_| sid.clone())
            })
            .collect();
        for sid in unanswered {
            self.end_worker(&sid);
        }
        self.halts_due();
        self.tell_unended();
        let live: Vec<Turn> = self.live_turns().cloned().collect();
        for t in live {
            match t.interrupt_requested {
                // Not ready in time: proven unsent once its worker ended.
                None if t.state == TurnState::Preparing && self.time_is_over(&t) => {
                    self.end_worker(&t.session);
                }
                None if t.state == TurnState::Preparing => {}
                None if self.time_is_over(&t) => {
                    self.request_interrupt(&t, InterruptReason::Deadline);
                }
                // The worker that waits for a turn's owner bounds that itself;
                // ending it would leave the owner alone with the turn.
                Some(_)
                    if t.state != TurnState::Recovering
                        && t.clock
                            .stopped
                            .is_some_and(|at| self.listened_since(at) >= grace) =>
                {
                    self.tell_given_ends(&t);
                    self.end_worker(&t.session);
                }
                _ => {}
            }
        }
    }

    /// A stop waits for the end of a worker that does not end: its human is
    /// told that, once.
    fn tell_unended(&mut self) {
        let grace = self.config.interrupt_grace_ms;
        let stopping: Vec<_> = self
            .state
            .conversations
            .values()
            .filter(|c| self.stopped(&c.id) && !self.stop_confirmed(&c.id))
            .filter_map(|c| Some((c.id.clone(), c.session.clone()?)))
            .collect();
        for (id, sid) in stopping {
            let over = |at| self.listened_since(at) >= grace;
            let late = |l: &super::Link| !l.end_told && l.leaving().is_some_and(over);
            if self.links.get(&sid).is_some_and(late) {
                let why = self.waits_for(&id);
                let text = format!(
                    "Not stopped yet: {why}, so something may still run here. I tell you when it has ended; until then it cannot be resumed."
                );
                let told = self.notice_home(&id, Vec::new(), text);
                self.links.entry(sid).or_default().end_told = told;
            }
        }
    }

    /// Asks a running turn to stop: natively, or by the proven equivalent
    /// (ending the session's worker, which touches no other session).
    pub(crate) fn request_interrupt(&mut self, t: &Turn, reason: InterruptReason) {
        // Its result is here and waits only for a look at its guide.
        self.release_held(&t.session, "it was stopped before the guide was looked at");
        if !self.state.turns.get(&t.id).is_none_or(Turn::is_live) {
            return;
        }
        let mut turn = t.clone();
        if turn.interrupt_requested.is_some() && reason != InterruptReason::Human {
            return;
        }
        turn.interrupt_requested = Some((self.now, reason));
        turn.clock.stopped = Some(self.listened);
        turn.clock.over = (reason == InterruptReason::Deadline).then(|| self.over(t));
        self.put_turn(turn.clone());
        if turn.state == TurnState::Recovering {
            // Its owner is not this session's worker, which passes it on; one
            // that is not open yet is told when it is (`ensure_open`).
            if self.link(&t.session).open_sent {
                self.send(&t.session, Request::Interrupt { turn: turn.id });
            }
            return;
        }
        match self.link(&t.session).caps().interrupt {
            Some(InterruptSupport::Native)
                if matches!(turn.state, TurnState::Running | TurnState::Preparing) =>
            {
                self.send(&t.session, Request::Interrupt { turn: t.id.clone() });
            }
            _ => self.end_worker(&t.session),
        }
    }

    /// Asks the host to end a session's worker (the proven equivalent of an
    /// interrupt, or the end of the grace). Nothing is recorded as stopped
    /// here: the turn stays live until the host reports the observed end
    /// of that worker (`on_adapter_exit`).
    pub(crate) fn end_worker(&mut self, sid: &SessionId) {
        let now = self.listened;
        let link = self.links.entry(sid.clone()).or_default();
        if link.ending.is_some() {
            return;
        }
        link.ending = Some(now);
        self.effect(Effect::End {
            session: sid.clone(),
            restart: true,
        });
    }
}

/// The result of a turn whose worker is gone, where nothing says it.
fn cut(turn: &Turn) -> TurnResult {
    match turn.interrupt_requested {
        // What the pause cuts is given again, so its end has to be seen: here
        // the entry or its worker died first, before the order or after it.
        _ if turn.cut_by_pause() && turn.state == TurnState::Recovering => TurnResult::Uncertain,
        Some((_, InterruptReason::Human)) => TurnResult::interrupted(InterruptCause::WorkerEnded),
        Some((_, InterruptReason::Hold)) => TurnResult::interrupted(InterruptCause::Hold),
        _ => TurnResult::Uncertain,
    }
}

/// A human or a hold stopped it: they know.
fn asked_to_stop(turn: &Turn) -> bool {
    matches!(
        turn.interrupt_requested,
        Some((_, InterruptReason::Human | InterruptReason::Hold))
    )
}

/// The first words of what a notice is about, in one line, with a space
/// before them; nothing for a message with no words (a picture).
fn quoted(text: &str) -> String {
    let line = crate::declaration::strip(text);
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return line;
    }
    format!(
        " (\u{201c}{}\u{201d})",
        crate::segment::shortened(&line, 160, "\u{2026}")
    )
}

/// A text as a surface publishes it: without the worker's declaration, in
/// pieces within the surface's length limit.
pub(crate) fn surface_texts(surface: Surface, text: &str) -> Vec<Piece> {
    let text = if surface == Surface::Internal {
        text.to_string()
    } else {
        crate::declaration::strip(text)
    };
    match surface.text_limit() {
        Some(limit) => crate::segment::pieces(&text, limit),
        None => vec![(text, Cut::default())],
    }
}

/// A part is shown to an audience when it is public or addressed to it.
pub(crate) fn authorized(part: &ResultPart, audience: &Audience) -> bool {
    part.audience.as_ref().is_none_or(|a| a == audience)
}

fn result_name(r: &TurnResult) -> &'static str {
    match r {
        TurnResult::Completed { .. } => "completed",
        TurnResult::RefusedBeforeWork { .. } => "refused_before_work",
        TurnResult::Interrupted { .. } => "interrupted",
        TurnResult::Uncertain => "uncertain",
    }
}

/// A time as the people of the tribe read it (Argentina, UTC-3, as the old
/// engine's `limits.rs`): `15:40 on 2026-12-16 (UTC-3)`.
#[must_use]
pub fn people_time(t: Timestamp) -> String {
    let minutes = (t.0 / 60_000).saturating_sub(3 * 60);
    // The civil date of a day count (H. Hinnant's algorithm).
    let z = minutes / 1_440 + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = era * 400 + yoe + u64::from(month <= 2);
    let (hour, minute) = (minutes / 60 % 24, minutes % 60);
    format!("{hour:02}:{minute:02} on {year}-{month:02}-{day:02} (UTC-3)")
}

fn reason_name(r: crate::model::RefusalReason) -> &'static str {
    match r {
        crate::model::RefusalReason::Quota => "quota limit",
        crate::model::RefusalReason::Busy => "harness busy",
        crate::model::RefusalReason::Unavailable => "harness unavailable",
    }
}

/// What the human reads once when a session does not open. `asks`: its harness
/// is to start again first, and is asked whether it rests.
fn does_not_open(reason: &str, project: Option<&str>, asks: bool) -> String {
    let ways = project.map_or_else(
        || "what you write waits, and I keep trying, at once when you write. If this goes on, /renew opens a new session.".into(),
        |p| if asks {
            "what is asked about it waits, and I keep asking. Nothing ends that harness by itself.".into()
        } else {
            format!("what is asked about it waits, and I keep trying by myself. If this goes on, ask me here to renew project {p}: /renew is for this conversation only.")
        },
    );
    format!("The session of this conversation does not open: {reason}. Nothing is lost: {ways}")
}

/// The same where a process that its record names may still write it: nothing
/// here ends it, somebody does. How is said to whoever keeps this host, not here.
fn held(by: &Holder, project: bool) -> String {
    let pid = by.pid;
    let (es, en) = if project {
        (
            "Lo que se le pida queda sin respuesta por ahora",
            "What is asked of it has no answer for now",
        )
    } else {
        (
            "Lo que escribas acá queda sin respuesta por ahora",
            "What you write here has no answer for now",
        )
    };
    let [dicho, told] = by.told();
    format!(
        "{es}: un proceso que nombra el registro de esta sesión no la deja abrir (proceso {pid}). {dicho} Lo que se escriba espera, y se contesta cuando termine.\n\n\
         {en}: a process that this session's record names keeps it from opening (process {pid}). {told} What is written waits, and is answered once that ends."
    )
}
