//! The loop brake (#1636): no conversation runs on by itself without end,
//! whatever its harness. The core counts, per conversation, only the turns
//! nobody outside asked for; a long time is never held against it, so a wait
//! is never cut. A continuation that ran no tool is idle, and a few in a row
//! pause the conversation; so do many in a row that each took only seconds,
//! whatever they ran. One that works meets only a backstop, far away for a
//! goal a human set. The pause has its reason stored and shown, and nothing
//! queued is dropped.
//!
//! A conversation whose automatic turns fail in a row is held too (#1833),
//! or each would spend on the same failure. Then what
//! comes by itself waits (its goal, a module's rounds and events, returns, the
//! requests of other entries), and a person's message or a completed turn lets
//! it go on. So that a failure that ended by itself needs no person, one thing
//! that waits is tried now and then (`CoreConfig::failure_trials_ms`): if it
//! completes, the rest goes on. A trial passes no other brake, Stop, hold or
//! pause. The two holds are apart: neither hides the other, nor is lifted with
//! it, save by a person, who lifts both. The quota is no such failure: its own
//! wait ends with its reset, and a trial that meets it waits for that.

use super::Core;
use crate::events::EventKind;
use crate::ids::{ConversationId, OriginalId, TurnId};
use crate::model::{
    Author, Automatic, Brake, Conversation, Failures, GoalStatus, InterruptReason, LoopPause,
    Original, RefusalReason, TimeOver, Turn, TurnKind, TurnResult, short_time,
};

/// The return of a consultation, in the consulting conversation's queue.
pub(crate) fn is_return(o: &Original) -> bool {
    o.consultation.is_some() && o.obligation.is_none()
}

/// An original that waits while the brake holds its conversation: only
/// something from outside goes on.
pub(crate) fn waits_on_brake(o: &Original) -> bool {
    is_return(o) || matches!(o.author, Author::Session { .. })
}

/// Failed turns in a row that pause a conversation (the alerts client opens
/// its incident at the same number).
const FAILED_LIMIT: u32 = 3;

/// Whether a turn that ended so failed. None: neither a failure nor a success
/// (a stop, a hold, the quota, a busy harness). One the core cut because it
/// showed no sign of work failed; one cut at the limit of a whole turn worked.
fn failed(turn: &Turn, result: &TurnResult) -> Option<bool> {
    match result {
        TurnResult::Completed { .. } => Some(false),
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Quota | RefusalReason::Busy,
            ..
        } => None,
        TurnResult::RefusedBeforeWork { .. } | TurnResult::Uncertain => Some(true),
        TurnResult::Interrupted { .. } => {
            let deadline = matches!(
                turn.interrupt_requested,
                Some((_, InterruptReason::Deadline))
            );
            (deadline && turn.clock.over == Some(TimeOver::Silence)).then_some(true)
        }
    }
}

impl Core {
    /// Something from outside arrived: a human, a module's event, a writer
    /// in the native session. The count starts again and a pause is lifted.
    /// A message from another conversation, of either engine, is not outside
    /// evidence.
    pub(crate) fn outside_input(&mut self, conversation: &ConversationId, author: &Author) {
        if matches!(
            author,
            Author::Conversation { .. } | Author::Session { .. } | Author::Core
        ) {
            return;
        }
        let person = matches!(author, Author::Human { .. } | Author::ExternalWriter { .. });
        let automatic = if person {
            Automatic::default()
        } else {
            self.with_failures(conversation, Automatic::default())
        };
        self.set_automatic(conversation, automatic);
    }

    /// A count that starts again and keeps what the failed turns left.
    fn with_failures(&self, conversation: &ConversationId, automatic: Automatic) -> Automatic {
        let Some(c) = self.state.conversations.get(conversation) else {
            return automatic;
        };
        Automatic {
            failures: c.automatic.failures.clone(),
            failing: c.automatic.failing.clone(),
            ..automatic
        }
    }

    /// Whether the hold for failed turns keeps this original in the queue:
    /// what the loop brake keeps, and a module's rounds and events, which
    /// that lets through. A question of a conversation of this same core is
    /// served, as there.
    pub(crate) fn waits_on_failures(&self, o: &Original) -> bool {
        (waits_on_brake(o) || matches!(o.author, Author::Module { .. }))
            && (self.state.conversations.get(&o.conversation))
                .is_some_and(|c| c.automatic.failing.is_some())
    }

