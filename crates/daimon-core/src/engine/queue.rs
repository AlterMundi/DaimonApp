//! Originals and the queue: reception, the one scheduling rule, the one
//! steer rule, and the phase guard that keeps proven facts.

use serde::{Deserialize, Serialize};

use super::brake::waits_on_brake;
use super::pause::Gate;
use super::project::Work;
use super::{Core, binding_key};
use crate::contract::{InterruptSupport, Request, TurnInput, during_turn};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{AttemptId, ConversationId, Order, OriginalId, SessionId, Timestamp, TurnId};
use crate::model::{
    Attachment, Attempt, AttemptState, AttemptVia, Audience, Author, BindingState, Delivery,
    Evidence, EvidenceKind, FenceReason, InputKind, InterruptCause, Obligation, ObligationState,
    Original, Phase, ProjectMark, Receipts, ReturnAddress, Session, SessionState, Shown, Surface,
    SurfaceEnvelope, Turn, TurnClock, TurnKind, TurnResult, TurnState, WakeClass,
};

/// An original as a transport hands it to the core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incoming {
    /// The conversation it belongs to.
    pub conversation: ConversationId,
    /// Who wrote it.
    pub author: Author,
    /// Surface.
    pub surface: Surface,
    /// Kind.
    pub kind: InputKind,
    /// Text.
    pub text: String,
    /// Files.
    pub attachments: Vec<Attachment>,
    /// Where its answer goes.
    pub return_address: ReturnAddress,
    /// Who may see its answer.
    pub audience: Audience,
    /// Surface-side deduplication key (for example the update id).
    pub dedup: Option<String>,
    /// The surface's envelope (crosscheck 7f).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope: Option<SurfaceEnvelope>,
    /// Its wake class (#1823): only `Evidence` starts the loop brake's count
    /// again, lifts a goal's brake and ends a goal's wait. Absent: evidence.
    #[serde(default)]
    pub wake: WakeClass,
}

impl Incoming {
    /// Whether the core takes a message of that client, and an answer for the
    /// one it asks for ([`Surface::admitted`]). An id that begins with `heard:` is
    /// of what a microphone heard, and of nothing else.
    pub(crate) fn admitted(&self) -> Result<(), CoreError> {
        let heard = self.envelope.as_ref().is_some_and(|e| e.heard.is_some());
        if let Some(id) = (self.dedup.as_ref()).filter(|id| !heard && id.starts_with("heard:")) {
            return Err(CoreError::Rejected(format!(
                "{id} is of what a microphone heard"
            )));
        }
        self.surface.admitted()?;
        self.return_address.surface.admitted()
    }
}

/// The result of receiving an original.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Received {
    /// The original (the existing one for a duplicate).
    pub original: OriginalId,
    /// True when the surface delivered it again; nothing new was queued.
    pub duplicate: bool,
}

/// What a turn is told with a private message, where there are projects.
const PRIVATE: &str = "\n[core: only its writer may see this message, so it is not passed on to a project's conversation. If it is about a project, answer it here, say that no project guide was applied, and do not give it as a ruling of that project.]";

/// What the model reads after the input of the turn that follows one that was
/// cut: only the harness's own history, if it kept it, says how far that got.
pub(crate) const CUT_BEFORE: &str = "\n[The turn before this one was cut and may be partly done: how far it got is not known. It is not repeated for you: check before you repeat anything that has effects.]";

/// Scheduling class: human originals and consultation returns (which carry
/// a human obligation) go first.
fn first_class(o: &Original) -> bool {
    o.author.is_human() || o.refers_to.is_some()
}

/// Where an original's answer goes: its surface and conversation. One per
/// turn, as one audience is: a turn's answer is one text, and an answer
/// meant for the app is never also posted to Telegram, nor the reverse
/// (`SabioAstra` r3 #1797-3).
fn destination(o: &Original) -> (Surface, &str) {
    (
        o.return_address.surface,
        o.return_address.conversation.as_str(),
    )
}

/// A request of another engine's conversation never shares a turn: its answer
/// returns to that conversation alone (#1694). One of this core's has that
/// conversation's own audience, which already keeps it apart.
fn alone(o: &Original) -> bool {
    matches!(o.author, Author::Session { .. })
}

/// Where an original's answer is read: its surface and conversation there.
fn place(o: &Original) -> (Surface, String) {
    (
        o.return_address.surface,
        o.return_address.conversation.clone(),
    )
}

/// The files one turn brings together, as the harnesses take them in one prompt
/// (#1554): the first that has any, then in order while they fit.
fn files_fit() -> impl FnMut(&Original) -> bool {
    const FILES: usize = 8;
    const BYTES: u64 = 4 * 1024 * 1024;
    let (mut files, mut bytes) = (0, 0_u64);
    move |o| {
        let first = files == 0;
        let given = o.given().count();
        files += given;
        bytes = o.given().fold(bytes, |n, a| n.saturating_add(a.bytes));
        first || given == 0 || (files <= FILES && bytes <= BYTES)
    }
}

/// What the model reads after a message of a person's that is given again.
const AGAIN: &str = "\n[core: you already had this message, in a turn that read something else too, and all it asked for was attended there except this: a goal that this person paused was not resumed, because only a message of theirs, alone, may ask for it. If this message asks to resume one, call goal_resume now with `conversation` (goal_get is refused here, and not needed) and say what came of it. If it does not, resume nothing. Do nothing else of it again, with any tool.]";

/// What the model reads after an input whose turn the pause of everything cut.
const PAUSED_BEFORE: &str = "\n[core: you already had this, in a turn that was cut when the person paused everything for some minutes. Go on from where it was, and check before you repeat anything that has effects.]";

/// How much of what a person wrote after a message goes with it.
const SINCE: usize = 16 * 1024;

/// Said of a quoted message the harness was given, with no evidence of a read.
const NOT_KNOWN_READ: &str = "[it is not known whether this one was read]\n";

/// Said of a quoted one that the harness had and is to be given again.
const COMES_AGAIN: &str =
    "[this one waits to be given again in its own turn: do nothing of it now]\n";

/// These messages, oldest first, as far as [`SINCE`] goes, each after what is
/// said of it. Whatever may pass for the end of a line is one: nothing of a
/// quote leaves it.
fn quoted(messages: &mut [(&Original, &str)]) -> Option<String> {
    const ENDS: [char; 7] = [
        '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
    ];
    messages.sort_by_key(|(o, _)| std::cmp::Reverse(admission(o)));
    let (mut said, mut size) = (Vec::new(), 0);
    for (o, of_it) in messages {
        size += o.text.len();
        if size > SINCE {
            said.push("> [earlier or longer ones are left out here]".into());
            break;
        }
        let words = if o.text.trim().is_empty() {
            let files: Vec<&str> = o.attachments.iter().map(|a| a.name.as_str()).collect();
            let files = files.join(", ").replace(ENDS, " ");
            format!("[a message with no words, only files: {files}]")
        } else {
            let text = o.text.replace("\r\n", "\n").replace(ENDS, "\n> ");
            format!("> {text}")
        };
        said.push(format!("{of_it}{words}"));
    }
    said.reverse();
    (!said.is_empty()).then(|| said.join("\n\n"))
}

