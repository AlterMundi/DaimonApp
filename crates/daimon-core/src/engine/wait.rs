//! Waits: determinism before inference. A goal whose model has
//! nothing to do until something happens waits, as a state of its own,
//! instead of being continued over and over to say that nothing changed.
//! A conversation waits too with no goal, for work it started outside
//! (a commission to a worker of its own, `engine::commission`): the same
//! record ([`Wait`]), the same conditions and the same checker, here.
//! A continuation request is not turned into a turn while the goal waits;
//! something deterministic wakes it:
//!
//! - any inbound item (a human message, a session request, a consultation's
//!   result, a message of the core): [`Core::inbound_arrived`];
//! - the end of the harness's own background work, which the harness reports
//!   ([`AdapterEvent::Background`](crate::contract::AdapterEvent)) and whose
//!   notification reopens the native turn: [`Core::on_background`];
//! - a time, a deadline, or a condition (a systemd unit, a file) that the
//!   host checks for the core without a model: [`Core::wait_tick`],
//!   [`Core::watched`].
//!
//! What woke it is stored with the goal ([`GoalWake`]), bound to the
//! revision it woke at, until a turn takes it: a turn of the core's own that
//! ends having run (not withdrawn, not refused before work, not lost in a
//! restart), or for background work the harness's own continuation. A new
//! revision (a new goal, a pause, a stop) voids it.
//!
//! A goal waits because the harness reported pending background work at a
//! continuation request, because the model said so (`goal_wait`), or because
//! continuations ran no tool and said nothing new: the core then backs off,
//! each time longer, and the loop brake stays a last resort. The absence of
//! tools alone is a weak signal (a goal may progress in words), so it never
//! slows a goal by itself. The wait is stored with the goal and survives a
//! restart; what only a gone worker could have woken is checked again on a
//! timer, and a wait for background work always has a deadline.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use super::{Core, Effect};
use crate::contract::{
    ContinuationRefusal, ControllerRefusal, ControllerReply, WaitCondition, continuation_prompt,
};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{ConsultationId, ConversationId, SessionId, Timestamp, TurnId};
use crate::model::{
    CommissionState, Consultation, ConsultationState, Goal, GoalStatus, GoalWake, Turn, TurnKind,
    TurnResult, Wait, WaitBy, WakeOn,
};

/// Why a unit of the user's manager that is waited for since then ended, where
/// whoever ended it says so.
pub type UnitEnded = Box<dyn Fn(&str, Timestamp) -> Option<String> + Send>;

/// How often a polled condition is checked when the call does not say.
const EVERY: u64 = 30_000;
/// The bounds of that interval.
const EVERY_MIN: u64 = 10_000;
const EVERY_MAX: u64 = 60 * 60 * 1000;
/// The longest wait or deadline one call may ask for.
pub(crate) const LONGEST: u64 = 7 * 24 * 60 * 60 * 1000;
/// The longest reason kept.
const REASON_MAX: usize = 300;
/// The most conditions one wait has.
pub(super) const CONDITIONS_MAX: usize = 16;
/// How long one unit check may take.
const CHECK_TIME: Duration = Duration::from_secs(10);
/// How much of a check's output is kept as evidence.
const EVIDENCE_MAX: usize = 400;

/// Whose wait it is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Waiter {
    /// The conversation's goal.
    Goal(ConversationId),
    /// The conversation itself, by the commission that records it.
    Commission(ConsultationId),
}

/// What a wait needs now ([`Core::step`]).
enum Step {
    /// Its conditions held: the evidence.
    Over(String),
    /// This condition is to be checked by the host.
    Check(usize, Watch),
    /// Nothing yet.
    Rest,
}

/// The condition checks of the waits (not stored).
#[derive(Debug, Clone, Default)]
pub(crate) struct Waits {
    /// Checks the host runs, by number: one per conversation at a time,
    /// cancelled or not, until the host reports its end.
    pub flights: BTreeMap<u64, Flight>,
    /// When each wait's condition is checked next, by its place.
    pub next: BTreeMap<(Waiter, usize), Timestamp>,
    /// The last check's number.
    pub seq: u64,
}

/// A check out on the host.
#[derive(Debug, Clone)]
pub(crate) struct Flight {
    /// The conversation it is for.
    pub conversation: ConversationId,
    /// Whose wait it checks.
    pub waiter: Waiter,
    /// Which of its conditions.
    pub condition: usize,
    /// The wait it checks (its start): a report for another is not taken.
    pub since: Timestamp,
    /// Cancelled: its report is not taken.
    pub cancelled: bool,
}

/// What the host checks for a wait ([`Effect::Watch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Watch {
    /// A systemd unit is no longer active.
    Unit {
        /// Unit name.
        unit: String,
        /// The user's manager.
        user: bool,
    },
    /// A file exists and was modified at or after `since`.
    File {
        /// Absolute path.
        path: String,
        /// When the wait began.
        since: Timestamp,
    },
}

/// How a wake goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    /// A turn follows anyway (the inbound item's own).
    Nothing,
    /// The harness's notification reopens the native turn; the core
    /// continues the goal itself only if nothing did within the grace.
    Harness,
    /// The core continues the goal now, in a turn of its own.
    Core,
}

/// What a wait waits for: one condition or several.
pub(crate) struct Conditions {
    /// The first.
    pub on: WakeOn,
    /// The others.
    pub also: Vec<WakeOn>,
    /// All of them, not any.
    pub all: bool,
}

impl From<WakeOn> for Conditions {
    fn from(on: WakeOn) -> Self {
        Self {
            on,
            also: Vec::new(),
            all: false,
        }
    }
}