    /// A turn ended: the hold for failed turns begins with the last of a
    /// streak and ends with a success. A turn that carried a person's message
    /// begins the streak anew, however it ends: they see it, and may try
    /// again.
    pub(crate) fn count_failure(&mut self, turn: &Turn, result: &TurnResult) {
        let person = (turn.originals.iter())
            .filter_map(|o| self.state.originals.get(o))
            .any(|o| matches!(o.author, Author::Human { .. }));
        let Some(mut c) = self.state.conversations.get(&turn.conversation).cloned() else {
            return;
        };
        let was = c.automatic.clone();
        let outcome = failed(turn, result);
        match outcome {
            Some(false) => {
                c.automatic.failures = Failures::default();
                c.automatic.failing = None;
            }
            _ if person => c.automatic.failures.count = 0,
            Some(true) => c.automatic.failures.count += 1,
            None => {}
        }
        let begins = c.automatic.failures.count >= FAILED_LIMIT && c.automatic.failing.is_none();
        let reason = format!("{FAILED_LIMIT} automatic turns in a row failed");
        if begins {
            c.automatic.failing = Some(LoopPause {
                reason: reason.clone(),
                at: self.now,
                stalled: false,
            });
        }
        // The next trial comes later after each failure. A turn that says
        // nothing (the quota, a busy harness, a stop) leaves the wait as it
        // was, and one it took begins again.
        let waits = &mut c.automatic.failures;
        if c.automatic.failing.is_some() && (outcome.is_some() || waits.retry_at.is_none()) {
            let reset = match result {
                TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Quota,
                    reset,
                } => reset.filter(|at| *at > self.now),
                _ => None,
            };
            let trials = &self.config.failure_trials_ms;
            let step = waits.count.saturating_sub(FAILED_LIMIT) as usize;
            let wait = trials.get(step).or(trials.last());
            waits.retry_at = reset.or(wait.map(|ms| self.now.plus(*ms)));
        }
        let (retry_at, untold) = (c.automatic.failures.retry_at, c.untold_pause.clone());
        let lifted = was.failing.is_some() && c.automatic.failing.is_none();
        if lifted && untold.as_deref() == Some(reason.as_str()) {
            c.untold_pause = None;
        }
        if c.automatic != was {
            self.put_conversation(c);
        }
        if begins {
            let or = retry_at.map_or(String::new(), |at| {
                format!(
                    " By itself, it tries one thing that waits at {}.",
                    short_time(at)
                )
            });
            self.tell_pause(&turn.conversation, &reason, &or);
        }
        if lifted {
            // No stop hook is left to ask for the goal's next step.
            self.arm_resume(&turn.conversation);
            if untold.is_none() {
                self.notice_home(
                    &turn.conversation,
                    Vec::new(),
                    "Going on again: a turn completed, and what waited goes on.".into(),
                );
            }
        }
    }

    /// Whether a conversation held for its failed turns tries one thing now.
    pub(crate) fn trial_due(&self, c: &Conversation) -> bool {
        let at = c.automatic.failures.retry_at;
        c.automatic.failing.is_some() && at.is_some_and(|at| at <= self.now)
    }

    /// A turn starts: if a trial was due, it is this one, and no other is
    /// until it ends.
    pub(crate) fn trial_starts(&mut self, conversation: &ConversationId) {
        if let Some(mut c) = self.state.conversations.get(conversation).cloned()
            && self.trial_due(&c)
        {
            c.automatic.failures.retry_at = None;
            self.put_conversation(c);
        }
    }

    /// A consultation returned. A new answer is a new result, so
    /// continuations count again from zero; one that repeats the previous
    /// return is not. The rounds of consultations stay counted: only
    /// something from outside ends a chain that feeds itself.
    pub(crate) fn returned(&mut self, conversation: &ConversationId, id: &OriginalId) {
        let Some(new) = self.state.originals.get(id) else {
            return;
        };
        let repeated = self
            .state
            .originals
            .values()
            .filter(|o| &o.conversation == conversation && is_return(o) && &o.id != id)
            // A check of a commission is no answer.
            .filter(|o| o.author != Author::Core)
            .max_by(|a, b| super::queue::admission(a).cmp(&super::queue::admission(b)))
            .is_some_and(|previous| previous.text == new.text);
        let Some(conv) = self.state.conversations.get(conversation) else {
            return;
        };
        if repeated || self.chain_spent(conv) {
            return;
        }
        let consult_rounds = conv.automatic.consult_rounds;
        let automatic = Automatic {
            consult_rounds,
            ..Automatic::default()
        };
        let automatic = self.with_failures(conversation, automatic);
        self.set_automatic(conversation, automatic);
    }

    /// Writes a count with no pause, and lifts the goal's brake with it.
    fn set_automatic(&mut self, conversation: &ConversationId, automatic: Automatic) {
        if let Some(mut c) = self.state.conversations.get(conversation).cloned()
            && c.automatic != automatic
        {
            c.automatic = automatic;
            self.put_conversation(c);
        }
        if let Some(mut g) = self.state.goals.get(conversation).cloned()
            && g.braked.take().is_some()
        {
            self.put_goal(g);
        }
    }

    /// Counts a continuation the core allowed. The goal's author decides its
    /// backstop: a goal the session set itself is not a human's order.
    pub(crate) fn count_continuation(&mut self, conversation: &ConversationId, turn: &TurnId) {
        let human = self
            .state
            .goals
            .get(conversation)
            .is_some_and(|g| g.updated_by.is_human());
        if let Some(mut c) = self.state.conversations.get(conversation).cloned() {
            c.automatic.quick = if self.is_quick(&c) {
                c.automatic.quick + 1
            } else {
                0
            };
            c.automatic.continuations += 1;
            c.automatic.own_goal += u32::from(!human);
            c.automatic.turn = Some(turn.clone());
            self.put_conversation(c);
        }
        self.trial_starts(conversation);
    }

    /// Counts a continuation that completed without running a tool; one that
    /// ran a tool ends the idle streak. An adapter that does not say is
    /// unknown, and changes nothing; neither does a continuation that began
    /// before the count last started again (a correction reached it).
    pub(crate) fn count_idle(&mut self, turn: &TurnId, result: &TurnResult, ran: Option<bool>) {
        let Some(turn) = self
            .state
            .turns
            .get(turn)
            .filter(|t| t.is_live() && matches!(t.kind, TurnKind::Continuation { .. }))
        else {
            return;
        };
        let Some(mut c) = self.state.conversations.get(&turn.conversation).cloned() else {
            return;
        };
        if c.automatic.turn.as_ref() != Some(&turn.id) {
            return;
        }
        match (ran, result) {
            (Some(true), _) => c.automatic.idle = 0,
            (Some(false), TurnResult::Completed { .. }) => c.automatic.idle += 1,
            _ => return,
        }
        self.put_conversation(c);
    }

    /// How many consultations led to one opened now (#1679): one more than
    /// led to the question the turn serves; as many as led to the one whose
    /// return it takes, which is the same step asked again. A request of
    /// another engine's conversation is a step (#1694).
    pub(crate) fn consult_depth(&self, live: Option<&Turn>) -> u32 {
        live.into_iter()
            .flat_map(|turn| &turn.originals)
            .filter_map(|o| self.state.originals.get(o))
            .filter_map(|o| {
                // The sender's depth comes with its request (#1783 review).
                if let Author::Session { depth, .. } = &o.author {
                    return Some(depth + 1);
                }
                let led = self.state.consultations.get(o.consultation.as_ref()?)?;
                Some(led.depth + u32::from(!is_return(o)))
            })
            .max()
            .unwrap_or(0)
    }

    /// Counts a round of consultations: the first one opened while a turn
    /// runs that is itself a continuation or the answer to a return, and
    /// each one opened while none runs.
    pub(crate) fn count_consult_round(
        &mut self,
        conversation: &ConversationId,
        live: Option<&Turn>,
    ) {
        let counts = live.is_none_or(|turn| {
            turn.consultations.is_empty()
                && (matches!(turn.kind, TurnKind::Continuation { .. })
                    || turn
                        .originals
                        .iter()
                        .filter_map(|o| self.state.originals.get(o))
                        .any(is_return))
        });
        if !counts {
            return;
        }
        if let Some(mut c) = self.state.conversations.get(conversation).cloned() {
            c.automatic.consult_rounds += 1;
            self.put_conversation(c);
        }
    }

    /// The native session wrote outside any turn: work it had left in the
    /// background ended and woke it. That is a new result, so the turns that
    /// did nothing until then are forgotten, and a pause they caused is
    /// lifted. The backstops stay counted, or it could feed itself for ever.
    pub(crate) fn background_ended(&mut self, conversation: &ConversationId) {
        let Some(conv) = self.state.conversations.get(conversation) else {
            return;
        };
        let automatic = conv.automatic.clone();
        if automatic.paused.as_ref().is_none_or(|p| p.stalled) {
            self.set_automatic(
                conversation,
                Automatic {
                    idle: 0,
                    quick: 0,
                    paused: None,
                    ..automatic
                },
            );
        }
    }

    /// Counts a text written outside any turn. Past the bound the
    /// conversation pauses, and its later ones wait for the next message.
    pub(crate) fn count_late_text(&mut self, conversation: &ConversationId) {
        self.background_ended(conversation);
        self.pause_spent(conversation);
        if let Some(mut c) = self.state.conversations.get(conversation).cloned() {
            c.automatic.late_texts += 1;
            self.put_conversation(c);
        }
    }

    /// The conversation consulted on its own up to the bound: its returns
    /// wait in the queue.
    pub(crate) fn chain_spent(&self, conv: &Conversation) -> bool {
        conv.automatic.consult_rounds >= self.config.automatic_limit
    }

    /// The last continuation was granted a moment ago: it did not wait, and
    /// nothing waited after it.
    fn is_quick(&self, conv: &Conversation) -> bool {
        let last = conv.automatic.turn.as_ref();
        last.and_then(|turn| self.state.turns.get(turn))
            .is_some_and(|turn| self.now.0.saturating_sub(turn.started_at.0) < self.config.quick_ms)
    }

    /// Its last turns did nothing, as the reason of its pause.
    fn stalled(&self, conv: &Conversation) -> Option<String> {
        let (a, config) = (&conv.automatic, &self.config);
        if a.idle >= config.idle_limit {
            return Some(format!(
                "{} continuations in a row ran no tool",
                config.idle_limit
            ));
        }
        if a.quick >= config.quick_limit && self.is_quick(conv) {
            return Some(format!(
                "{} automatic turns in a row, each less than {} seconds after the one before",
                config.quick_limit,
                config.quick_ms / 1000
            ));
        }
        None
    }

    /// The backstop the conversation reached, as the reason of its pause.
    fn spent(&self, conv: &Conversation) -> Option<String> {
        let (a, config) = (&conv.automatic, &self.config);
        let limit = if a.own_goal >= config.automatic_limit
            || a.late_texts >= config.automatic_limit
            || self.chain_spent(conv)
        {
            config.automatic_limit
        } else if a.continuations >= config.human_goal_limit {
            config.human_goal_limit
        } else {
            return None;
        };
        Some(format!(
            "{limit} automatic turns with no human message and no new external result"
        ))
    }

    /// No further continuation until something new arrives.
    pub(crate) fn loop_braked(&self, conv: &Conversation) -> bool {
        conv.automatic.failing.is_some() && !self.trial_due(conv)
            || conv.automatic.paused.is_some()
            || self.stalled(conv).is_some()
            || self.spent(conv).is_some()
    }

    /// Whether the loop brake holds the conversation (by its id).
    pub(crate) fn brake_holds(&self, conversation: &ConversationId) -> bool {
        self.state
            .conversations
            .get(conversation)
            .is_some_and(|c| self.loop_braked(c))
    }

    /// Pauses if a bound of the core's own is what stops the conversation.
    pub(crate) fn pause_spent(&mut self, conversation: &ConversationId) {
        let Some(conv) = self.state.conversations.get(conversation) else {
            return;
        };
        if let Some(reason) = self.stalled(conv) {
            self.pause_loop(conversation, &reason, true);
        } else if let Some(reason) = self.spent(conv) {
            self.pause_loop(conversation, &reason, false);
        }
    }

    /// Records the pause and its reason, once, and shows it at the
    /// conversation's home. The goal keeps its status.
    fn pause_loop(&mut self, conversation: &ConversationId, reason: &str, stalled: bool) {
        let Some(mut c) = self.state.conversations.get(conversation).cloned() else {
            return;
        };
        if c.automatic.paused.is_some() {
            return;
        }
        c.automatic.paused = Some(LoopPause {
            reason: reason.to_string(),
            at: self.now,
            stalled,
        });
        self.put_conversation(c);
        if let Some(mut g) = self.state.goals.get(conversation).cloned()
            && g.status == GoalStatus::Active
        {
            g.braked = Some(Brake {
                revision: g.revision,
                reason: reason.to_string(),
                at: self.now,
            });
            self.put_goal(g);
        }
        self.tell_pause(conversation, reason, "");
    }

    /// Shows a pause at the conversation's home, and records it.
    fn tell_pause(&mut self, conversation: &ConversationId, reason: &str, or: &str) {
        self.emit(EventKind::ContinuationDecided {
            conversation: conversation.clone(),
            decision: format!("braked: {reason}"),
        });
        let told = self.notice_home(
            conversation,
            Vec::new(),
            format!("Paused: {reason}. Nothing queued is lost and no goal is marked complete; send any message to go on.{or}"),
        );
        if !told && let Some(mut c) = self.state.conversations.get(conversation).cloned() {
            c.untold_pause = Some(reason.to_string());
            self.put_conversation(c);
        }
    }

    /// A pause from before any human wrote here had no address to be told
    /// at: it is told at the first one's.
    pub(crate) fn tell_missed_pause(&mut self, conversation: &ConversationId) {
        let Some(mut c) = self.state.conversations.get(conversation).cloned() else {
            return;
        };
        let Some(reason) = c.untold_pause.take() else {
            return;
        };
        if self.notice_home(
            conversation,
            Vec::new(),
            format!("Paused before your message: {reason}. Nothing queued was lost; your message lifts the pause."),
        ) {
            self.put_conversation(c);
        }
    }
}