/// Admission order: the reception receipt, then the id. It travels with
/// the original through a handover; the id alone does not order originals
/// admitted under different id spaces (core-spec §5.1, M4).
pub(crate) fn admission(o: &Original) -> (crate::ids::Timestamp, &OriginalId) {
    (o.receipts.reception, &o.id)
}

impl Core {
    /// Receives an original. Its answer obligation is set here, with exactly
    /// one owner: the conversation that received it.
    pub fn receive(
        &mut self,
        now: crate::ids::Timestamp,
        incoming: Incoming,
    ) -> Result<Received, CoreError> {
        self.receive_about(now, incoming, None)
    }

    /// Receives an original that is about a project (#1914), by its id as the
    /// registry gives it.
    ///
    /// # Errors
    /// As [`Core::receive`].
    pub fn receive_about(
        &mut self,
        now: crate::ids::Timestamp,
        incoming: Incoming,
        project: Option<String>,
    ) -> Result<Received, CoreError> {
        incoming.admitted()?;
        self.run(now, |core| {
            let mut incoming = incoming;
            // Another conversation's request about a project goes to where
            // that project is worked, unless it came before.
            let request = matches!(incoming.author, Author::Session { .. });
            let known = core.received(&incoming);
            if request && known.is_none() {
                incoming.conversation = core.worked_at(&incoming.conversation, project.as_deref());
            }
            let received = core.receive_inner(incoming)?;
            if received.duplicate {
                return Ok(received);
            }
            if let Some(id) = project
                && let Ok(mut o) = core.original(&received.original)
            {
                o.project = Some(ProjectMark { id, revision: None });
                core.store_original(o);
            }
            core.arbiter_quota(&received.original);
            Ok(received)
        })
    }

    /// The original this one came as before, to the conversation or to one it
    /// keeps for a project.
    fn received(&self, incoming: &Incoming) -> Option<OriginalId> {
        let key = incoming.dedup.as_ref()?;
        let at = self.family(&incoming.conversation);
        at.into_iter()
            .find_map(|c| self.state.dedup.get(&(c, key.clone())).cloned())
    }

    pub(crate) fn receive_inner(&mut self, incoming: Incoming) -> Result<Received, CoreError> {
        self.conversation(&incoming.conversation)?;
        if let Some(original) = self.received(&incoming) {
            return Ok(Received {
                original,
                duplicate: true,
            });
        }
        // Routine attention never resets the count or lifts a brake: only
        // the evidence a goal waits for does (#1823, design §9.3).
        if incoming.wake == WakeClass::Evidence {
            self.outside_input(&incoming.conversation, &incoming.author);
        }
        let id = OriginalId::new(self.next_id("o"));
        // A person's message owes its surface the reaction of its final
        // stage until the surface confirms it (review of #1777, round 2).
        let shown = matches!(incoming.author, Author::Human { .. }).then(Shown::default);
        let original = Original {
            id: id.clone(),
            conversation: incoming.conversation.clone(),
            author: incoming.author,
            surface: incoming.surface,
            kind: incoming.kind,
            text: incoming.text,
            attachments: incoming.attachments,
            return_address: incoming.return_address,
            audience: incoming.audience,
            wake: incoming.wake,
            receipts: Receipts {
                reception: self.now,
                incorporation: None,
                publication: None,
                shown,
            },
            obligation: Some(Obligation {
                owner: incoming.conversation.clone(),
                state: ObligationState::Open,
            }),
            refers_to: None,
            consultation: None,
            phase: Phase::Queued,
            attempts: Vec::new(),
            declined_by: Vec::new(),
            dedup: incoming.dedup,
            envelope: incoming.envelope,
            commission: None,
            again: None,
            speaks_to: None,
            project: None,
        };
        self.put_original(original);
        self.emit(EventKind::OriginalReceived {
            original: id.clone(),
            conversation: incoming.conversation.clone(),
        });
        self.heard_came(&id);
        self.tell_missed_pause(&incoming.conversation);
        self.tell_kept_closed(&incoming.conversation, &id);
        self.human_waits(&id);
        Ok(Received {
            original: id,
            duplicate: false,
        })
    }

    /// A person writes to a conversation that nobody stopped and that moved
    /// here closed ([`crate::model::StopRecord::keeps_closed`]): they read how
    /// it opens, once for all that then waits. Not at what waited when it
    /// moved: nobody wrote now.
    fn tell_kept_closed(&mut self, conversation: &ConversationId, wrote: &OriginalId) {
        let conv = self.state.conversations.get(conversation);
        let Some(stop) = conv
            .and_then(|c| c.stop.as_ref())
            .filter(|s| matches!(s.by, Author::Module { .. }))
        else {
            return;
        };
        let since = stop.at;
        let person = |o: &Original| o.author.is_human() && o.written_at() >= since;
        if self.state.originals.get(wrote).is_some_and(person)
            && !self
                .queued_of(conversation)
                .any(|o| person(o) && o.id != *wrote)
        {
            let text = "This conversation is kept closed: whoever moved it here left it so, and nothing runs in it. What you wrote is kept. Send /resume and I open it and answer.";
            self.notice_home(conversation, Vec::new(), text.into());
        }
    }

    /// Sets an original's phase. A proven fact is never relabeled
    /// `uncertain` (F10): `uncertain` is only reachable from an exposed
    /// attempt (`submitting` or `accepted`). Returns whether it changed.
    pub(crate) fn set_phase(&mut self, id: &OriginalId, phase: Phase) -> bool {
        let Some(mut o) = self.state.originals.get(id).cloned() else {
            return false;
        };
        if matches!(phase, Phase::Uncertain { .. })
            && !matches!(o.phase, Phase::Submitting | Phase::Accepted)
        {
            return false;
        }
        if o.phase == phase {
            return false;
        }
        o.phase = phase;
        let name = o.phase.name().to_string();
        self.put_original(o);
        self.emit(EventKind::PhaseChanged {
            original: id.clone(),
            phase: name,
        });
        true
    }

    /// Makes every scheduling decision the current state allows. Idempotent.
    pub(crate) fn pump(&mut self) {
        if self.lent() {
            return;
        }
        self.gather();
        let all = self.served_in_order();
        // All are asked before a Stop, which is of all of them, is confirmed.
        for id in &all {
            self.halt(id);
        }
        for id in all {
            self.confirm_stop(&id);
            self.settle_cuts(&id);
            self.end_vetoed(&id);
            self.tell_held(&id);
            self.free_for_person(&id);
            // A crossing gives nothing new, a new session included.
            if self.crosses(&id) {
                continue;
            }
            let conv = self.state.conversations.get(&id).cloned();
            if !conv.is_some_and(|c| self.change_first(&c)) {
                self.pump_conversation(&id);
            }
        }
    }