impl Conditions {
    /// Whether the host checks any of them.
    pub(crate) fn polled(&self) -> bool {
        std::iter::once(&self.on)
            .chain(&self.also)
            .any(|on| matches!(on, WakeOn::Unit { .. } | WakeOn::File { .. }))
    }
}

/// A wake that still binds: the goal is active, waits no more, and the wake
/// is of its current revision.
fn binding(g: &Goal) -> Option<&GoalWake> {
    g.woken.as_ref().filter(|w| {
        g.status == GoalStatus::Active && g.waiting.is_none() && w.revision == g.revision
    })
}

/// A text reduced to its letters, lower case: what it says, without the
/// counters, times and punctuation that change from one repetition to the
/// next.
fn letters(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphabetic())
        .flat_map(char::to_lowercase)
        .collect()
}

impl Core {
    /// Parks the conversation's active goal. False when it has none.
    pub(crate) fn park(
        &mut self,
        conversation: &ConversationId,
        reason: String,
        on: impl Into<Conditions>,
        deadline: Option<Timestamp>,
        every_ms: Option<u64>,
        by: WaitBy,
    ) -> bool {
        let Some(mut g) = self
            .state
            .goals
            .get(conversation)
            .filter(|g| g.status == GoalStatus::Active)
            .cloned()
        else {
            return false;
        };
        // A wait it replaces is checked no more.
        let waiter = Waiter::Goal(conversation.clone());
        self.drop_waiter(&waiter);
        let Conditions { on, also, all } = on.into();
        let wait = Wait {
            reason,
            on,
            also,
            all,
            met: Vec::new(),
            existing: false,
            deadline,
            every_ms,
            by,
            since: self.now,
        };
        let line = wait.describe();
        g.waiting = Some(wait);
        // The goal chose to wait: the wake armed when it became eligible is
        // spent; what ends the wait wakes it.
        if g.woken.as_ref().is_some_and(|w| w.eligible) {
            g.woken = None;
        }
        self.put_goal(g);
        // Nothing continues a waiting goal: not the core's own resume either.
        self.resume.remove(conversation);
        self.emit(EventKind::ContinuationDecided {
            conversation: conversation.clone(),
            decision: line,
        });
        true
    }

    /// Ends a goal's wait, with what woke it.
    fn wake_goal(&mut self, conversation: &ConversationId, evidence: &str, then: Then) {
        let Some(mut g) = self.state.goals.get(conversation).cloned() else {
            return;
        };
        let Some(wait) = g.waiting.take() else {
            return;
        };
        self.put_goal(g);
        self.drop_waiter(&Waiter::Goal(conversation.clone()));
        self.emit(EventKind::ContinuationDecided {
            conversation: conversation.clone(),
            decision: format!("woke: {evidence}"),
        });
        match then {
            Then::Nothing => {}
            Then::Harness => {
                let due = self.now.plus(self.config.wait_background_grace_ms);
                self.oblige(conversation, evidence, &wait.reason, due, true);
            }
            Then::Core => self.oblige(conversation, evidence, &wait.reason, self.now, false),
        }
    }

    /// The conversation's goal was woken and no turn took that wake yet.
    pub(crate) fn goal_woken(&self, conversation: &ConversationId) -> bool {
        self.state
            .goals
            .get(conversation)
            .and_then(binding)
            .is_some()
    }

    /// Stores what woke the goal, at its current revision, until a turn takes
    /// it, and arms the core's own continuation for it. A wake not yet taken
    /// keeps its evidence: the new one is added to it.
    pub(crate) fn oblige(
        &mut self,
        conversation: &ConversationId,
        evidence: &str,
        reason: &str,
        due: Timestamp,
        native: bool,
    ) {
        let Some(mut g) = self
            .state
            .goals
            .get(conversation)
            .filter(|g| g.status == GoalStatus::Active)
            .cloned()
        else {
            return;
        };
        // A wake of the same revision adds its evidence; one armed only
        // because the goal became eligible is replaced by what woke it now.
        let earlier = g
            .woken
            .take()
            .filter(|w| w.revision == g.revision && !w.eligible);
        let wake = match earlier {
            Some(w) => GoalWake {
                evidence: format!("{}; then {evidence}", w.evidence),
                due: w.due.min(due),
                native: w.native && native,
                eligible: false,
                ..w
            },
            None => GoalWake {
                revision: g.revision,
                evidence: evidence.to_string(),
                reason: reason.to_string(),
                due,
                native,
                turn: None,
                eligible: false,
            },
        };
        g.woken = Some(wake);
        self.put_goal(g);
        self.arm_wake(conversation);
    }

    /// The core's own continuation is armed for a wake that binds and that no
    /// live turn carries: after a restart, after a turn that did not take it,
    /// on every harness.
    pub(crate) fn arm_wake(&mut self, conversation: &ConversationId) {
        let Some(due) = self
            .state
            .goals
            .get(conversation)
            .and_then(binding)
            .filter(|w| {
                w.turn
                    .as_ref()
                    .and_then(|t| self.state.turns.get(t))
                    .is_none_or(|t| !t.is_live())
            })
            .map(|w| w.due)
        else {
            return;
        };
        if self.resume.contains_key(conversation) {
            return;
        }
        self.arm_resume(conversation);
        if let Some(r) = self.resume.get_mut(conversation) {
            r.due = r.due.max(due);
        }
    }

    /// The prompt of the core's continuation for a wake that binds: what woke
    /// the goal, why it had waited, and the goal.
    pub(crate) fn wake_prompt(&self, conversation: &ConversationId) -> Option<String> {
        let g = self.state.goals.get(conversation)?;
        let w = binding(g).filter(|w| !w.eligible)?;
        Some(format!(
            "[core] The goal's wait is over: {}. It waited because: {}.\n\n{}\n\n\
             If you still have to wait for something, call goal_wait with what should wake \
             you instead of ending the turn to check again.",
            w.evidence,
            w.reason,
            continuation_prompt(&g.objective)
        ))
    }

