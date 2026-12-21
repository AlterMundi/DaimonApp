//! Turns: adapter events, the single terminal outcome, results that are
//! written once, answers addressed from the originals they cover, and
//! recovery after a worker or the core went away.

use std::collections::BTreeMap;

use super::control::ResumeEnd;
use super::{Core, Effect, conformance_key};
use crate::contract::{
    AdapterEvent, CONTRACT_VERSION, InterruptSupport, RecoveredTurn, Request, SteerAck,
};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{
    AttemptId, ConsultationId, ConversationId, DeliveryId, OriginalId, SessionId, Timestamp, TurnId,
};
use crate::model::{
    AttemptState, AttemptVia, Audience, Author, ConsultationState, Delivery, DeliveryKind,
    DeliveryState, EarlyStop, Evidence, EvidenceKind, FenceReason, InputKind, InterruptCause,
    InterruptReason, ObligationState, Original, Phase, Receipts, RefusalReason, ResultPart,
    ReturnAddress, SessionState, Spend, Surface, Turn, TurnFile, TurnResult, TurnState,
};

/// What a return appends to the consulted answer: the human's corrections
/// since the question, as context.
pub(crate) const CORRECTIONS: &str = "\n\nSince the question, the human also wrote: ";

/// What one address (surface, conversation and message replied to) is told
/// of a turn refused before work: its held messages, and those waiting for
/// a retry with their times.
type Told = (ReturnAddress, Vec<OriginalId>, Vec<(OriginalId, Timestamp)>);