    /// What a conversation asked of its harness may still run: a live turn, a
    /// steer that nobody answered, a worker that was told to end and has not,
    /// or a turn that one left behind. The session need not open again for that:
    /// the worker that finds nothing left of the one before says so.
    pub(crate) fn may_run(&self, id: &ConversationId) -> bool {
        let conv = self.state.conversations.get(id);
        self.live_turn_of(id).is_some()
            || self.checks_out(id)
            || self.halting(id).is_some()
            || conv.and_then(|c| c.session.as_ref()).is_some_and(|sid| {
                self.left.contains(sid)
                    || self.links.get(sid).is_some_and(|l| l.leaving().is_some())
                    || (!self.link(sid).alone && !self.open_attempts(sid).is_empty())
            })
    }

    /// What [`Core::may_run`] waits for, in words for a person.
    #[must_use]
    pub fn waits_for(&self, id: &ConversationId) -> String {
        if !self.may_run(id) {
            let of = self.children_of(id).into_iter().find(|c| self.may_run(c));
            if let Some(child) = of {
                let project = self.project_of(&child).unwrap_or_default();
                return format!("project {project}: {}", self.waits_for(&child));
            }
        }
        let conv = self.state.conversations.get(id);
        let sid = conv.and_then(|c| c.session.as_ref());
        let harness = conv.and_then(|c| c.harness.as_ref());
        let harness = harness.map_or("harness", |h| h.as_str());
        let link = sid.and_then(|s| self.links.get(s));
        if let Some((process, _)) = link.and_then(|l| l.unended) {
            format!(
                "worker process {process} ({harness}) was told to end, and it is not proven that it and all it started have ended"
            )
        } else if link.is_some_and(|l| l.ending.is_some()) {
            format!("the {harness} worker was told to end and it has not")
        } else if sid.is_some_and(|s| self.left.contains(s)) {
            format!(
                "the {harness} worker that ran the last turn was lost, and the next one has not yet seen all it started end"
            )
        } else if self.live_turn_of(id).is_some() {
            "the current turn was asked to stop and it has not ended".into()
        } else if self.checks_out(id) {
            "a check for its goal's wait is still running".into()
        } else if let Some((_, halt)) = self.halting(id) {
            let own = halt.runs.clone();
            own.unwrap_or(format!(
                "the {harness} worker has not said yet that no turn runs"
            ))
        } else {
            "the last turn has not said whether it took a message".into()
        }
    }

    /// A requested stop is confirmed once nothing of the conversation can
    /// still run. Only then is the human told it stopped. It holds only while
    /// that does: with a new worker, or work seen, it is to be confirmed anew.
    fn confirm_stop(&mut self, id: &ConversationId) {
        let Some(mut conv) = self.state.conversations.get(id).cloned() else {
            return;
        };
        let Some(stop) = conv.stop.as_mut() else {
            return;
        };
        let rests = !self.family_runs(id);
        if stop.confirmed_at.is_some() == rests {
            return;
        }
        let again = stop.said;
        let resume = stop.resume.take_if(|_| rests);
        // One that an earlier release kept is of before any pause.
        let asked = conv.resumed.or(Some(Order::core(Timestamp(0), 0)));
        stop.said |= !rests;
        stop.confirmed_at = rests.then_some(self.now);
        let (by, evidence) = (Some(stop.by.clone()), stop.evidence);
        self.put_conversation(conv);
        self.emit(EventKind::StopChanged {
            conversation: id.clone(),
            stopped: true,
            by,
            evidence,
        });
        if !rests {
            return; // Nothing the human does not know.
        }
        if !again || self.found.contains_key(id) {
            let mut text = self.stopped_text(id);
            if resume.is_some() {
                let more = match self.pause_of(id).map(|p| p.until) {
                    None => " I resume it now, as you asked.".into(),
                    Some(until) => format!(
                        " Its Stop is over, as you asked. You paused everything after that: it goes on with the rest at {}, or with /resume.",
                        super::turns::people_time(until)
                    ),
                };
                text.push_str(&more);
            }
            self.notice_home(id, Vec::new(), text);
        }
        if let Some(by) = resume
            && self.resume_from(self.now, id, by, None, asked).is_ok()
        {
            // Let go of before it is given anything.
            for id in self.family(id) {
                self.halt(&id);
            }
        }
    }

    /// This running turn declined a steer of it.
    fn declined(&self, o: &Original, turn: &TurnId) -> bool {
        let attempts = o.attempts.iter();
        attempts
            .filter_map(|a| self.state.attempts.get(a))
            .any(|a| &a.turn == turn && a.state == AttemptState::NotSent)
    }

    fn pump_conversation(&mut self, id: &ConversationId) {
        let Some(conv) = self.state.conversations.get(id).cloned() else {
            return;
        };
        let Some(sid) = conv.session.clone() else {
            return; // No harness selected: originals wait (no default, F9).
        };
        let Some(session) = self.state.sessions.get(&sid).cloned() else {
            return;
        };
        self.wake_child(&conv, &session);
        self.restart_shut(id, &sid);
        if !self.ensure_open(&conv, &session) {
            return;
        }
        // A worker that is being ended takes nothing more: what it ran may go
        // on until it is gone, also where nobody asked for a stop (a deadline).
        // So may a steer that has no answer yet.
        let link = self.link(&sid);
        let busy = link.leaving().is_some() || link.steers_since.is_some();
        if session.state != SessionState::Open || !link.opened || busy {
            return;
        }
        if let Some(turn) = self.live_turn(&sid) {
            if turn.state == TurnState::Running {
                self.offer_steers(&conv.id, &sid, &turn);
                self.steer_by_rest(&conv.id, &sid, &turn);
            }
            return;
        }
        if self.stopped(id) {
            // A stop ends the goal's loop too: a resume waits for no one.
            self.resume.remove(id);
            return;
        }
        if self.must_rest(id) {
            return; // The harness is let go first (`free_for_person`).
        }
        // Another session waits for what the harness runs, and this one serves.
        let changes = self.changes(&conv) && self.end_waits(id).is_none();
        // A project's goes to where its parent is with its next worker, once
        // it is at rest: until then its work waits, and nothing it runs ends.
        let away = self.away(&session) && self.moving(&sid).is_none();
        if away {
            self.restarts.entry(sid.clone()).or_insert(true);
        }
        if self.held(&conv.id, &sid) || self.restart_first(id, &sid) || changes || away {
            return;
        }
        if self.queued_of(id).any(|o| self.chain_keeps(&conv, o)) {
            self.pause_spent(id);
        }
        let batch = self.next_batch(&conv.id);
        if batch.is_empty() {
            if self.trial_due(&conv) && !self.resume.contains_key(id) {
                self.arm_resume(id);
            }
            if !self.goal_yields(id) {
                self.resume_goal_turn(&conv.id, &sid);
            }
        } else if self.may_start(&conv) {
            let work = self.work(&conv.id, &batch);
            if self.guide_ready(&conv.id, &work) {
                self.start_turn(&sid, &conv.id, &batch, &work);
            }
        }
    }