    /// Whether a wake binds the conversation's goal.
    pub(crate) fn wake_binds(&self, conversation: &ConversationId) -> bool {
        self.state
            .goals
            .get(conversation)
            .and_then(binding)
            .is_some()
    }

    /// The core's continuation that carries the wake started.
    pub(crate) fn wake_carried(&mut self, conversation: &ConversationId, turn: &TurnId) {
        if let Some(mut g) = self.state.goals.get(conversation).cloned()
            && let Some(w) = g.woken.as_mut()
        {
            w.turn = Some(turn.clone());
            self.put_goal(g);
        }
    }

    /// A turn ended: the one that carried the wake took it, unless it was
    /// refused before any work (then the next one carries it).
    pub(crate) fn wake_ended(&mut self, turn: &Turn, result: &TurnResult) {
        let Some(mut g) = self.state.goals.get(&turn.conversation).cloned() else {
            return;
        };
        let Some(w) = g
            .woken
            .as_mut()
            .filter(|w| w.turn.as_ref() == Some(&turn.id))
        else {
            return;
        };
        if matches!(result, TurnResult::RefusedBeforeWork { .. }) {
            w.turn = None;
        } else {
            g.woken = None;
        }
        self.put_goal(g);
    }

    /// The harness's own continuation was granted at this revision: it takes
    /// a wake its own notification reopened the turn for.
    pub(crate) fn native_took_wake(&mut self, conversation: &ConversationId, revision: u64) {
        if let Some(mut g) = self.state.goals.get(conversation).cloned()
            && g.woken
                .as_ref()
                .is_some_and(|w| w.native && w.revision == revision)
        {
            g.woken = None;
            self.put_goal(g);
            self.resume.remove(conversation);
        }
    }

    /// A new inbound item of the conversation: a waiting goal is active
    /// again, and the item's turn comes first.
    pub(crate) fn inbound_arrived(&mut self, conversation: &ConversationId) {
        if self
            .state
            .goals
            .get(conversation)
            .is_some_and(|g| g.waiting.is_some())
        {
            self.wake_goal(conversation, "a new message arrived", Then::Nothing);
        }
    }

    /// At a continuation request that passed every other check: with the
    /// harness's background work pending the goal waits for its end, for
    /// `wait_background_max_ms` at most.
    pub(crate) fn background_check(&mut self, sid: &SessionId) -> Result<(), ContinuationRefusal> {
        let link = self.link(sid);
        let tasks = link.background.clone().unwrap_or_default();
        // Where nothing of the harness wakes it at their end, it goes on
        // beside them as before; their end is told by the core.
        if tasks.is_empty() || link.caps().background.is_some_and(|b| !b.wakes) {
            return Ok(());
        }
        let Some(conversation) = self.state.sessions.get(sid).map(|s| s.conversation.clone())
        else {
            return Ok(());
        };
        let reason = format!(
            "{} background task{} of the harness pending",
            tasks.len(),
            if tasks.len() == 1 { "" } else { "s" }
        );
        let deadline = self.now.plus(self.config.wait_background_max_ms);
        if self.park(
            &conversation,
            reason,
            WakeOn::Background { tasks },
            Some(deadline),
            None,
            WaitBy::Harness,
        ) {
            Err(ContinuationRefusal::Waiting)
        } else {
            Ok(())
        }
    }

    /// The harness reported its background work. Its end wakes a goal that
    /// waits for it: that is a new result, as late text is.
    pub(crate) fn on_background(
        &mut self,
        sid: &SessionId,
        tasks: Vec<String>,
        ids: &[String],
        ended: &[crate::contract::TaskEnded],
        told: &[String],
    ) {
        if let Some(link) = self.links.get_mut(sid) {
            link.background = Some(tasks.clone());
            link.task_ids = ids.to_vec();
            if let Some(halt) = link.halt.as_mut() {
                halt.hold(&tasks);
            }
        }
        let Some(conversation) = self.state.sessions.get(sid).map(|s| s.conversation.clone())
        else {
            return;
        };
        self.harness_tasks(&conversation, &tasks, ids, ended);
        self.tasks_told(&conversation, told);
        let Some(mut g) = self
            .state
            .goals
            .get(&conversation)
            .filter(|g| &g.session == sid)
            .cloned()
        else {
            return;
        };
        let Some(wait) = g.waiting.as_mut() else {
            return;
        };
        let WakeOn::Background { tasks: waited } = &mut wait.on else {
            return;
        };
        if tasks.is_empty() {
            self.background_ended(&conversation);
            self.wake_goal(
                &conversation,
                "the harness reports no background work left (it ended, or the process that ran it did)",
                Then::Harness,
            );
        } else if *waited != tasks {
            *waited = tasks;
            self.put_goal(g);
        }
    }