impl Core {
    /// Handles one event from a session's worker.
    pub fn on_adapter(
        &mut self,
        now: Timestamp,
        session: &SessionId,
        event: AdapterEvent,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.adapter_event(session, event);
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
            core.worker_gone(session, true);
            Ok(())
        })
    }

    /// The host tried to end a session's worker, and did not see that this
    /// process and all it started have ended. [`Core::on_adapter_exit`] says
    /// when it did.
    pub fn on_adapter_unended(&mut self, now: Timestamp, session: &SessionId, process: u32) {
        if let Some(link) = self.links.get_mut(session) {
            link.unended = Some((process, now));
        }
    }

    #[allow(clippy::too_many_lines)]
    fn adapter_event(&mut self, sid: &SessionId, event: AdapterEvent) {
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        self.saw_work(sid, &event);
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
                s.native_session = Some(native_session);
                s.identity = Some(format!("{kind}:{reported}"));
                if s.state == SessionState::Opening {
                    s.state = SessionState::Open;
                }
                let relocating = s.relocating_to.clone();
                self.put_session(s);
                self.emit(EventKind::SessionState {
                    session: sid.clone(),
                    state: "open".into(),
                });
                self.failures.remove(sid);
                // Before the session serves: what this worker reports as lost
                // ran in an earlier one, and ends nothing here.
                self.apply_recovered(sid, recovered);
                self.close_attempts(sid);
                self.left.remove(sid);
                if let Some(link) = self.links.get_mut(sid) {
                    link.opened = true;
                }
                if let Some(workspace) = relocating {
                    self.send(sid, Request::Relocate { workspace });
                }
                self.sync_goal(sid);
            }
            AdapterEvent::OpenFailed { reason, ended } => {
                if ended {
                    self.left.remove(sid);
                    self.links.entry(sid.clone()).or_default().alone = true;
                }
                self.did_not_open(sid, &reason);
                self.fence(sid, FenceReason::OpenFailed { reason });
            }
            AdapterEvent::Prepared { turn } => self.on_prepared(sid, &turn),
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
            AdapterEvent::Work { turn, spend } => {
                let ours = self
                    .state
                    .turns
                    .get(&turn)
                    .is_some_and(|t| &t.session == sid);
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
            AdapterEvent::RelocateFailed { workspace, .. } => {
                // Not settled: the conversation keeps its workspace (F9).
                if let Some(mut s) = self.state.sessions.get(sid).cloned()
                    && workspace.is_none_or(|w| s.relocating_to.as_ref() == Some(&w))
                {
                    s.relocating_to = None;
                    self.put_session(s);
                }
            }
            AdapterEvent::Probed { result } => self.on_probed(sid, &result),
            AdapterEvent::WriterYielded { handover, evidence } => {
                let now = self.now;
                if let Some(link) = self.links.get_mut(sid) {
                    link.writer_yield = Some((handover, evidence, now));
                }
            }
            AdapterEvent::ExternalOriginal { id, label, text } => {
                self.external_original(sid, id, label, text);
            }
            AdapterEvent::Background { tasks } => self.on_background(sid, tasks),
            AdapterEvent::Compacted { .. } => {
                self.on_compacted(sid);
                self.count_compaction(sid);
            }
            AdapterEvent::Health { health } => self.on_health(sid, health),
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
        // A stop, a hold or an interrupt requested before the adapter
        // prepared: nothing is committed. The turn is withdrawn (its originals
        // are proven unsent and wait) and the adapter drops what it prepared.
        let stopped = self
            .state
            .conversations
            .get(&t.conversation)
            .is_some_and(|c| c.stop.is_some());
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
            || stale_goal
            || t.interrupt_requested.is_some()
            || self.held(&t.conversation, sid)
        {
            self.finish_withdrawn(&t);
            self.send(sid, Request::Interrupt { turn: turn.clone() });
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
        self.warning_committed(sid, turn);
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
            link.steers_due = None;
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
                TurnResult::Interrupted { .. } if asked_to_stop(&turn) => {
                    self.force_phase(&oid, Phase::Interrupted);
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
                // A held message leaves its hold with its phase.
                o.held = false;
                let name = o.phase.name().to_string();
                self.put_original(o);
                self.emit(EventKind::PhaseChanged {
                    original: id.clone(),
                    phase: name,
                });
            }
        }
    }

    /// Holds a message for its human after the provider refused it for its
    /// content too often: `unanswered` by `turn`, marked held.
    pub(crate) fn hold_original(&mut self, id: &OriginalId, turn: &TurnId) {
        if let Some(mut o) = self.state.originals.get(id).cloned() {
            o.phase = Phase::Unanswered { turn: turn.clone() };
            o.held = true;
            let name = o.phase.name().to_string();
            self.put_original(o);
            self.emit(EventKind::PhaseChanged {
                original: id.clone(),
                phase: name,
            });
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
        // A warning this turn carried and never gave goes with the next one.
        self.warning_not_given(&turn.session, tid);
        if turn.handover {
            // Its answer is the handover, delivered to nobody (#1822).
            turn.state = TurnState::Finished {
                result: result.clone(),
                at: self.now,
            };
            self.put_turn(turn.clone());
            self.emit(EventKind::TurnFinished {
                turn: tid.clone(),
                result: result_name(&result).into(),
            });
            self.handover_ended(&turn, Some(&result));
            let link = self.link(&turn.session);
            if result == TurnResult::Uncertain {
                self.left.insert(turn.session.clone());
                if link.opened && link.leaving().is_none() {
                    self.end_worker(&turn.session);
                }
            }
            return;
        }
        // Whether this attempt was refused for its content: only that makes
        // a message held (review r3 of #1838).
        let content = self.renewal_turn_ended(&turn, &result);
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
        turn.state = TurnState::Finished {
            result,
            at: self.now,
        };
        self.put_turn(turn.clone());
        let TurnState::Finished { result, .. } = &turn.state else {
            return;
        };
        self.wake_ended(&turn, result);
        self.resume_ended(
            &turn,
            match result {
                TurnResult::RefusedBeforeWork { reset, .. } => ResumeEnd::Refused(*reset),
                _ => ResumeEnd::Done,
            },
        );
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
                // What each address is told: its held messages and those that
                // wait for a retry, each with its time (review r3 of #1838).
                let mut told: Vec<Told> = Vec::new();
                for oid in &not_sent {
                    // Refused for its content often enough here, this time
                    // for its content too: held for the human, not sent
                    // again by itself (#1822 review). Any other refusal keeps
                    // its own time (a quota's reset, the backoff).
                    let exhausted = content && self.content_exhausted(&turn.session, oid);
                    let retry_at = if exhausted {
                        None
                    } else {
                        Some(reset.unwrap_or_else(|| self.now.plus(self.retry_delay(oid))))
                    };
                    if let Some(retry_at) = retry_at {
                        self.force_phase(
                            oid,
                            Phase::RetainedUnsent {
                                retry_at,
                                reason: *reason,
                            },
                        );
                    } else {
                        self.hold_original(oid, &turn.id);
                    }
                    let Ok(o) = self.original(oid) else { continue };
                    if !o.author.is_human() {
                        continue;
                    }
                    let at = told
                        .iter()
                        // The full address: each notice replies to its own
                        // messages (review r4 of #1838).
                        .position(|(a, _, _)| a == &o.return_address)
                        .unwrap_or_else(|| {
                            told.push((o.return_address.clone(), Vec::new(), Vec::new()));
                            told.len() - 1
                        });
                    if let Some(t) = retry_at {
                        told[at].2.push((o.id.clone(), t));
                    } else {
                        told[at].1.push(o.id.clone());
                    }
                }
                for (address, held, timed) in told {
                    if !held.is_empty() {
                        let what = if held.len() == 1 {
                            "your message".to_string()
                        } else {
                            format!("{} of your messages", held.len())
                        };
                        let text = format!(
                            "Not started: the provider refused {what} {} times before any work, for its content. {} kept and not sent again by itself, and a goal waits for your decision: /renew sends it again in a new native session, /dismiss lets it go unsent. You can also send it again in other words.",
                            super::renewal::CONTENT_REFUSALS,
                            if held.len() == 1 { "It is" } else { "They are" }
                        );
                        self.notice(Some(&turn.conversation), address.clone(), held, text);
                    }
                    if !timed.is_empty() {
                        let mut times: Vec<Timestamp> = timed.iter().map(|(_, t)| *t).collect();
                        times.sort_unstable();
                        times.dedup();
                        let when = times
                            .iter()
                            .map(|t| people_time(*t))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let text = if timed.len() == 1 {
                            format!(
                                "Not started ({}). Your message is kept and is sent again at {when}.",
                                reason_name(*reason)
                            )
                        } else {
                            format!(
                                "Not started ({}). Your {} messages are kept and are sent again at {when}.",
                                reason_name(*reason),
                                timed.len()
                            )
                        };
                        let ids = timed.into_iter().map(|(o, _)| o).collect();
                        self.notice(Some(&turn.conversation), address, ids, text);
                    }
                }
            }
            TurnResult::Interrupted { cause, parts } => {
                if let Some(stopped) = &turn.stopped_early {
                    self.tell_deadline(&turn, &exposed, parts, stopped);
                }
                for oid in &exposed {
                    let phase = match cause {
                        InterruptCause::QuotaAfterWork { .. } => Phase::Reconciliation {
                            cause: cause.clone(),
                        },
                        _ => Phase::Interrupted,
                    };
                    self.force_phase(oid, phase);
                    self.release_obligation(oid);
                }
                if let InterruptCause::QuotaAfterWork { .. } = cause {
                    self.notice_home(
                        &turn.conversation,
                        exposed.clone(),
                        "The quota ran out after the work started. The work so far is kept for reconciliation; nothing is sent again automatically.".into(),
                    );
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
                if turn.originals.is_empty() {
                    self.tell_lost_step(&turn.conversation);
                }
            }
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
            let due = self.now.plus(self.config.interrupt_grace_ms);
            self.links.entry(turn.session).or_default().steers_due = Some(due);
        }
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

    /// Nobody is left to ask: what is still unanswered may have run, and is
    /// told.
    pub(crate) fn close_attempts(&mut self, sid: &SessionId) {
        for mut a in self.open_attempts(sid) {
            a.state = AttemptState::Unknown;
            a.evidence.push(Evidence {
                at: self.now,
                kind: EvidenceKind::NoAcknowledgement,
            });
            let (oid, turn) = (a.original.clone(), a.turn.clone());
            self.put_attempt(a);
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
            if !self.tell_uncertain_item(&o) {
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
        // Others were written after it: which one is meant is not plain.
        let which = last
            .filter(|a| a.via == AttemptVia::Steer)
            .map_or_else(String::new, |_| format!("\n\n{}", o.text));
        let text = format!(
            "{why}The work on this message was cut, and I cannot confirm how far it got. I do not repeat it by myself, and the conversation goes on. Send it again if it is still needed.{which}"
        );
        for piece in surface_texts(o.return_address.surface, &text) {
            self.notice(
                Some(&o.conversation),
                o.return_address.clone(),
                vec![o.id.clone()],
                piece,
            );
        }
    }

    /// An item no human wrote here (a request, a question, a module's) is told
    /// where its conversation is read (#1667). False: nowhere yet.
    fn tell_uncertain_item(&mut self, o: &Original) -> bool {
        self.notice_home(
            &o.conversation,
            vec![o.id.clone()],
            "The work on an item that no person wrote here was cut, and I cannot confirm how far it got. I do not repeat it by myself, and the conversation goes on.".into(),
        )
    }

    fn tell_lost_step(&mut self, conversation: &crate::ids::ConversationId) {
        self.notice_home(
            conversation,
            Vec::new(),
            "A step of the goal was cut, and I cannot confirm how far it got. I do not repeat it by myself, and the conversation goes on; the goal goes on after your next message.".into(),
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
        let lost_step = |t: &Turn| {
            let uncertain = matches!(
                &t.state,
                TurnState::Finished { result, .. } if *result == TurnResult::Uncertain
            );
            t.conversation == written.conversation
                && t.originals.is_empty()
                && !t.handover
                && uncertain
        };
        if self.state.turns.values().any(lost_step) {
            self.tell_lost_step(&written.conversation);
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
        for oid in &turn.originals {
            let Ok(o) = self.original(oid) else { continue };
            if !matches!(o.phase, Phase::Submitting | Phase::Accepted) {
                continue;
            }
            if let Some(cid) = &o.consultation {
                let request = self
                    .state
                    .consultations
                    .get(cid)
                    .is_some_and(|c| &c.request == oid);
                if request {
                    let parts = self.naming_files(turn, parts, files);
                    self.consultation_return(cid, &parts, turn.stopped_early.clone());
                    self.answered(oid, &turn.id);
                    continue;
                }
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
                self.deliver_files(turn, files, &[], &o.return_address, &o.audience);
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
            if awaiting {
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
            let to = ReturnAddress {
                surface,
                conversation: conversation.clone(),
                message,
            };
            let published = self.deliver_parts(
                Some(&turn.id),
                &covers,
                &to,
                &audience,
                if progress {
                    DeliveryKind::Progress
                } else {
                    DeliveryKind::Answer
                },
                &visible,
            );
            // A file sent with an interim text answers nothing yet.
            let covers = if progress { &[] } else { &covers[..] };
            self.deliver_files(turn, files, covers, &to, &audience);
            for oid in covers.iter().filter(|_| published) {
                self.publication_receipt(oid);
            }
        }
        self.tell_unaddressed(turn, files);
    }

    /// The deliveries of one answer to one destination: its visible parts in
    /// order, each split within the surface's length limit
    /// ([`crate::segment`]) and numbered across the whole answer, every one
    /// with the same destination, audience and coverage. They are written
    /// with the result, before anything is posted: each part gets its own
    /// receipt, and the originals they cover are settled only once every
    /// part is published (`publication_receipt`). A part delivered while the
    /// turn ran takes its place in the answer and is not sent again (#1687);
    /// true when one did: the whole answer may be published already, which the
    /// caller settles when every delivery of it exists.
    pub(crate) fn deliver_parts(
        &mut self,
        turn: Option<&TurnId>,
        covers: &[OriginalId],
        destination: &ReturnAddress,
        audience: &Audience,
        kind: DeliveryKind,
        parts: &[&ResultPart],
    ) -> bool {
        let mut said = turn.map_or_else(Vec::new, |t| self.said(t, destination, audience));
        let pieces: Vec<(String, Option<Delivery>)> = parts
            .iter()
            .flat_map(|p| {
                let texts = surface_texts(destination.surface, &p.text);
                let sent = said
                    .iter()
                    .position(|m| m.iter().map(|d| &d.text).eq(&texts))
                    .map_or_else(Vec::new, |i| said.remove(i));
                let sent = sent.into_iter().map(Some).chain(std::iter::repeat(None));
                texts.into_iter().zip(sent).collect::<Vec<_>>()
            })
            .collect();
        let n = u32::try_from(pieces.len()).unwrap_or(u32::MAX);
        let mut taken = false;
        for (i, (text, sent)) in (0..n).zip(pieces) {
            match sent {
                Some(mut d) if kind == DeliveryKind::Answer => {
                    d.kind = kind;
                    d.covers = covers.to_vec();
                    (d.part, d.parts) = (i, n);
                    self.put_delivery(d);
                    taken = true;
                }
                Some(_) => {}
                None => {
                    self.create_delivery(
                        turn.cloned(),
                        covers.to_vec(),
                        destination.clone(),
                        audience.clone(),
                        i,
                        n,
                        kind,
                        text,
                    );
                }
            }
        }
        // The harness's status follows the authored parts as a notice of its
        // own, so no reader of the answer takes it for the worker's text.
        let stopped = turn.and_then(|t| self.state.turns.get(t)?.stopped_early.clone());
        // A turn stopped at its deadline tells each original (`tell_deadline`).
        if let Some(stopped) = stopped.filter(|s| n > 0 && !s.deadline) {
            self.create_delivery(
                turn.cloned(),
                covers.to_vec(),
                destination.clone(),
                audience.clone(),
                0,
                1,
                DeliveryKind::Notice,
                stopped.notice(true),
            );
        }
        taken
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
            self.deliver_files(&whole, files, &[], &o.return_address, &o.audience);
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
            let published = self.deliver_parts(
                Some(turn),
                std::slice::from_ref(oid),
                &o.return_address,
                &o.audience,
                DeliveryKind::Answer,
                &visible,
            );
            let covers = std::slice::from_ref(oid);
            let (to, audience) = (&o.return_address, &o.audience);
            self.deliver_files(&whole, files, covers, to, audience);
            if published {
                self.publication_receipt(oid);
            }
        } else {
            for mut d in existing {
                d.covers.push(oid.clone());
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_delivery(
        &mut self,
        turn: Option<TurnId>,
        covers: Vec<OriginalId>,
        destination: ReturnAddress,
        audience: Audience,
        part: u32,
        parts: u32,
        kind: DeliveryKind,
        text: String,
    ) -> DeliveryId {
        let id = DeliveryId::new(self.next_id("d"));
        let internal = destination.surface == Surface::Internal;
        // A `<daimon-result>` declaration is evidence for the requesting
        // side (an internal return keeps it); it never reaches a person.
        let text = if internal {
            text
        } else {
            crate::declaration::strip(&text)
        };
        self.put_delivery(Delivery {
            id: id.clone(),
            conversation: None,
            turn,
            covers: covers.clone(),
            destination,
            audience,
            part,
            parts,
            kind,
            text,
            file: None,
            state: if internal {
                DeliveryState::Published {
                    message: None,
                    at: self.now,
                }
            } else {
                DeliveryState::Pending
            },
            created_at: self.now,
            late: None,
            said: None,
        });
        self.emit(EventKind::Delivery {
            delivery: id.clone(),
            state: if internal { "published" } else { "pending" }.into(),
        });
        if internal && kind == DeliveryKind::Answer {
            for oid in covers {
                self.publication_receipt(&oid);
            }
        }
        id
    }

    /// The consulted side answered: its result closes the consultation and
    /// becomes a return original of the owner, referring to the human
    /// original (never a copy of its obligation). An arbiter answers once.
    pub(crate) fn consultation_return(
        &mut self,
        cid: &ConsultationId,
        parts: &[ResultPart],
        stopped: Option<EarlyStop>,
    ) {
        let Some(mut c) = self.state.consultations.get(cid).cloned() else {
            return;
        };
        if c.state != ConsultationState::Open {
            return;
        }
        let text = self.rendered(&c, parts);
        c.answer = Some(text.clone());
        // The status goes to the requester beside the authored answer, and
        // with a result it may not see any part of, not at all.
        let shown = parts.is_empty() || parts.iter().any(|p| self.shown(&c, p));
        let returned = match stopped.as_ref().filter(|_| shown) {
            Some(s) if parts.is_empty() => s.notice(false),
            Some(s) => format!("{text}\n\n{}", s.notice(true)),
            None => text,
        };
        let rid = self.queue_return(&c, returned);
        c.stopped_early = stopped;
        c.result = parts.to_vec();
        c.state = ConsultationState::Returned { original: rid };
        self.put_consultation(c);
        self.emit(EventKind::ConsultationClosed {
            consultation: cid.clone(),
        });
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
            let why = self
                .state
                .turns
                .get(turn)
                .filter(|t| t.wrote_nothing())
                .and_then(|t| Some(t.stopped_early.as_ref()?.notice(false)))
                .map_or_else(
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
                format!(
                    "{why} message has no answer. The conversation goes on: ask again if you still need it."
                ),
            );
        }
    }

    pub(crate) fn queue_return(
        &mut self,
        c: &crate::model::Consultation,
        mut text: String,
    ) -> OriginalId {
        // The human may have corrected the question while it was consulted:
        // the return carries those corrections as context, so the one answer
        // to the consulted original integrates both (ADR 0007). A correction
        // is a message of the same author in the same place as the question
        // whose own audience may see everything the question's answer shows;
        // a private or unrelated message never enters the return.
        let question = c.original.as_ref().and_then(|h| self.original(h).ok());
        let since: Vec<String> = question
            .as_ref()
            .map(|q| {
                let mut later: Vec<&Original> = self
                    .state
                    .originals
                    .values()
                    .filter(|o| {
                        o.conversation == c.from
                            && o.id != q.id
                            && o.author == q.author
                            && o.return_address.surface == q.return_address.surface
                            && o.return_address.conversation == q.return_address.conversation
                            && (o.audience == Audience::Everyone || o.audience == q.audience)
                            && o.receipts.reception >= c.opened_at
                    })
                    .collect();
                later.sort_by(|a, b| super::queue::admission(a).cmp(&super::queue::admission(b)));
                later.iter().map(|o| format!("«{}»", o.text)).collect()
            })
            .unwrap_or_default();
        if !since.is_empty() {
            text = format!("{text}{CORRECTIONS}{}", since.join(" "));
        }
        let human = c.original.as_ref().and_then(|h| self.original(h).ok());
        let return_address = human
            .as_ref()
            .map(|h| h.return_address.clone())
            .or_else(|| self.home_address(&c.from))
            .unwrap_or(ReturnAddress {
                surface: Surface::Internal,
                conversation: c.from.0.clone(),
                message: None,
            });
        let audience = human
            .as_ref()
            .map_or(Audience::Everyone, |h| h.audience.clone());
        let rid = OriginalId::new(self.next_id("o"));
        self.put_original(Original {
            id: rid.clone(),
            conversation: c.from.clone(),
            author: Author::Conversation { id: c.to.clone() },
            surface: Surface::Internal,
            kind: InputKind::Text,
            text,
            attachments: Vec::new(),
            return_address,
            audience,
            receipts: Receipts {
                reception: self.now,
                incorporation: None,
                publication: None,
                shown: None,
            },
            obligation: None,
            refers_to: c.original.clone(),
            consultation: Some(c.id.clone()),
            phase: Phase::Queued,
            attempts: Vec::new(),
            declined_by: Vec::new(),
            held: false,
            wake: crate::model::WakeClass::Evidence,
            dedup: None,
            envelope: None,
        });
        self.emit(EventKind::OriginalReceived {
            original: rid.clone(),
            conversation: c.from.clone(),
        });
        self.returned(&c.from, &rid);
        rid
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
    /// time on (#1665).
    fn did_not_open(&mut self, sid: &SessionId, reason: &str) {
        self.did_not_open_told(sid, reason, 2);
    }

    /// [`Self::did_not_open`], its human told from failure `tell_from` on: a
    /// failed probe is no chance, it is told the first time.
    fn did_not_open_told(&mut self, sid: &SessionId, reason: &str, tell_from: u32) {
        let mut f = self.failures.remove(sid).unwrap_or_default();
        f.count += 1;
        let wait = self.backoff(f.count);
        f.retry_at = Some(self.now.plus(wait));
        let reason: String = reason.chars().take(200).collect();
        if f.count >= tell_from
            && !f.told
            && let Some(s) = self.state.sessions.get(sid).cloned()
        {
            f.told = self.notice_home(
                &s.conversation,
                Vec::new(),
                format!("The session of this conversation does not open: {reason}. Nothing is lost: what you write waits, and I keep trying, at once when you write."),
            );
        }
        self.failures.insert(sid.clone(), f);
    }

    /// Tries again the sessions that did not open and are due.
    fn retry_opens(&mut self) {
        let now = self.now;
        let due: Vec<SessionId> = self
            .failures
            .iter_mut()
            .filter_map(|(sid, f)| f.retry_at.take_if(|at| *at <= now).map(|_| sid.clone()))
            .collect();
        for sid in due {
            if self.links.contains_key(&sid) {
                self.end_worker(&sid);
            } else {
                self.start_worker(&sid);
            }
        }
    }

    fn start_worker(&mut self, sid: &SessionId) {
        if let Some(s) = self.state.sessions.get(sid)
            && s.state != SessionState::Archived
        {
            let harness = s.harness.clone();
            self.effect(Effect::Start {
                session: sid.clone(),
                harness,
            });
        }
    }

    /// The worker of a session is gone. `restart`: start another.
    pub(crate) fn worker_gone(&mut self, sid: &SessionId, restart: bool) {
        let link = self.links.remove(sid).unwrap_or_default();
        let Some(session) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        let resumable = link.caps().resume;
        if let Some(t) = self.live_turn(sid) {
            match (&t.state, t.interrupt_requested) {
                // It did not get ready in time (`on_tick`).
                (TurnState::Preparing, None) if t.deadline <= self.now => self.finish(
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
                _ => self.finish(&t.id, cut(&t)),
            }
        }
        if !restart || session.state == SessionState::Archived {
            return;
        }
        // A worker that served and went away on its own took its stop hook
        // with it: the core resumes the goal once the next one opened.
        if link.opened && link.ending.is_none() {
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
        if !waits(self) {
            self.start_worker(sid);
        }
    }

    /// A running turn lost its worker or its core. It may go on in the
    /// worker that owns it, so its silence counts from now.
    fn recovering(&mut self, mut t: Turn) {
        t.state = TurnState::Recovering;
        t.deadline = self.turn_deadline(t.started_at);
        self.put_turn(t);
    }

    /// A turn that was never committed: every attempt proven not sent.
    fn finish_withdrawn(&mut self, t: &Turn) {
        let mut t = t.clone();
        t.state = TurnState::Withdrawn;
        self.put_turn(t.clone());
        self.resume_ended(&t, ResumeEnd::Withdrawn);
        self.handover_ended(&t, None);
        self.warning_not_given(&t.session, &t.id);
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
        self.recount_served();
        let sending: Vec<Delivery> = self
            .state
            .deliveries
            .values()
            .filter(|d| matches!(d.state, DeliveryState::Sending { .. }))
            .cloned()
            .collect();
        for mut d in sending {
            d.state = DeliveryState::Uncertain { since: self.now };
            let id = d.id.clone();
            self.put_delivery(d.clone());
            self.emit(EventKind::Delivery {
                delivery: id,
                state: "uncertain".into(),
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
        for conversation in goals {
            self.arm_resume(&conversation);
        }
        self.start_workers();
    }

    /// Deadlines, interrupts past their grace, retries, holds, consultations.
    pub(crate) fn on_tick(&mut self) {
        self.wait_tick();
        let now = self.now;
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
        let lapsed: Vec<crate::model::Consultation> = self
            .state
            .consultations
            .values()
            .filter(|c| c.state == ConsultationState::Open && c.deadline <= now)
            .cloned()
            .collect();
        for mut c in lapsed {
            // Outside this core (#1728) the other engine still holds the
            // request: a later answer comes as a session result, unless a
            // Stop withdrew it.
            let text = if self.state.conversations.contains_key(&c.to) {
                "The consultation expired without an answer."
            } else {
                "No answer yet. Unless a Stop withdrew it, it is still asked; a later answer comes as a session result."
            };
            let rid = self.queue_return(&c, text.into());
            c.state = ConsultationState::Expired { original: rid };
            let cid = c.id.clone();
            self.put_consultation(c);
            self.emit(EventKind::ConsultationClosed { consultation: cid });
        }
        self.retry_opens();
        let unanswered: Vec<SessionId> = self
            .links
            .iter_mut()
            .filter_map(|(sid, l)| l.steers_due.take_if(|at| *at <= now).map(|_| sid.clone()))
            .collect();
        for sid in unanswered {
            self.end_worker(&sid);
        }
        self.tell_unended();
        let live: Vec<Turn> = self.live_turns().cloned().collect();
        for t in live {
            match t.interrupt_requested {
                // Not ready in time: proven unsent once its worker ended.
                None if t.state == TurnState::Preparing && t.deadline <= now => {
                    self.end_worker(&t.session);
                }
                None if t.state == TurnState::Preparing => {}
                None if t.deadline <= now || self.handover_overdue(&t) => {
                    self.request_interrupt(&t, InterruptReason::Deadline);
                }
                // The worker that waits for a turn's owner bounds that itself;
                // ending it would leave the owner alone with the turn.
                Some((at, _))
                    if t.state != TurnState::Recovering
                        && at.plus(self.config.interrupt_grace_ms) <= now =>
                {
                    self.end_worker(&t.session);
                }
                _ => {}
            }
        }
    }

    /// A stop waits for the end of a worker that does not end: its human is
    /// told that, once.
    fn tell_unended(&mut self) {
        let (now, grace) = (self.now, self.config.interrupt_grace_ms);
        let stopping: Vec<_> = self
            .state
            .conversations
            .values()
            .filter(|c| c.stop.as_ref().is_some_and(|s| s.confirmed_at.is_none()))
            .filter_map(|c| Some((c.id.clone(), c.session.clone()?)))
            .collect();
        for (id, sid) in stopping {
            let late = |l: &super::Link| {
                !l.end_told && l.leaving().is_some_and(|at| at.plus(grace) <= now)
            };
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
        let mut turn = t.clone();
        if turn.interrupt_requested.is_some() && reason != InterruptReason::Human {
            return;
        }
        turn.interrupt_requested = Some((self.now, reason));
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
        let now = self.now;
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

/// A text as a surface publishes it: without the worker's declaration, in
/// pieces within the surface's length limit.
pub(crate) fn surface_texts(surface: Surface, text: &str) -> Vec<String> {
    let text = if surface == Surface::Internal {
        text.to_string()
    } else {
        crate::declaration::strip(text)
    };
    match surface.text_limit() {
        Some(limit) => crate::segment::segments(&text, limit),
        None => vec![text],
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
fn people_time(t: Timestamp) -> String {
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
