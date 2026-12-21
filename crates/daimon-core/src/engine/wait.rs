//! Waiting goals: determinism before inference. A goal whose model has
//! nothing to do until something happens waits, as a state of its own,
//! instead of being continued over and over to say that nothing changed.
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

use std::collections::BTreeMap;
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
use crate::ids::{ConversationId, SessionId, Timestamp, TurnId};
use crate::model::{
    Goal, GoalStatus, GoalWait, GoalWake, Turn, TurnKind, TurnResult, WaitBy, WakeOn,
};

/// How often a polled condition is checked when the call does not say.
const EVERY: u64 = 30_000;
/// The bounds of that interval.
const EVERY_MIN: u64 = 10_000;
const EVERY_MAX: u64 = 60 * 60 * 1000;
/// The longest wait or deadline one call may ask for.
const LONGEST: u64 = 7 * 24 * 60 * 60 * 1000;
/// The longest reason kept.
const REASON_MAX: usize = 300;
/// How long one unit check may take.
const CHECK_TIME: Duration = Duration::from_secs(10);
/// How much of a check's output is kept as evidence.
const EVIDENCE_MAX: usize = 400;

/// The condition checks of waiting goals (not stored).
#[derive(Debug, Clone, Default)]
pub(crate) struct Waits {
    /// Checks the host runs, by number: one per conversation at a time,
    /// cancelled or not, until the host reports its end.
    pub flights: BTreeMap<u64, Flight>,
    /// When each conversation's condition is checked next.
    pub next: BTreeMap<ConversationId, Timestamp>,
    /// The last check's number.
    pub seq: u64,
}

/// A check out on the host.
#[derive(Debug, Clone)]
pub(crate) struct Flight {
    /// Whose goal it checks.
    pub conversation: ConversationId,
    /// The wait it checks (its start): a report for another is not taken.
    pub since: Timestamp,
    /// Cancelled: its report is not taken.
    pub cancelled: bool,
}