    /// A continuation that ran no tool and said nothing new (the same words
    /// as the last such one, or none): the goal waits, each time twice as
    /// long, before the core continues it again. Running no tool alone is
    /// not enough: a goal may progress in words. At the loop brake's bound
    /// the brake decides instead.
    pub(crate) fn back_off_idle(&mut self, turn: &TurnId, result: &TurnResult, ran: Option<bool>) {
        let Some(t) = self
            .state
            .turns
            .get(turn)
            .filter(|t| t.is_live() && matches!(t.kind, TurnKind::Continuation { .. }))
        else {
            return;
        };
        let conversation = t.conversation.clone();
        let TurnKind::Continuation { goal_revision } = t.kind else {
            return;
        };
        let Some(mut conv) = self.state.conversations.get(&conversation).cloned() else {
            return;
        };
        let said = match (ran, result) {
            (Some(false), TurnResult::Completed { parts, .. }) => {
                let all: Vec<&str> = parts.iter().map(|p| p.text.as_str()).collect();
                letters(&all.join(" "))
            }
            (Some(true), _) => {
                if conv.automatic.said.take().is_some() {
                    self.put_conversation(conv);
                }
                return;
            }
            _ => return,
        };
        // What it said of a goal that changed while it ran neither parks the
        // goal there is now, nor makes the first words of that one a
        // repetition (review of #1798, round 4).
        let worked_for = |g: &Goal| g.revision == goal_revision;
        if !(self.state.goals.get(&conversation)).is_some_and(worked_for) {
            return;
        }
        let before = conv.automatic.said.replace(said.clone());
        if before.as_ref() != Some(&said) {
            self.put_conversation(conv.clone());
        }
        let repeated = said.is_empty() || before.as_ref() == Some(&said);
        if self.config.wait_backoff_ms == 0 || !repeated {
            return;
        }
        let free = self.state.goals.get(&conversation).is_some_and(|g| {
            g.status == GoalStatus::Active && g.waiting.is_none() && g.braked.is_none()
        });
        if !free || self.loop_braked(&conv) {
            return;
        }
        let idle = conv.automatic.idle.max(1);
        let doublings = idle.saturating_sub(2).min(32);
        let base = self.config.wait_backoff_ms;
        let delay = base
            .saturating_mul(1u64 << doublings)
            .min(self.config.wait_backoff_max_ms.max(base));
        self.park(
            &conversation,
            format!("the last {idle} continuations ran no tool and said nothing new"),
            WakeOn::Time {
                at: self.now.plus(delay),
            },
            None,
            None,
            WaitBy::Core,
        );
    }

    /// Cancels the checks out for a conversation, whoever waits there: their
    /// reports are not taken, and the host is told to stop them.
    pub(crate) fn cancel_checks(&mut self, conversation: &ConversationId) {
        self.cancel_where(|f| &f.conversation == conversation);
    }

    /// A wait that is over, or was replaced: it is checked no more.
    pub(crate) fn drop_waiter(&mut self, waiter: &Waiter) {
        self.cancel_where(|f| &f.waiter == waiter);
        self.waits.next.retain(|(w, _), _| w != waiter);
    }

    fn cancel_where(&mut self, of: impl Fn(&Flight) -> bool) {
        let out: Vec<u64> = self
            .waits
            .flights
            .iter_mut()
            .filter(|(_, f)| !f.cancelled && of(f))
            .map(|(check, f)| {
                f.cancelled = true;
                *check
            })
            .collect();
        for check in out {
            self.effect(Effect::Unwatch { check });
        }
    }

    /// The wait of a waiter, while it waits.
    fn wait_of(&self, waiter: &Waiter) -> Option<Wait> {
        match waiter {
            Waiter::Goal(conversation) => self
                .state
                .goals
                .get(conversation)
                .filter(|g| g.status == GoalStatus::Active)?
                .waiting
                .clone(),
            Waiter::Commission(cid) => self
                .state
                .consultations
                .get(cid)
                .filter(|c| c.state == ConsultationState::Open)?
                .wait()
                .cloned(),
        }
    }

    /// A condition of a wait held: kept with it, so it is not asked again.
    pub(super) fn condition_met(&mut self, waiter: &Waiter, condition: usize, evidence: &str) {
        let note = |w: &mut Wait| w.met.push((condition, evidence.to_string()));
        match waiter {
            Waiter::Goal(conversation) => {
                if let Some(mut g) = self.state.goals.get(conversation).cloned() {
                    g.waiting.iter_mut().for_each(note);
                    self.put_goal(g);
                }
            }
            Waiter::Commission(cid) => {
                if let Some(mut c) = self.state.consultations.get(cid).cloned() {
                    c.commission
                        .iter_mut()
                        .filter_map(|m| m.wait.as_mut())
                        .for_each(note);
                    self.put_consultation(c);
                }
            }
        }
    }

    /// Whether the deadline of a wait came, without the time in a pause.
    fn wait_expired(&self, conversation: &ConversationId, wait: &Wait) -> bool {
        (wait.deadline).is_some_and(|at| self.due(conversation, wait.since, at))
    }

    /// What a wait needs now: the one reading of every wait. Whether it
    /// expired is decided once, by whoever looks at it.
    fn step(&self, conversation: &ConversationId, at: (&Waiter, bool), wait: &Wait) -> Step {
        let (now, (waiter, expired)) = (self.now, at);
        let over = |at| self.due(conversation, wait.since, at);
        if expired {
            return Step::Over(format!(
                "its deadline was reached ({} did not happen)",
                wait.awaited()
            ));
        }
        let mut held: Vec<(usize, String)> = wait.met.clone();
        for (i, on) in wait.conditions() {
            if matches!(on, WakeOn::Time { at } if over(*at)) && held.iter().all(|(n, _)| *n != i) {
                let seconds = now.0.saturating_sub(wait.since.0) / 1000;
                held.push((i, format!("its time came, after {seconds} s")));
            }
        }
        let enough = if wait.all { 1 + wait.also.len() } else { 1 };
        if held.len() >= enough {
            let each: Vec<String> = held.into_iter().map(|(_, e)| e).collect();
            return Step::Over(each.join("; then "));
        }
        for (i, on) in wait.conditions() {
            let due = |at: &Timestamp| *at <= now;
            if held.iter().any(|(n, _)| *n == i)
                || !self.waits.next.get(&(waiter.clone(), i)).is_none_or(due)
            {
                continue;
            }
            let watch = match on {
                WakeOn::Unit { unit, user } => Watch::Unit {
                    unit: unit.clone(),
                    user: *user,
                },
                WakeOn::File { path } => Watch::File {
                    path: path.clone(),
                    since: if wait.existing {
                        Timestamp(0)
                    } else {
                        wait.since
                    },
                },
                _ => continue,
            };
            return Step::Check(i, watch);
        }
        Step::Rest
    }