    /// Sends `open` when the worker is up. Returns false while the session
    /// cannot serve at all.
    fn ensure_open(&mut self, conv: &crate::model::Conversation, session: &Session) -> bool {
        let link = self.link(&session.id);
        match &session.state {
            SessionState::Archived | SessionState::Fenced { .. } => return false,
            SessionState::Opening | SessionState::Open => {}
        }
        if link.descriptor.is_none() || link.open_sent {
            return true;
        }
        if self.config.require_binding {
            match self
                .state
                .bindings
                .get(&binding_key(&conv.embodiment))
                .cloned()
                .unwrap_or(BindingState::Unknown)
            {
                BindingState::Verified { .. } => {}
                BindingState::Unknown => return false,
                BindingState::Refused { .. } => {
                    self.fence(&session.id, FenceReason::IdentityRefused);
                    return false;
                }
            }
        }
        let mut recovering: Vec<TurnId> = self
            .live_turns()
            .filter(|t| t.session == session.id && t.state == TurnState::Recovering)
            .map(|t| t.id.clone())
            .collect();
        for a in self.open_attempts(&session.id) {
            if !recovering.contains(&a.turn) {
                recovering.push(a.turn);
            }
        }
        let stopping: Vec<TurnId> = self
            .live_turns()
            .filter(|t| recovering.contains(&t.id) && t.interrupt_requested.is_some())
            .map(|t| t.id.clone())
            .collect();
        // One that cannot be read now is tried again for the first file.
        let workspace = self.workspace(&conv.id).unwrap_or_default();
        let _ = self.hold_workspace(&workspace, true);
        self.send(
            &session.id,
            Request::Open {
                session: session.id.clone(),
                conversation: conv.id.clone(),
                workspace,
                identity: format!("{}@{}", conv.embodiment.being, conv.embodiment.embodiment),
                native_session: session.native_session.clone(),
                seed: session.seed.clone(),
                config: Box::new(crate::contract::AdapterConfig {
                    outputs: self.outputs(&session.id),
                    ..self.config.adapter.clone()
                }),
                recovering,
            },
        );
        for turn in stopping {
            self.send(&session.id, Request::Interrupt { turn });
        }
        if let Some(link) = self.links.get_mut(&session.id) {
            link.open_sent = true;
        }
        true
    }