/// What the host checks for a waiting goal ([`Effect::Watch`]).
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
        on: WakeOn,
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
        self.cancel_checks(conversation);
        let wait = GoalWait {
            reason,
            on,
            deadline,
            every_ms,
            by,
            since: self.now,
        };
        let line = wait.describe();
        g.waiting = Some(wait);
        self.put_goal(g);
        // Nothing continues a waiting goal: not the core's own resume either.
        self.resume.remove(conversation);
        self.waits.next.remove(conversation);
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
        self.cancel_checks(conversation);
        self.waits.next.remove(conversation);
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
        let earlier = g.woken.take().filter(|w| w.revision == g.revision);
        let wake = match earlier {
            Some(w) => GoalWake {
                evidence: format!("{}; then {evidence}", w.evidence),
                due: w.due.min(due),
                native: w.native && native,
                ..w
            },
            None => GoalWake {
                revision: g.revision,
                evidence: evidence.to_string(),
                reason: reason.to_string(),
                due,
                native,
                turn: None,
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
        let w = binding(g)?;
        Some(format!(
            "[core] The goal's wait is over: {}. It waited because: {}.\n\n{}\n\n\
             If you still have to wait for something, call goal_wait with what should wake \
             you instead of ending the turn to check again.",
            w.evidence,
            w.reason,
            continuation_prompt(&g.objective)
        ))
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

    /// What of the harness's own background work may still run or report on
    /// this session's worker, in words for a person: tasks it reported and
    /// that did not end, a goal that waits for them, or, once they ended, the
    /// notification of their result that the harness has yet to bring back to
    /// the native turn (its grace). Ending the worker now would cut it or lose
    /// what it found (#1846), so neither a restart at rest nor a renewal
    /// replaces the worker meanwhile, as a harness's own switch waits (#1801).
    pub(crate) fn background_due(&self, sid: &SessionId) -> Option<String> {
        let tasks = self.links.get(sid).and_then(|l| l.background.as_ref());
        if let Some(tasks) = tasks.filter(|t| !t.is_empty()) {
            return Some(format!(
                "background work of the harness runs ({})",
                tasks.join(", ")
            ));
        }
        if self.links.get(sid).is_some_and(|l| l.outside) {
            return Some(
                "the harness is bringing back the result of its background work (its native turn runs)"
                    .into(),
            );
        }
        // A turn started since takes the report: until it ends it runs, which
        // holds a restart anyway. "Since" is event order: the turn live when
        // the grace began is not one (#1846 r5).
        let link = self.links.get(sid);
        let before = link.and_then(|l| l.report_before.as_ref());
        let taken = self.live_turn(sid).is_some_and(|t| Some(&t.id) != before);
        if link
            .and_then(|l| l.report_due)
            .is_some_and(|(_, until)| self.now < until && !taken)
        {
            return Some(
                "the harness has yet to bring back the result of its background work".into(),
            );
        }
        let conversation = &self.state.sessions.get(sid)?.conversation;
        let g = self
            .state
            .goals
            .get(conversation)
            .filter(|g| &g.session == sid && g.status == GoalStatus::Active)?;
        if g.waiting
            .as_ref()
            .is_some_and(|w| matches!(w.on, WakeOn::Background { .. }))
        {
            return Some("its goal waits for background work of the harness".into());
        }
        if binding(g).is_some_and(|w| w.native && w.turn.is_none() && self.now < w.due) {
            return Some(
                "the harness has yet to bring back the result of its background work".into(),
            );
        }
        None
    }

    /// At a continuation request that passed every other check: with the
    /// harness's background work pending the goal waits for its end, for
    /// `wait_background_max_ms` at most.
    pub(crate) fn background_check(&mut self, sid: &SessionId) -> Result<(), ContinuationRefusal> {
        let tasks = self.link(sid).background.unwrap_or_default();
        if tasks.is_empty() {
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
    pub(crate) fn on_background(&mut self, sid: &SessionId, tasks: Vec<String>, outside: bool) {
        let grace = self.now.plus(
            self.config
                .background_report_ms
                .min(self.config.wait_background_grace_ms),
        );
        let live = self.live_turn(sid).map(|t| t.id);
        if let Some(link) = self.links.get_mut(sid) {
            let ran = link.background.as_ref().is_some_and(|t| !t.is_empty());
            if !tasks.is_empty() || outside {
                // Still running, or being brought back: `outside` says so,
                // and its end (the native result) is the explicit completion.
                link.report_due = None;
            } else if ran && !link.outside {
                // Ended, and the harness has not begun to bring it back.
                link.report_due = Some((self.now, grace));
                link.report_before = live;
            }
            link.outside = outside;
            link.background = Some(tasks.clone());
        }
        // Native work reported after a Stop was confirmed: its worker is
        // ended (#1846 r4). Before confirmation the Stop waits for it.
        if outside || !tasks.is_empty() {
            self.stop_native_work(sid);
        }
        let Some(conversation) = self.state.sessions.get(sid).map(|s| s.conversation.clone())
        else {
            return;
        };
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
        let before = conv.automatic.said.replace(said.clone());
        if before.as_ref() != Some(&said) {
            self.put_conversation(conv.clone());
        }
        let repeated = said.is_empty() || before.as_ref() == Some(&said);
        if self.config.wait_backoff_ms == 0 || !repeated {
            return;
        }
        // Only the goal this continuation worked for backs off: one that
        // replaced it while it ran is not parked for it (review of #1798,
        // round 4).
        let free = self.state.goals.get(&conversation).is_some_and(|g| {
            g.status == GoalStatus::Active
                && g.waiting.is_none()
                && g.braked.is_none()
                && g.revision == goal_revision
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

    /// Cancels the checks out for a conversation: their reports are not
    /// taken, and the host is told to stop them.
    pub(crate) fn cancel_checks(&mut self, conversation: &ConversationId) {
        let out: Vec<u64> = self
            .waits
            .flights
            .iter_mut()
            .filter(|(_, f)| &f.conversation == conversation && !f.cancelled)
            .map(|(check, f)| {
                f.cancelled = true;
                *check
            })
            .collect();
        for check in out {
            self.effect(Effect::Unwatch { check });
        }
    }

    /// A check of the conversation's goal is out on the host: a stop is not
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
        let now = self.now;
        let stale: Vec<ConversationId> = self
            .waits
            .flights
            .values()
            .filter(|f| !f.cancelled)
            .filter(|f| {
                let stopped = self
                    .state
                    .conversations
                    .get(&f.conversation)
                    .is_none_or(|c| c.stop.is_some());
                let serves = self.state.goals.get(&f.conversation).is_some_and(|g| {
                    g.status == GoalStatus::Active
                        && g.waiting.as_ref().is_some_and(|w| w.since == f.since)
                });
                stopped || !serves
            })
            .map(|f| f.conversation.clone())
            .collect();
        for conversation in stale {
            self.cancel_checks(&conversation);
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
        let waiting: Vec<(ConversationId, SessionId, GoalWait)> = self
            .state
            .goals
            .values()
            .filter(|g| g.status == GoalStatus::Active)
            .filter_map(|g| {
                Some((
                    g.conversation.clone(),
                    g.session.clone(),
                    g.waiting.clone()?,
                ))
            })
            .collect();
        for (conversation, sid, wait) in waiting {
            if wait.deadline.is_some_and(|d| d <= now) {
                let evidence = format!(
                    "its deadline was reached ({} did not happen)",
                    wait.on.describe()
                );
                self.wake_goal(&conversation, &evidence, Then::Core);
                continue;
            }
            match &wait.on {
                WakeOn::Message => {}
                WakeOn::Time { at } => {
                    if *at <= now {
                        let waited = now.0.saturating_sub(wait.since.0) / 1000;
                        let evidence = format!("its time came, after {waited} s");
                        self.wake_goal(&conversation, &evidence, Then::Core);
                    }
                }
                WakeOn::Background { .. } => {
                    let link = self.link(&sid);
                    if !link.opened {
                        continue;
                    }
                    match link.background {
                        // A worker that never reported it: what ran it is gone.
                        None => {
                            let reason = format!(
                                "{}; it ended with the worker that ran it, so it is checked again",
                                wait.reason
                            );
                            let at = now.plus(self.config.wait_backoff_ms.max(1_000));
                            self.park(
                                &conversation,
                                reason,
                                WakeOn::Time { at },
                                wait.deadline,
                                None,
                                WaitBy::Core,
                            );
                        }
                        Some(tasks) if tasks.is_empty() => self.wake_goal(
                            &conversation,
                            "the harness reports no background work left",
                            Then::Harness,
                        ),
                        Some(_) => {}
                    }
                }
                WakeOn::Unit { unit, user } => {
                    let watch = Watch::Unit {
                        unit: unit.clone(),
                        user: *user,
                    };
                    self.poll(&conversation, wait.since, watch);
                }
                WakeOn::File { path } => {
                    let watch = Watch::File {
                        path: path.clone(),
                        since: wait.since,
                    };
                    self.poll(&conversation, wait.since, watch);
                }
            }
        }
    }

    /// Hands a polled condition to the host when it is due and no check of
    /// the conversation is out, cancelled or not.
    fn poll(&mut self, conversation: &ConversationId, since: Timestamp, watch: Watch) {
        let now = self.now;
        if self.checks_out(conversation)
            || self.waits.next.get(conversation).is_some_and(|n| *n > now)
        {
            return;
        }
        self.waits.seq += 1;
        let check = self.waits.seq;
        self.waits.flights.insert(
            check,
            Flight {
                conversation: conversation.clone(),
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

    /// The host checked a waiting goal's condition: held, with its evidence;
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
                .state
                .goals
                .get(conversation)
                .filter(|g| g.status == GoalStatus::Active)
                .and_then(|g| g.waiting.clone())
                .filter(|w| w.since == flight.since && !flight.cancelled)
            else {
                return Ok(());
            };
            let every = wait.every_ms.unwrap_or(EVERY);
            match outcome {
                Ok(Some(evidence)) => {
                    // A condition that holds is a new result from outside.
                    core.background_ended(conversation);
                    core.wake_goal(conversation, &evidence, Then::Core);
                }
                Ok(None) => {
                    core.waits
                        .next
                        .insert(conversation.clone(), now.plus(every));
                }
                Err(why) => {
                    core.waits
                        .next
                        .insert(conversation.clone(), now.plus(every));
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
    /// the deadline or any inbound item.
    pub(crate) fn goal_wait(
        &mut self,
        conversation: &ConversationId,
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
        if !active {
            return refused(ControllerRefusal::NoGoal);
        }
        let reason = reason.trim();
        if reason.is_empty()
            || reason.chars().count() > REASON_MAX
            || reason.chars().any(char::is_control)
        {
            return refused(ControllerRefusal::InvalidArguments);
        }
        if deadline_ms.is_some_and(|d| !(1_000..=LONGEST).contains(&d)) {
            return refused(ControllerRefusal::InvalidArguments);
        }
        let Some(on) = self.wake_on(on) else {
            return refused(ControllerRefusal::InvalidArguments);
        };
        let polled = matches!(on, WakeOn::Unit { .. } | WakeOn::File { .. });
        let every = polled.then(|| every_ms.unwrap_or(EVERY).clamp(EVERY_MIN, EVERY_MAX));
        let deadline = deadline_ms.map(|d| self.now.plus(d));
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
        }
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
        "--property=Result",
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

/// Whether `systemctl show` says the unit is no longer active.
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
    matches!(active.as_str(), "inactive" | "failed")
        .then(|| clip(&format!("unit {unit} is {active} (result {result})")))
}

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
    if modified.saturating_add(1_000) >= since.0 {
        Ok(Some(format!(
            "file {path} is there, modified at {}",
            Timestamp(modified).rfc3339()
        )))
    } else {
        Ok(None)
    }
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