    /// Reads a wait and acts on it: it is over, or a check goes out.
    fn advance_wait(&mut self, conversation: &ConversationId, waiter: &Waiter, wait: &Wait) {
        let expired = self.wait_expired(conversation, wait);
        self.advance(conversation, waiter, wait, expired);
    }

    fn advance(
        &mut self,
        conversation: &ConversationId,
        waiter: &Waiter,
        wait: &Wait,
        expired: bool,
    ) {
        match self.step(conversation, (waiter, expired), wait) {
            Step::Over(evidence) => self.wait_over(waiter, &evidence, expired),
            Step::Check(condition, watch) => {
                self.poll(conversation, waiter, condition, wait.since, watch);
            }
            Step::Rest => {}
        }
    }

    fn wait_over(&mut self, waiter: &Waiter, evidence: &str, expired: bool) {
        match waiter {
            Waiter::Goal(conversation) => self.wake_goal(conversation, evidence, Then::Core),
            Waiter::Commission(cid) => {
                let held = |c: &Consultation| c.held().is_some();
                if self.state.consultations.get(cid).is_some_and(held) {
                    self.held_over(cid, expired);
                } else {
                    self.work_ended(cid, evidence);
                }
            }
        }
    }

    /// A check for the conversation is out on the host: a stop is not
    /// confirmed before it ends.
    pub(crate) fn checks_out(&self, conversation: &ConversationId) -> bool {
        self.waits
            .flights
            .values()
            .any(|f| &f.conversation == conversation)
    }

    /// The clock: checks that no longer serve a wait are cancelled, wakes of
    /// an older revision are dropped, deadlines and times wake their goals,
    /// polled conditions go to the host, a wait for background work that
    /// only a gone worker could end becomes a timed re-check, and a wake no
    /// turn took is continued.
    pub(crate) fn wait_tick(&mut self) {
        let stale: Vec<Waiter> = self
            .waits
            .flights
            .values()
            .filter(|f| !f.cancelled)
            .filter(|f| {
                let stopped = self
                    .state
                    .conversations
                    .get(&f.conversation)
                    .is_none_or(|c| c.stop.is_some() || self.paused(&c.id));
                stopped || self.wait_of(&f.waiter).is_none_or(|w| w.since != f.since)
            })
            .map(|f| f.waiter.clone())
            .collect();
        for waiter in stale {
            self.cancel_where(|f| f.waiter == waiter);
        }
        let void: Vec<Goal> = self
            .state
            .goals
            .values()
            .filter(|g| {
                g.woken
                    .as_ref()
                    .is_some_and(|w| g.status != GoalStatus::Active || w.revision != g.revision)
            })
            .cloned()
            .collect();
        for mut g in void {
            g.woken = None;
            self.put_goal(g);
        }
        let woken: Vec<ConversationId> = self
            .state
            .goals
            .values()
            .filter(|g| binding(g).is_some())
            .map(|g| g.conversation.clone())
            .collect();
        for conversation in woken {
            self.arm_wake(&conversation);
        }
        let waiting: Vec<(ConversationId, SessionId, Wait)> = self
            .state
            .goals
            .values()
            .filter(|g| g.status == GoalStatus::Active && !self.paused(&g.conversation))
            .filter_map(|g| {
                Some((
                    g.conversation.clone(),
                    g.session.clone(),
                    g.waiting.clone()?,
                ))
            })
            .collect();
        for (conversation, sid, wait) in waiting {
            // Its background work has no check: the harness reports it.
            let expired = self.wait_expired(&conversation, &wait);
            if matches!(wait.on, WakeOn::Background { .. }) && !expired {
                self.background_wait(&conversation, &sid, &wait);
                continue;
            }
            let waiter = Waiter::Goal(conversation.clone());
            self.advance(&conversation, &waiter, &wait, expired);
        }
        self.commission_waits();
    }

    /// Whom to ask why a unit of the user's manager ended, for who waited for it.
    pub fn ask_why_a_unit_ended(&mut self, why: UnitEnded) {
        self.unit_ended = Some(why);
    }

    /// The units of the user's manager that an open wait here is for.
    pub fn awaited_units(&self) -> BTreeSet<String> {
        let goals = self.state.goals.values();
        let goals = goals.filter(|g| g.status == GoalStatus::Active);
        let goals = goals.filter_map(|g| g.waiting.as_ref());
        let asked = self.state.idx.asked.iter();
        asked
            .filter_map(|id| self.state.consultations.get(id))
            .filter_map(Consultation::wait)
            .chain(goals)
            .flat_map(Wait::conditions)
            .filter_map(|(_, on)| match on {
                WakeOn::Unit { unit, user: true } => Some(unit.clone()),
                _ => None,
            })
            .collect()
    }

    /// The waits of the conversations themselves, by the same reading.
    fn commission_waits(&mut self) {
        let now = self.now;
        let open: Vec<ConsultationId> = self.state.idx.asked.iter().cloned().collect();
        for cid in open {
            let Some(c) = self.state.consultations.get(&cid).cloned() else {
                continue;
            };
            let Some(wait) = c.wait().filter(|_| self.commission_runs(&c.from)) else {
                continue;
            };
            if let WakeOn::Background { .. } = wait.on {
                self.background_commission(&c);
                continue;
            }
            // Its owner was told until when: a mark is not watched for ever.
            if wait.since.plus(LONGEST) <= now && c.stand() == CommissionState::Blocked {
                continue;
            }
            if c.held().is_some() {
                let expired = self.wait_expired(&c.from, wait);
                if !self.held_ready(&c, wait, expired) {
                    continue;
                }
                // With what its other commissions said just now.
                let waiter = Waiter::Commission(cid);
                if let Some(wait) = self.wait_of(&waiter) {
                    self.advance(&c.from, &waiter, &wait, expired);
                }
                continue;
            }
            self.advance_wait(&c.from, &Waiter::Commission(cid), wait);
        }
    }