    pub(crate) fn fence(&mut self, sid: &SessionId, reason: FenceReason) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned() {
            if s.state == SessionState::Archived {
                return;
            }
            s.state = SessionState::Fenced { reason };
            self.put_session(s);
            self.emit(EventKind::SessionState {
                session: sid.clone(),
                state: "fenced".into(),
            });
        }
    }

    pub(crate) fn held(&self, conv: &ConversationId, sid: &SessionId) -> bool {
        // What holds a conversation holds those it keeps for projects.
        let parent = self.address_of(conv);
        self.state.holds.values().any(|h| {
            h.expires_at > self.now
                && match &h.scope {
                    crate::model::HoldScope::Conversation { id } => id == conv || *id == parent,
                    crate::model::HoldScope::Session { id } => id == sid,
                }
        })
    }

    /// A return, a request of another engine's conversation, or what was heard,
    /// kept in the queue by the loop brake (#1636, #1694, #2189).
    pub fn waits_for_input(&self, o: &Original) -> bool {
        matches!(self.gate(o), Gate::Waits | Gate::Over)
            || self
                .state
                .conversations
                .get(&self.address_of(&o.conversation))
                .is_some_and(|c| {
                    c.automatic.paused.is_some() && waits_on_brake(o) || self.chain_keeps(c, o)
                })
    }

    /// The next turn's originals: everything the running turn did not take, of
    /// every surface, in the order admitted.
    fn next_batch(&self, conv: &ConversationId) -> Vec<OriginalId> {
        let mut queued: Vec<&Original> = self
            .queued_of(conv)
            .filter(|o| &o.conversation == conv && o.phase == Phase::Queued)
            .filter(|o| !self.waits_for_input(o))
            .collect();
        queued.sort_by(|a, b| admission(a).cmp(&admission(b)));
        // Held for its failed turns: nothing of these, or the first when a
        // trial is due.
        let trial = queued.first().map(|o| o.id.clone());
        queued.retain(|o| !self.waits_on_failures(o));
        if queued.is_empty() {
            let due = (self.state.conversations.get(conv)).is_some_and(|c| self.trial_due(c));
            return trial.filter(|_| due).into_iter().collect();
        }
        // A consultation makes only the obligation it was made for wait
        // (AwaitingConsultation); every other human original progresses.
        let first: Vec<&Original> = (queued.iter().copied())
            .filter(|o| first_class(o))
            .collect();
        let class = if first.is_empty() { queued } else { first };
        // One audience per turn: the harness answers a turn as a whole, so
        // originals meant for different audiences never share one (a private
        // message is never mixed into a public answer). The others wait for
        // their own turn.
        let Some(lead) = class.first() else {
            return Vec::new();
        };
        if alone(lead) {
            return vec![lead.id.clone()];
        }
        let mut fits = files_fit();
        (class.iter().copied())
            .filter(self.in_order(|o| {
                o.audience == lead.audience
                    && destination(o) == destination(lead)
                    && !alone(o)
                    && self.gate(o) == self.gate(lead)
            }))
            .take_while(|o| fits(o))
            .map(|o| o.id.clone())
            .collect()
    }

    /// The one decision of whether an original carries the paired human's
    /// authority: a person's original that is not an unnamed member of the
    /// tribe (a Tribu mention, also one an earlier release kept under the
    /// paired human's identifier) and, where the owner described the paired
    /// human, whose identifier on its client is theirs. Every consumer of
    /// that authority asks this: the turn's authority to consult, a
    /// consultation's link back to its human original (also one opened by an
    /// earlier release), the corrections a return carries, and the decisions
    /// the record after a compaction keeps.
    pub(crate) fn human_authority(&self, o: &Original) -> bool {
        // What they forward is somebody else's words.
        o.forwarded().is_none() && self.wrote_paired(o)
    }

    /// What of the queue, in admission order, joins the next turn: what `joins`
    /// lets, but no message of a person after one of a person that has to wait
    /// for another turn, whatever surface they came by. Only a queued one that
    /// may go holds. One retained or uncertain is not in the queue, one given
    /// again was read in its place already, and what no person wrote neither
    /// holds nor is held. The turn that runs has a queue of its own
    /// (`offer_steers`).
    fn in_order(&self, joins: impl Fn(&Original) -> bool) -> impl FnMut(&&Original) -> bool {
        let mut held = false;
        move |o| {
            let person = o.author.is_human() && self.gate(o) == Gate::Goes;
            let joins = joins(o) && !(person && held);
            held |= person && !joins;
            joins
        }
    }

    /// Who wrote a person's original, where the owner described the paired
    /// human: the client, its identifier, and the name only where that
    /// identifier is the paired human's.
    pub(crate) fn speaker(&self, o: &Original) -> Option<Box<crate::contract::Speaker>> {
        let Author::Human { id } = &o.author else {
            return None;
        };
        let evidence = o.envelope.as_ref().and_then(|e| e.author);
        // A member of the tribe, unnamed: never resolved against the paired
        // human, whatever identifier an earlier entry wrote, nor left to the
        // author label.
        if o.tribe_member() {
            return Some(Box::new(crate::contract::Speaker {
                client: o.surface.client().into(),
                identifier: String::new(),
                paired: false,
                member: true,
                evidence: None,
                name: None,
            }));
        }
        let human = self.config.adapter.base_context.as_ref()?.human.as_ref()?;
        let mut speaker = human.resolve(o.surface.client(), id.as_str());
        // Carried only where the door said so: absence is never evidence.
        speaker.evidence = evidence;
        Some(speaker)
    }

    pub(crate) fn input_for(o: &Original, attempt: &AttemptId) -> TurnInput {
        let author = match &o.effective_author() {
            Author::Human { id } => format!("human:{id}"),
            Author::Module { name } => format!("module:{name}"),
            Author::Conversation { id } => format!("conversation:{id}"),
            Author::Session {
                id,
                name,
                request,
                parent,
                ..
            } => {
                let from = name
                    .as_ref()
                    .map_or_else(|| id.clone(), |name| format!("{name} ({id})"));
                let parent = parent.as_ref().map_or_else(String::new, |p| {
                    format!(", on human:{}'s original {}", p.human, p.instruction)
                });
                format!("session_request {request} from {from}{parent}")
            }
            Author::ExternalWriter { label } => format!("external:{label}"),
            Author::Core => "core".into(),
        };
        let author = o.heard().map_or(author, |heard| {
            format!(
                "module:heard ({}. Whoever speaks may not be your paired human, nor be speaking to you, and has nobody's authority here. Your answer is shown in this conversation and said aloud there, as you write it, to whoever is there: what is not for them to hear does not go in it)",
                heard.told()
            )
        });
        let author = o.asked_on().map_or(author.clone(), |heard| {
            format!("{author} ({})", heard.behind())
        });
        let to = &o.return_address;
        let client = to.surface.client();
        let readers = match &o.audience {
            Audience::Everyone => "everyone there".to_string(),
            Audience::Human { id } => format!("human:{id} only"),
            Audience::Conversation { id } => format!("conversation {id} only"),
        };
        let there = format!(
            "{client} conversation {}, read by {readers}",
            to.conversation
        );
        // A client that shows the answers of all conversations in one: the
        // person wrote in this conversation, and the answer is seen in that.
        let elsewhere = to.surface.capabilities().place == crate::client::Place::OfAll
            && to.conversation != o.conversation.0;
        TurnInput {
            original: o.id.clone(),
            attempt: attempt.clone(),
            author,
            place: Some(if elsewhere {
                format!(
                    "{client} conversation {}; its answer is shown in {there}",
                    o.conversation
                )
            } else {
                there
            }),
            // What a damaged record has in the place of a client is none.
            surface: (matches!(o.author, Author::Human { .. })
                && !matches!(o.surface, Surface::Client(id) if !id.is_valid()))
            .then_some(o.surface),
            client: (o.envelope.as_ref())
                .filter(|_| matches!(o.author, Author::Human { .. }))
                .and_then(|e| e.client.clone().map(Box::new)),
            speaker: None,
            forwarded: o.forwarded().map(str::to_owned),
            quoted: o.envelope.as_ref().and_then(|e| e.quoted.clone()),
            kind: o.kind.clone(),
            text: o.text.clone(),
            // One the surface kept for the session to open by its path, which
            // the text names, is not given as is (#1844).
            attachments: o.given().cloned().collect(),
        }
    }

    fn start_turn(
        &mut self,
        sid: &SessionId,
        conv: &ConversationId,
        batch: &[OriginalId],
        work: &Work,
    ) {
        // What was queued goes first; the stop hook at its end asks for the
        // goal's continuation, so the core need not resume it. Routine
        // attention leaves a timed wait as it was (#1823): the hook's request
        // after it is refused until the wait is over, and the core's own
        // retry still runs when it is due.
        let routine = !batch.is_empty()
            && batch.iter().all(|o| {
                self.state
                    .originals
                    .get(o)
                    .is_some_and(|o| o.wake == WakeClass::Routine)
            });
        let timed = self.resume.get(conv).is_some_and(|r| r.due > self.now);
        if !(routine && timed) {
            self.resume.remove(conv);
        }
        let trial = self.trial_starts(conv);
        self.count_heard(conv, batch);
        let cut = self.last_was_cut(conv);
        // The gate is the same for all of a batch.
        let first = batch.first().and_then(|o| self.state.originals.get(o));
        let closed = first.is_some_and(|o| matches!(self.gate(o), Gate::Again(_)));
        let rested = self.rested_spans(conv);
        let turn_id = TurnId::new(self.next_id("t"));
        let (of, project) = self.project_for_turn(sid, conv, work);
        let mut inputs = Vec::new();
        for (n, oid) in batch.iter().enumerate() {
            let Some(mut o) = self.state.originals.get(oid).cloned() else {
                continue;
            };
            let aid = AttemptId::new(self.next_id("a"));
            self.put_attempt(Attempt {
                id: aid.clone(),
                original: oid.clone(),
                turn: turn_id.clone(),
                via: AttemptVia::Submit,
                state: AttemptState::Pending,
                evidence: Vec::new(),
            });
            let mut input = Self::input_for(&o, &aid);
            input.speaker = self.speaker(&o);
            let at = o.receipts.reception;
            if o.author.is_human() && rested.iter().any(|(from, to)| *from <= at && at <= *to) {
                input.text = during_turn(&input.text);
            }
            if o.again.is_some() {
                input.text.push_str(AGAIN);
            }
            if let Gate::Again(Some(_)) = self.gate(&o) {
                input.text.push_str(PAUSED_BEFORE);
            }
            if let Some(note) = self.commission_note(&o) {
                input.text.push_str(&note);
            }
            if let Some(note) = self.given_before(&o, sid, &batch[n + 1..]) {
                input.text.push_str(&note);
            }
            inputs.push(input);
            o.attempts.push(aid);
            self.put_original(o);
            self.set_phase(oid, Phase::Submitting);
        }
        if let Some(last) = inputs.last_mut()
            && let Some(since) = self.wrote_since(batch)
        {
            last.text.push_str(&since);
        }
        // What it is worked for, where only its writer may see it (#1784).
        if work.is_none()
            && self.config.projects.is_some()
            && (batch.iter().filter_map(|o| self.state.originals.get(o)))
                .any(|o| o.author.is_human() && matches!(o.audience, Audience::Human { .. }))
            && let Some(last) = inputs.last_mut()
        {
            last.text.push_str(PRIVATE);
        }
        if cut && let Some(last) = inputs.last_mut() {
            last.text.push_str(CUT_BEFORE);
        }
        if let Some(last) = inputs.last_mut()
            && let Some(note) = self.taken_off_note(conv, &turn_id)
        {
            last.text.push_str(&note);
        }
        if let Some(first) = inputs.first_mut()
            && let Some(note) = self.aloud_note(conv, &turn_id, None)
        {
            first.text = format!("{note}\n\n{}", first.text);
        }
        self.put_turn(Turn {
            id: turn_id.clone(),
            session: sid.clone(),
            conversation: conv.clone(),
            kind: TurnKind::Originals,
            originals: batch.to_vec(),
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
            closed,
            speaks_to: None,
            took_unsaid: false,
        });
        self.emit(EventKind::TurnStarted {
            turn: turn_id.clone(),
            conversation: conv.clone(),
        });
        // After a native compaction the turn begins with what the harness
        // lost, from the record (1.13, #1802).
        let continuity = self.continuity_with(sid, &turn_id, true);
        self.send(
            sid,
            Request::Prepare {
                turn: turn_id,
                inputs,
                continuity,
                project,
            },
        );
    }

    /// The last turn that reached the harness here was left uncertain.
    fn last_was_cut(&self, conv: &ConversationId) -> bool {
        let reached = |t: &&Turn| match &t.state {
            TurnState::Finished { result, .. } => {
                !matches!(result, TurnResult::RefusedBeforeWork { .. })
            }
            _ => false,
        };
        self.state
            .turns
            .values()
            .filter(|t| &t.conversation == conv)
            .filter(reached)
            .max_by_key(|t| (t.started_at, &t.id))
            .is_some_and(|t| {
                matches!(
                    t.state,
                    TurnState::Finished {
                        result: TurnResult::Uncertain,
                        ..
                    }
                )
            })
    }

    /// The one steer rule (F13): a first-class original for a session with a
    /// running turn is offered through `steer` when the adapter declares it,
    /// whatever its kind or surface. Exposure is recorded before the offer.
    /// What is written where the turn answers is a queue of its own, in order:
    /// one that waits for a turn at another place does not hold it.
    fn offer_steers(&mut self, conv: &ConversationId, sid: &SessionId, turn: &Turn) {
        if !self.link(sid).caps().steer {
            return;
        }
        if self.stopped(conv) || !self.in_place(sid) {
            return;
        }
        // Nor into a turn asked to stop: what follows its interruption gets
        // the next turn (SabioAstra r6 #1797-2).
        if turn.interrupt_requested.is_some() {
            return;
        }
        // Nor into one that gives a message again: the two would have one
        // answer. An earlier release left the resume of a goal without a mark.
        if turn.closed || self.gives_again(turn) {
            return;
        }
        // Only originals for the turn's own audience are steered into it.
        let lead = turn
            .originals
            .first()
            .and_then(|o| self.state.originals.get(o));
        // A person's original is steered only into a turn whose words are
        // already said at the person's place: every internal item of it (not
        // only the lead) is answered there, none at an internal address and
        // none a request that never shares a turn. The harness says every
        // completed part while the turn runs, the last one too, and each goes
        // to every person of the turn, so an internal answer otherwise
        // becomes the reply to a person (M5 finding 2): such a person waits
        // for a turn of their own. A return of the conversation's own
        // consultation, told at its home, is one such item: a person writing
        // there is not left queued behind its run.
        let turn_audience = lead.map_or(Audience::Everyone, |o| o.audience.clone());
        // Nor into a turn whose answer goes elsewhere (SabioAstra r3 #1797-3).
        // A continuation starts with no originals: its destination is the one
        // of the first original offered to it (SabioAstra r4 #1797-2), fixed
        // before any acknowledgement, as its audience is.
        let first_offered = || {
            self.state
                .attempts
                .values()
                .filter(|a| a.turn == turn.id && matches!(a.via, AttemptVia::Steer))
                .filter_map(|a| self.state.originals.get(&a.original))
                .min_by(|a, b| admission(a).cmp(&admission(b)))
        };
        let mut turn_destination = lead.or_else(first_offered).map(|o| {
            let (surface, conversation) = destination(o);
            (surface, conversation.to_owned())
        });
        let heard = self.only_heard(turn);
        let mut candidates: Vec<Original> = self
            .queued_of(conv)
            .filter(|o| {
                &o.conversation == conv
                    && o.phase == Phase::Queued
                    && (first_class(o) || heard && o.heard().is_some())
                    && self.gate(o) == Gate::Goes
                    && !self.waits_for_input(o)
                    && !self.waits_on_failures(o)
                    && o.audience == turn_audience
                    && !self.answered_elsewhere(turn, o)
                    && self.left_at_revision_of(o, turn)
                    && turn_destination
                        .as_ref()
                        .is_none_or(|(surface, conversation)| {
                            destination(o) == (*surface, conversation.as_str())
                        })
                    && !self.declined(o, &turn.id)
            })
            .cloned()
            .collect();
        candidates.sort_by(|a, b| admission(a).cmp(&admission(b)));
        if turn_destination.is_none() {
            turn_destination = candidates.first().map(|o| {
                let (surface, conversation) = destination(o);
                (surface, conversation.to_owned())
            });
            candidates.retain(|o| {
                turn_destination
                    .as_ref()
                    .is_some_and(|(s, c)| destination(o) == (*s, c.as_str()))
            });
        }
        for mut o in candidates {
            // A person's message that was just offered comes before it.
            if !first_class(&o) && !self.only_heard(turn) {
                continue;
            }
            let aid = AttemptId::new(self.next_id("a"));
            self.put_attempt(Attempt {
                id: aid.clone(),
                original: o.id.clone(),
                turn: turn.id.clone(),
                via: AttemptVia::Steer,
                state: AttemptState::ExposedUnconfirmed,
                evidence: vec![Evidence {
                    at: self.now,
                    kind: EvidenceKind::Exposed,
                }],
            });
            let mut input = Self::input_for(&o, &aid);
            input.speaker = self.speaker(&o);
            if let Some(note) = self.commission_note(&o) {
                input.text.push_str(&note);
            }
            if let Some(note) = self.given_before(&o, sid, &[]) {
                input.text.push_str(&note);
            }
            if let Some(note) = self.aloud_note(conv, &turn.id, Some(&aid)) {
                input.text = format!("{note}\n\n{}", input.text);
            }
            o.attempts.push(aid);
            let oid = o.id.clone();
            self.put_original(o);
            self.set_phase(&oid, Phase::Submitting);
            self.send(
                sid,
                Request::Steer {
                    turn: turn.id.clone(),
                    input,
                },
            );
        }
    }

    /// Whether all that a turn has, and was offered, is what microphones heard.
    /// What is heard while it runs joins it: two that hear the same call, or
    /// somebody who goes on speaking, get one answer. Into any other turn it
    /// does not go: there it waits for its own.
    fn only_heard(&self, turn: &Turn) -> bool {
        let heard =
            |o: &OriginalId| (self.state.originals.get(o)).is_some_and(|o| o.heard().is_some());
        let mut offered = self.state.attempts.values().filter(|a| a.turn == turn.id);
        !turn.originals.is_empty()
            && turn.originals.iter().all(heard)
            && offered.all(|a| heard(&a.original))
    }

    /// Whether a turn gives a person's message again, only for them to resume
    /// a goal they paused.
    pub(super) fn gives_again(&self, turn: &Turn) -> bool {
        let again =
            |o: &OriginalId| (self.state.originals.get(o)).is_some_and(|o| o.again.is_some());
        turn.originals.iter().any(again)
    }

    /// What the person wrote in the conversation after the first of the
    /// messages that `batch` gives again, read already or still to come: any
    /// of it may take that message back.
    fn wrote_since(&self, batch: &[OriginalId]) -> Option<String> {
        let given: Vec<&Original> = (batch.iter())
            .filter_map(|o| {
                self.state
                    .originals
                    .get(self.state.originals.get(o)?.again.as_ref()?)
            })
            .collect();
        let first = given.iter().copied().min_by_key(|o| admission(o))?;
        let mut since: Vec<(&Original, &str)> = (self.state.originals.values())
            .filter(|o| o.conversation == first.conversation && o.again.is_none())
            .filter(|o| admission(o) > admission(first) && self.human_authority(o))
            .filter(|o| given.iter().all(|g| g.id != o.id))
            .map(|o| (o, ""))
            .collect();
        quoted(&mut since).map(|said| {
            format!(
                "\n[core: after that message they also wrote what is quoted here, oldest first. You had it already or it comes to you in its own turn: do nothing of it now. But the last word is theirs: if any of it takes back what they asked, or says otherwise of that goal, resume nothing; if it is not clear, resume nothing and ask them.]\n{said}"
            )
        })
    }

    /// What a person's message that waited is told, by whichever way it is given
    /// to this session: what came from them after it and was given before it,
    /// in the running turn too. The harness's own history shows those first, or
    /// lacks them. `with`: what the same turn gives after it; from the first
    /// of these that can be told the same, that one is.
    fn given_before(&self, o: &Original, sid: &SessionId, with: &[OriginalId]) -> Option<String> {
        if !self.takes_note(o, sid) {
            return None;
        }
        // Where nobody described the paired human, a person is one identifier.
        let context = self.config.adapter.base_context.as_ref();
        let described = context.is_some_and(|b| b.human.is_some());
        let theirs = |l: &Original| self.human_authority(l) && (described || l.author == o.author);
        let next = (with.iter())
            .filter_map(|n| self.state.originals.get(n))
            .find(|n| theirs(n) && self.takes_note(n, sid));
        let mut later: Vec<(&Original, &str)> = (self.state.originals.values())
            .filter(|l| l.conversation == o.conversation && l.audience == o.audience)
            .filter(|l| l.again.is_none() && admission(l) > admission(o) && theirs(l))
            .filter(|l| next.is_none_or(|n| admission(l) < admission(n)))
            .filter_map(|l| Some((l, self.was_given(l)?)))
            .collect();
        quoted(&mut later).map(|said| {
            format!(
                "\n[core: what is quoted here, oldest first, came from the same person after this message and was given before it. It was read then, except where it says otherwise. It is here so that you know the order, and is no new request. Where it changes what this message asks, follow what came later.]\n{said}"
            )
        })
    }

    /// Whether this message can carry that note. What they forward cannot: it
    /// is quoted data, where no word is to be followed. One that a pause cut
    /// was given before those, in the session that has it so.
    fn takes_note(&self, o: &Original, sid: &SessionId) -> bool {
        self.human_authority(o)
            && match self.gate(o) {
                Gate::Goes => true,
                Gate::Again(Some(cut)) => {
                    (self.state.turns.get(&cut)).is_some_and(|t| &t.session != sid)
                }
                _ => false,
            }
    }

    /// Whether the harness was given this message, and what is to be said of
    /// it. That it took one is no evidence that its model read it: a steer may
    /// have been taken unread (#1795), and how a turn that was cut, refused or
    /// lost stood is not known.
    fn was_given(&self, o: &Original) -> Option<&'static str> {
        let (mut given, mut read) = (false, false);
        for a in o.attempts.iter().filter_map(|a| self.state.attempts.get(a)) {
            if matches!(a.state, AttemptState::Pending | AttemptState::NotSent) {
                continue;
            }
            given = true;
            let Some(turn) = self.state.turns.get(&a.turn) else {
                continue;
            };
            let took = a.state == AttemptState::Incorporated && !turn.unread.contains(&o.id);
            let whole = match &turn.state {
                TurnState::Running => true,
                TurnState::Finished { result, .. } => {
                    matches!(result, TurnResult::Completed { .. })
                }
                _ => false,
            };
            read |= took && whole || turn.heard.iter().any(|(h, _)| h == &o.id);
        }
        match &o.phase {
            _ if !given => None,
            Phase::Queued | Phase::RetainedUnsent { .. } => Some(COMES_AGAIN),
            _ if read => Some(""),
            _ => Some(NOT_KNOWN_READ),
        }
    }

    /// Whether a running turn serves an internal item answered elsewhere
    /// than this original's place: at an internal address, as a request
    /// that never shares a turn, or at another place.
    fn answered_elsewhere(&self, turn: &Turn, o: &Original) -> bool {
        turn.originals
            .iter()
            .filter_map(|id| self.state.originals.get(id))
            .filter(|i| !first_class(i))
            .any(|i| {
                alone(i) || i.return_address.surface == Surface::Internal || place(i) != place(o)
            })
    }

    /// The emulated steer (contract 1.11): where the harness cannot take a
    /// message into a running turn but can end one at rest, a person's
    /// original that comes while a turn runs (received after it started) asks
    /// that turn, once, to end as soon as nothing it started still runs. The
    /// original stays queued and
    /// is the next turn's, led by [`DURING_TURN`]; nothing that turn started
    /// is cut, and the goal it served goes on after it as after any turn.
    /// Only a person's own message asks: a consultation's return, a request
    /// of another conversation or a module's event waits for the end, as
    /// before. A stopped or held conversation, or a turn already asked to
    /// stop, asks nothing.
    fn steer_by_rest(&mut self, conv: &ConversationId, sid: &SessionId, turn: &Turn) {
        let caps = self.link(sid).caps();
        if caps.steer
            || !caps.interrupt_at_rest
            || caps.interrupt != Some(InterruptSupport::Native)
            || turn.rest_requested.is_some()
            || turn.interrupt_requested.is_some()
        {
            return;
        }
        if self.stopped(conv) || self.held(conv, sid) {
            return;
        }
        if !self.may_rest(conv, &turn.id) {
            return;
        }
        let Some(asker) = self
            .queued_of(conv)
            .filter(|o| {
                &o.conversation == conv
                    && o.phase == Phase::Queued
                    && o.author.is_human()
                    && o.refers_to.is_none()
                    && o.consultation.is_none()
                    && !self.waits_for_input(o)
                    // Came while it ran: one queued before it started was left
                    // out of it on purpose (another audience, too many files)
                    // and waits for its own turn.
                    && o.receipts.reception > turn.started_at
            })
            .min_by(|a, b| admission(a).cmp(&admission(b)))
            .map(|o| o.id.clone())
        else {
            return;
        };
        let mut t = turn.clone();
        t.rest_requested = Some(self.now);
        self.put_turn(t);
        self.emit(EventKind::RestRequested {
            turn: turn.id.clone(),
            original: asker,
        });
        self.send(
            sid,
            Request::InterruptAtRest {
                turn: turn.id.clone(),
            },
        );
    }

    /// Whether ending this turn at rest keeps every obligation and all known
    /// work (#1791 review r2). Only a turn of persons' own messages of this
    /// conversation is ended for a correction: one that answers a
    /// consultation or a request of another conversation, integrates a
    /// consultation's return or handles a module's event owes its result
    /// elsewhere, and that result is not given up for a correction; it ends
    /// by itself and the message runs after it. And only once the harness took
    /// every prompt of the turn (accepted): a turn stopped before that ran
    /// nothing of them, and the next turn would carry the correction alone as
    /// if their work went on. Until then the request waits; the acceptance
    /// asks it again.
    fn may_rest(&self, conv: &ConversationId, turn: &TurnId) -> bool {
        let attempts = self.attempts_of(turn);
        let mut carried = attempts.iter().filter(|a| a.state != AttemptState::NotSent);
        carried.all(|a| {
            let own = self.state.originals.get(&a.original).is_some_and(|o| {
                &o.conversation == conv
                    && o.author.is_human()
                    && o.consultation.is_none()
                    && o.refers_to.is_none()
            });
            let taken = a.via != AttemptVia::Submit || a.state != AttemptState::ExposedUnconfirmed;
            own && taken
        })
    }

    /// The turns of a conversation that the core asked to end at rest and
    /// that ended with nothing cut: by themselves, or stopped at rest. Their
    /// spans: a person's message received within one came during a turn
    /// whose work went on (`DURING_TURN`).
    fn rested_spans(&self, conv: &ConversationId) -> Vec<(Timestamp, Timestamp)> {
        self.state
            .turns
            .values()
            .filter(|t| &t.conversation == conv && t.rest_requested.is_some())
            .filter(|t| t.interrupt_requested.is_none())
            .filter_map(|t| match &t.state {
                TurnState::Finished {
                    result:
                        TurnResult::Completed { .. }
                        | TurnResult::Interrupted {
                            cause: InterruptCause::Requested,
                            ..
                        },
                    at,
                } => Some((t.started_at, *at)),
                _ => None,
            })
            .collect()
    }

    /// The address a conversation's own notices and continuations go to: the
    /// surface of its latest human original, in admission order. Where nobody
    /// has written, a being that is only in the app still has the app's one
    /// place; a project's child has none, and its parent tells of it.
    #[must_use]
    pub fn home_address(&self, conv: &ConversationId) -> Option<ReturnAddress> {
        self.home_original(conv)
            .map(|o| ReturnAddress {
                message: None,
                ..o.return_address.clone()
            })
            .or_else(|| {
                let own = self.config.app_home.is_some() && !self.state.is_child(conv);
                own.then(|| self.home_place(conv)).flatten()
            })
    }

    /// Whether a turn of the conversation was admitted since then, by whatever
    /// opened it. The memory kit and the mover ask it by the same rule.
    #[must_use]
    pub fn worked_since(&self, conv: &ConversationId, since: Timestamp) -> bool {
        self.state.turns.values().any(|t| {
            t.conversation == *conv
                && t.started_at >= since
                && !matches!(t.state, TurnState::Preparing | TurnState::Withdrawn)
        })
    }

    /// Queues these notices once, whatever is asked again: the commit that has
    /// them keeps that it was done, under `key`.
    pub fn notice_once(
        &mut self,
        now: Timestamp,
        key: &str,
        notices: Vec<Delivery>,
    ) -> Result<(), CoreError> {
        self.apply_once(now, key, |core, _| {
            for d in notices {
                core.emit(EventKind::Delivery {
                    delivery: d.id.clone(),
                    state: "pending".into(),
                    by: None,
                    reason: None,
                });
                core.put_delivery(d);
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Queues a core notice at the conversation's home, or about a private
    /// item (a message, or the return of one's question) at that item's own
    /// address, not where someone wrote last. False: it has no address.
    pub(crate) fn notice_home(
        &mut self,
        conversation: &ConversationId,
        covers: Vec<OriginalId>,
        text: String,
    ) -> bool {
        if let Some(project) = self
            .project_of(conversation)
            .filter(|_| self.state.is_child(conversation))
        {
            // Nobody writes to it: what a person is told of it is told where
            // they are.
            let parent = self.address_of(conversation);
            return self.notice_home(&parent, Vec::new(), format!("[Project {project}] {text}"));
        }
        let private = covers
            .iter()
            .filter_map(|o| self.state.originals.get(o))
            .find(|o| matches!(o.audience, Audience::Human { .. }))
            .map(|o| o.return_address.clone());
        let Some(home) = private.or_else(|| self.home_address(conversation)) else {
            return false;
        };
        self.notice(Some(conversation), home, covers, text);
        true
    }

    /// Whether a session is one that a worker serves: a project's
    /// conversation with nothing to do has none.
    pub(crate) fn has_worker(&self, s: &Session) -> bool {
        let held = Some(super::handover::HANDOVER_HOLD);
        let conv = self.state.conversations.get(&s.conversation);
        s.state != SessionState::Archived
            && !conv.is_some_and(|c| self.rests(c))
            && !self.dormant(&s.conversation)
            && self.holds_owned(&s.conversation, held).is_empty()
    }

    /// Starts every worker the stored sessions need (called at open).
    pub(crate) fn start_workers(&mut self) {
        let sessions: Vec<Session> = self
            .state
            .sessions
            .values()
            // A conversation under a handover hold had its worker ended for
            // the handover (R2/R3 one writer): it comes back only when the
            // handover is aborted (release_handover).
            .filter(|s| self.has_worker(s))
            .cloned()
            .collect();
        for s in sessions {
            self.start_worker(&s.id);
        }
    }
}