    /// A goal that waits for the harness's background work: a worker that is
    /// gone reports nothing more.
    fn background_wait(&mut self, conversation: &ConversationId, sid: &SessionId, wait: &Wait) {
        let link = self.link(sid);
        if !link.opened {
            return;
        }
        match link.background {
            // A worker that never reported it: what ran it is gone.
            None => {
                let reason = format!(
                    "{}; it ended with the worker that ran it, so it is checked again",
                    wait.reason
                );
                let at = self.now.plus(self.config.wait_backoff_ms.max(1_000));
                // The new wait begins now: what is left of the old one.
                let Some(stood) = self.stood(conversation, wait.since) else {
                    return;
                };
                self.park(
                    conversation,
                    reason,
                    WakeOn::Time { at },
                    wait.deadline.map(|d| d.plus(stood)),
                    None,
                    WaitBy::Core,
                );
            }
            Some(tasks) if tasks.is_empty() => self.wake_goal(
                conversation,
                "the harness reports no background work left",
                Then::Harness,
            ),
            Some(_) => {}
        }
    }

    /// Hands a condition that is due to the host, when no check of the
    /// conversation is out, cancelled or not.
    fn poll(
        &mut self,
        conversation: &ConversationId,
        waiter: &Waiter,
        condition: usize,
        since: Timestamp,
        watch: Watch,
    ) {
        if self.checks_out(conversation) {
            return;
        }
        self.waits.seq += 1;
        let check = self.waits.seq;
        self.waits.flights.insert(
            check,
            Flight {
                conversation: conversation.clone(),
                waiter: waiter.clone(),
                condition,
                since,
                cancelled: false,
            },
        );
        self.effect(Effect::Watch {
            conversation: conversation.clone(),
            check,
            watch,
        });
    }

    /// The host checked a wait's condition: held, with its evidence;
    /// not held; or not checked, and why (also: cancelled, or no thread to
    /// run it). Only the check out is taken, for the wait it was made for.
    pub fn watched(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        check: u64,
        outcome: Result<Option<String>, String>,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            let ours = core
                .waits
                .flights
                .get(&check)
                .is_some_and(|f| &f.conversation == conversation);
            let Some(flight) = ours.then(|| core.waits.flights.remove(&check)).flatten() else {
                return Ok(());
            };
            let Some(wait) = core
                .wait_of(&flight.waiter)
                .filter(|w| w.since == flight.since && !flight.cancelled)
            else {
                return Ok(());
            };
            let every = match &flight.waiter {
                // Past its checks a worker is looked at seldom, not never.
                Waiter::Commission(cid)
                    if core.state.consultations.get(cid).map(Consultation::stand)
                        == Some(CommissionState::Blocked) =>
                {
                    EVERY_MAX
                }
                _ => wait.every_ms.unwrap_or(EVERY),
            };
            let next = (flight.waiter.clone(), flight.condition);
            match outcome {
                Ok(Some(mut evidence)) => {
                    let of = wait.conditions().find(|(i, _)| *i == flight.condition);
                    if let (Some((_, WakeOn::Unit { unit, user: true })), Some(why)) =
                        (of, &core.unit_ended)
                        && let Some(why) = why(unit, wait.since)
                    {
                        evidence = format!("{evidence}. {why}");
                    }
                    // A condition that holds is a new result from outside.
                    core.background_ended(conversation);
                    core.condition_met(&flight.waiter, flight.condition, &evidence);
                    if let Some(wait) = core.wait_of(&flight.waiter) {
                        core.advance_wait(conversation, &flight.waiter, &wait);
                    }
                }
                Ok(None) => {
                    core.waits.next.insert(next, now.plus(every));
                }
                Err(why) => {
                    core.waits.next.insert(next, now.plus(every));
                    core.emit(EventKind::ContinuationDecided {
                        conversation: conversation.clone(),
                        decision: format!("wait not checked: {why}"),
                    });
                }
            }
            Ok(())
        })
    }

    /// The model's `goal_wait`: parks the active goal until the condition,
    /// the deadline or any inbound item. With no active goal the conversation
    /// itself waits, by the same record.
    pub(crate) fn goal_wait(
        &mut self,
        conversation: &ConversationId,
        live: Option<&Turn>,
        reason: &str,
        on: WaitCondition,
        deadline_ms: Option<u64>,
        every_ms: Option<u64>,
    ) -> ControllerReply {
        let refused = |reason| ControllerReply::Refused { reason };
        let active = self
            .state
            .goals
            .get(conversation)
            .is_some_and(|g| g.status == GoalStatus::Active);
        if let Some(why) = self.wait_refusal(reason, &on, deadline_ms) {
            return refused(why);
        }
        let reason = reason.trim();
        let Some(on) = self.conditions(on) else {
            return refused(ControllerRefusal::InvalidArguments);
        };
        let every = every(&on, every_ms);
        let deadline = deadline_ms.map(|d| self.now.plus(d));
        if !active {
            // Any message wakes a conversation at rest: with no condition
            // and no time there is nothing to keep.
            if matches!(on.on, WakeOn::Message) && deadline.is_none() {
                return refused(ControllerRefusal::NoGoal);
            }
            let wait = self.new_wait(reason, on, deadline, every);
            let cid = self.open_wait(conversation, None, None, wait);
            self.count_work(conversation, live);
            return ControllerReply::Ok {
                goal: None,
                consultation: Some(cid),
                topic: None,
                note: Some(
                    "There is no active goal: the conversation itself waits. End your turn; the end of the wait comes back as a message of the core."
                        .into(),
                ),
            };
        }
        self.park(
            conversation,
            reason.to_string(),
            on,
            deadline,
            every,
            WaitBy::Model,
        );
        ControllerReply::Ok {
            goal: Some(super::control::goal_view(
                self.state.goals.get(conversation),
            )),
            consultation: None,
            topic: None,
            note: None,
        }
    }

    /// Why a `goal_wait` call's arguments are refused, checked before
    /// anything changes; `None` when they are acceptable.
    pub(crate) fn wait_refusal(
        &self,
        reason: &str,
        on: &WaitCondition,
        deadline_ms: Option<u64>,
    ) -> Option<ControllerRefusal> {
        let reason = reason.trim();
        let bad = reason.is_empty()
            || reason.chars().count() > REASON_MAX
            || reason.chars().any(char::is_control)
            || deadline_ms.is_some_and(|d| !(1_000..=LONGEST).contains(&d))
            || self.conditions(on.clone()).is_none();
        bad.then_some(ControllerRefusal::InvalidArguments)
    }

    /// A wait the model asked for, from now.
    pub(crate) fn new_wait(
        &self,
        reason: &str,
        on: Conditions,
        deadline: Option<Timestamp>,
        every_ms: Option<u64>,
    ) -> Wait {
        Wait {
            reason: reason.to_string(),
            on: on.on,
            also: on.also,
            all: on.all,
            met: Vec::new(),
            existing: false,
            deadline,
            every_ms,
            by: WaitBy::Model,
            since: self.now,
        }
    }

    /// A call's conditions, made absolute: one, or several of which any or
    /// all must hold; `None` when they are not acceptable.
    pub(crate) fn conditions(&self, on: WaitCondition) -> Option<Conditions> {
        let (of, all) = match on {
            WaitCondition::Any { of } => (of, false),
            WaitCondition::All { of } => (of, true),
            one => return self.wake_on(one).map(Conditions::from),
        };
        if of.is_empty() || of.len() > CONDITIONS_MAX {
            return None;
        }
        let mut each = of
            .into_iter()
            .map(|on| self.wake_on(on).filter(|on| !matches!(on, WakeOn::Message)))
            .collect::<Option<Vec<WakeOn>>>()?;
        let on = each.remove(0);
        Some(Conditions {
            on,
            all: all && !each.is_empty(),
            also: each,
        })
    }

    /// A call's condition, made absolute; `None` when it is not acceptable.
    fn wake_on(&self, on: WaitCondition) -> Option<WakeOn> {
        let plain = |s: &str| !s.is_empty() && s.len() <= 4096 && !s.contains('\0');
        Some(match on {
            WaitCondition::Message => WakeOn::Message,
            WaitCondition::Time { after_ms } if (1_000..=LONGEST).contains(&after_ms) => {
                WakeOn::Time {
                    at: self.now.plus(after_ms),
                }
            }
            WaitCondition::Unit { unit, user } if unit_name(&unit) => WakeOn::Unit { unit, user },
            WaitCondition::File { path } if plain(&path) && Path::new(&path).is_absolute() => {
                WakeOn::File { path }
            }
            _ => return None,
        })
    }
}

/// How often the conditions are checked; none of them polled: never.
pub(crate) fn every(on: &Conditions, every_ms: Option<u64>) -> Option<u64> {
    on.polled()
        .then(|| every_ms.unwrap_or(EVERY).clamp(EVERY_MIN, EVERY_MAX))
}

/// A systemd unit name: no option, no path, no space.
fn unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 256
        && !unit.starts_with('-')
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._:-\\".contains(c))
}

fn clip(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(EVIDENCE_MAX) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// Checks a condition once, on the host and off the core's thread: held,
/// with its evidence; not held; or why it could not be checked. Never a
/// model: a unit's state, a file's time. `cancel` ends it early.
pub fn look(watch: &Watch, cancel: &AtomicBool) -> Result<Option<String>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    match watch {
        Watch::Unit { unit, user } => look_unit(unit, *user, cancel),
        Watch::File { path, since } => look_file(path, *since),
    }
}

fn look_unit(unit: &str, user: bool, cancel: &AtomicBool) -> Result<Option<String>, String> {
    let mut cmd = Command::new("systemctl");
    if user {
        cmd.arg("--user");
    }
    cmd.args([
        "show",
        "--property=LoadState",
        "--property=ActiveState",
        "--property=SubState",
        "--property=Result",
        "--property=ExecMainStatus",
        "--property=ExecMainExitTimestamp",
        "--",
        unit,
    ]);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("systemctl: {e}"))?;
    // Its output is read while it runs: a full pipe never holds it.
    let mut stdout = child.stdout.take().ok_or("systemctl: no output")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.by_ref().take(64 * 1024).read_to_string(&mut text);
        text
    });
    let end = Instant::now() + CHECK_TIME;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end && !cancel.load(Ordering::Relaxed) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(if cancel.load(Ordering::Relaxed) {
                    "cancelled".into()
                } else {
                    format!(
                        "systemctl show {unit} took longer than {} s",
                        CHECK_TIME.as_secs()
                    )
                });
            }
            Err(e) => return Err(format!("systemctl: {e}")),
        }
    };
    let text = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("systemctl show {unit} failed ({status})"));
    }
    Ok(unit_held(unit, &text))
}

/// Whether `systemctl show` says the unit's work ended: it is no longer
/// active, or is kept active (`RemainAfterExit`) after its process exited.
fn unit_held(unit: &str, text: &str) -> Option<String> {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_default()
            .to_string()
    };
    let (load, active, result) = (field("LoadState"), field("ActiveState"), field("Result"));
    if load == "not-found" {
        return Some(format!(
            "unit {unit} is gone (not found: ended, or never existed)"
        ));
    }
    let exited = active == "active" && field("SubState") == "exited";
    if !exited && !matches!(active.as_str(), "inactive" | "failed") {
        return None;
    }
    // A status is one only once its process ran and exited.
    let ran = !field("ExecMainExitTimestamp").is_empty();
    let code = Some(field("ExecMainStatus"))
        .filter(|c| ran && !c.is_empty())
        .map_or_else(String::new, |c| format!(", exit code {c}"));
    let state = if exited { "exited" } else { &active };
    Some(clip(&format!(
        "unit {unit} is {state} (result {result}{code})"
    )))
}

/// The longest file read for an exit code, and how young an empty one may be
/// that its writer has not filled yet.
const CODE_BYTES: u64 = 64;
const FILLING_MS: u64 = 5_000;

fn look_file(path: &str, since: Timestamp) -> Result<Option<String>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{path}: {e}")),
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    // File times are coarser than the clock: a second's slack.
    if modified.saturating_add(1_000) < since.0 {
        return Ok(None);
    }
    // `echo $? > file` makes it first and writes it after.
    let worker = since == Timestamp(0);
    if worker && meta.len() == 0 && modified.saturating_add(FILLING_MS) > Timestamp::now().0 {
        return Ok(None);
    }
    let code = exit_code(path, &meta).map_or_else(String::new, |c| format!(", exit code {c}"));
    Ok(Some(format!(
        "file {path} is there, modified at {}{code}",
        Timestamp(modified).rfc3339()
    )))
}

/// The exit code a small regular file holds, as `echo $? > file` writes it.
fn exit_code(path: &str, meta: &std::fs::Metadata) -> Option<u8> {
    if !meta.is_file() || meta.len() > CODE_BYTES {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(CODE_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    text.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::{Watch, letters, look, unit_held, unit_name};
    use crate::ids::Timestamp;

    #[test]
    fn unit_names_carry_no_option_or_path() {
        assert!(unit_name("daimon-ci-wait@1.service"));
        assert!(unit_name("run-u42.scope"));
        assert!(!unit_name("--all"));
        assert!(!unit_name("a b"));
        assert!(!unit_name("../x"));
        assert!(!unit_name(""));
    }

    #[test]
    fn a_unit_holds_once_it_is_no_longer_active() {
        let show =
            |active: &str| format!("LoadState=loaded\nActiveState={active}\nResult=success\n");
        assert_eq!(unit_held("u", &show("active")), None);
        assert_eq!(unit_held("u", &show("activating")), None);
        assert_eq!(
            unit_held("u", &show("inactive")),
            Some("unit u is inactive (result success)".into())
        );
        assert!(unit_held("u", "LoadState=not-found\n").is_some());
    }

    #[test]
    fn a_units_exit_code_is_told_and_one_kept_after_its_exit_ended() {
        let show = |active: &str, sub: &str| {
            format!(
                "LoadState=loaded\nActiveState={active}\nSubState={sub}\nResult=exit-code\nExecMainStatus=3\nExecMainExitTimestamp=Tue 2026-12-22\n"
            )
        };
        assert_eq!(
            unit_held("u", &show("failed", "failed")),
            Some("unit u is failed (result exit-code, exit code 3)".into())
        );
        assert_eq!(
            unit_held("u", &show("active", "exited")),
            Some("unit u is exited (result exit-code, exit code 3)".into())
        );
        assert_eq!(unit_held("u", &show("active", "running")), None);
    }

    #[test]
    fn a_file_that_marks_an_end_gives_its_exit_code() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("exit").display().to_string();
        let go = AtomicBool::new(false);
        let watch = Watch::File {
            path: path.clone(),
            since: Timestamp(0),
        };
        // Made and not written yet: not the end.
        std::fs::write(&path, "")?;
        assert_eq!(look(&watch, &go), Ok(None));
        std::fs::write(&path, "7\n")?;
        let held = look(&watch, &go).ok().flatten().unwrap_or_default();
        assert!(held.ends_with(", exit code 7"), "{held}");
        std::fs::write(&path, "all good\n")?;
        let held = look(&watch, &go).ok().flatten().unwrap_or_default();
        assert!(
            held.contains("is there") && !held.contains("exit code"),
            "{held}"
        );
        Ok(())
    }

    #[test]
    fn a_file_wakes_once_it_is_there_after_the_wait_began() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("done").display().to_string();
        let since = Timestamp::now();
        let go = AtomicBool::new(false);
        let watch = Watch::File {
            path: path.clone(),
            since,
        };
        assert_eq!(look(&watch, &go), Ok(None));
        std::fs::write(&path, "x")?;
        assert!(matches!(look(&watch, &go), Ok(Some(_))));
        // One that was there long before the wait did not change.
        let later = Watch::File {
            path,
            since: since.plus(60_000),
        };
        assert_eq!(look(&later, &go), Ok(None));
        // A cancelled check reports nothing held.
        assert_eq!(
            look(&watch, &AtomicBool::new(true)),
            Err("cancelled".into())
        );
        Ok(())
    }

    #[test]
    fn what_a_text_says_is_its_letters() {
        assert_eq!(
            letters("Sin novedades (10:01)."),
            letters("sin novedades 10:02")
        );
        assert_ne!(letters("Section 1 drafted"), letters("Section 2 reviewed"));
        assert_eq!(letters("…"), "");
    }
}
