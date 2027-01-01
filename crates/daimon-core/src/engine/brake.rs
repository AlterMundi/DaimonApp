//! The loop brake (#1636): no conversation runs on by itself without end,
//! whatever its harness. The core counts, per conversation, only the turns
//! nobody outside asked for; a long time is never held against it, so a wait
//! is never cut. A continuation that ran no tool is idle, and a few in a row
//! pause the conversation; so do many in a row that each took only seconds,
//! whatever they ran. One that works meets only a backstop, far away for a
//! goal a human set. The pause has its reason stored and shown, and nothing
//! queued is dropped.
//!
//! A turn on what a microphone heard counts too: the answer may come out of a
//! loudspeaker that the same microphone hears. Past the bound the next ones
//! wait, and the conversation says so, until a person writes. In the one
//! conversation that receives what comes for the being, made to speak with it,
//! they are not counted here ([`counts`]) but by the hour and the day, at the
//! door where they come in.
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
use crate::ids::{ConversationId, OriginalId, Timestamp, TurnId};
use crate::model::{
    Author, Automatic, Brake, Conversation, Failures, GoalStatus, InterruptReason, LoopPause,
    Original, Phase, RefusalReason, TimeOver, Turn, TurnKind, TurnResult, short_time,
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

/// Turns cut in a row, with none finished between them, that stop an active
/// goal: after the first it goes on once, told that the turn was cut.
const CUT_LIMIT: u32 = 2;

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

/// What a turn that ended did to the hold for failed turns.
pub(crate) enum HoldChange {
    None,
    Begins(String),
    Ends(LoopPause),
}

/// Whether a turn on it counts as an automatic one: what was heard does, but
/// what its door counted against the cap of the conversation made for it.
fn counts(o: &Original) -> bool {
    o.heard().is_some_and(|heard| heard.cap.is_none())
}

/// Whether it was heard past that cap.
fn past_cap(o: &Original) -> bool {
    o.heard().is_some_and(|heard| heard.past().is_some())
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
        // Only a person ends the pause of a goal whose turns are cut: what
        // comes by itself would send it into the same cut again. Nor does it
        // say that what was heard is not the daimon's own voice.
        let person = matches!(author, Author::Human { .. } | Author::ExternalWriter { .. });
        let heard = (self.counted(conversation)).is_some_and(|c| self.heard_spent(&c).is_some());
        if !person && (heard || self.cuts_hold(conversation)) {
            return;
        }
        let automatic = if person {
            Automatic::default()
        } else {
            self.with_failures(conversation, Automatic::default())
        };
        self.set_automatic(conversation, automatic);
    }

    /// The conversation whose count is this one's: those it keeps for projects
    /// spend its allowance and are held with it, never one each (#1784).
    pub(crate) fn counted(&self, conversation: &ConversationId) -> Option<Conversation> {
        let at = self.address_of(conversation);
        self.state.conversations.get(&at).cloned()
    }

    /// The same, for a conversation at hand.
    pub(crate) fn count_of<'a>(&'a self, conv: &'a Conversation) -> &'a Automatic {
        let at = self.address_of(&conv.id);
        let counted = self.state.conversations.get(&at);
        &counted.unwrap_or(conv).automatic
    }

    /// A count that starts again and keeps what the failed turns left, and the
    /// turns on what was heard.
    fn with_failures(&self, conversation: &ConversationId, automatic: Automatic) -> Automatic {
        let Some(c) = self.counted(conversation) else {
            return automatic;
        };
        Automatic {
            failures: c.automatic.failures.clone(),
            failing: c.automatic.failing.clone(),
            cuts: c.automatic.cuts,
            heard: c.automatic.heard,
            heard_past: c.automatic.heard_past,
            ..automatic
        }
    }

    /// Whether the conversation is paused because its goal's turns were cut.
    pub(super) fn cuts_hold(&self, conversation: &ConversationId) -> bool {
        (self.counted(conversation))
            .is_some_and(|c| c.automatic.cuts >= CUT_LIMIT && c.automatic.paused.is_some())
    }

    /// A step of the goal or a person's turn ended: one that was cut (nobody
    /// knows how far it got) counts, and one that finished starts the count
    /// again. What a module sent is neither: its own failures hold it. While
    /// the goal is stopped for it nothing changes the count: a person does,
    /// when they write. Whether an active goal stops now.
    pub(crate) fn count_cut(&mut self, turn: &Turn, result: &TurnResult) -> bool {
        let Some(mut c) = self.counted(&turn.conversation) else {
            return false;
        };
        let step = matches!(turn.kind, TurnKind::Continuation { .. })
            || (turn.originals.iter())
                .filter_map(|o| self.state.originals.get(o))
                .any(|o| o.author.is_human());
        let cuts = match result {
            _ if !step || self.cuts_hold(&c.id) => return false,
            TurnResult::Uncertain => c.automatic.cuts.saturating_add(1),
            TurnResult::Completed { .. } => 0,
            _ => return false,
        };
        if c.automatic.cuts != cuts {
            c.automatic.cuts = cuts;
            self.put_conversation(c);
        }
        cuts >= CUT_LIMIT
            && (self.state.goals.get(&turn.conversation))
                .is_some_and(|g| g.status == GoalStatus::Active)
    }

    /// Whether the last turn was one cut too many for a goal to go on.
    pub(crate) fn cuts_stop(&self, conversation: &ConversationId) -> bool {
        (self.counted(conversation)).is_some_and(|c| c.automatic.cuts >= CUT_LIMIT)
    }

    /// Stops a goal whose turns are cut one after another, and tells it.
    pub(crate) fn pause_cut(&mut self, conversation: &ConversationId) {
        let reason = format!(
            "{CUT_LIMIT} turns in a row were cut before their end, with no step of the goal finished between them"
        );
        self.pause_loop(conversation, &reason, false);
    }

    /// Whether the hold for failed turns keeps this original in the queue:
    /// what the loop brake keeps, and a module's rounds and events, which
    /// that lets through. A question of a conversation of this same core is
    /// served, as there.
    pub(crate) fn waits_on_failures(&self, o: &Original) -> bool {
        (waits_on_brake(o) || matches!(o.author, Author::Module { .. }))
            && (self.counted(&o.conversation)).is_some_and(|c| c.automatic.failing.is_some())
    }

    /// A turn ended: the hold for failed turns begins with the last of a
    /// streak and ends with a success. A turn that carried a person's message
    /// begins the streak anew, however it ends: they see it, and may try
    /// again.
    pub(crate) fn count_failure(&mut self, turn: &Turn, result: &TurnResult) -> HoldChange {
        let person = (turn.originals.iter())
            .filter_map(|o| self.state.originals.get(o))
            .any(|o| matches!(o.author, Author::Human { .. }));
        let Some(mut c) = self.counted(&turn.conversation) else {
            return HoldChange::None;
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
        // The next trial comes later after each failure. A trial that says
        // nothing (a busy harness, a stop, a whole turn's limit) is followed
        // after the same wait, and one that met the quota at its reset. Any
        // other turn that says nothing leaves the time as it was.
        if c.automatic.failing.is_some() {
            let reset = match result {
                TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Quota,
                    reset,
                } => reset.filter(|at| *at > self.now),
                _ => None,
            };
            if reset.is_some() {
                c.automatic.failures.retry_at = reset;
            } else if outcome.is_some() || turn.trial {
                c.automatic.failures.retry_at = self.next_trial(c.automatic.failures.count);
            }
        }
        let lifted = was
            .failing
            .clone()
            .filter(|_| c.automatic.failing.is_none());
        if c.automatic != was {
            self.put_conversation(c);
        }
        if lifted.is_some() {
            // No stop hook is left to ask for the goal's next step.
            let at = self.address_of(&turn.conversation);
            self.arm_resume(&at);
        }
        match lifted {
            Some(hold) => HoldChange::Ends(hold),
            None if begins => HoldChange::Begins(reason),
            None => HoldChange::None,
        }
    }

    /// When the next trial is, after so many failures in a row.
    fn next_trial(&self, failures: u32) -> Option<Timestamp> {
        let waits = &self.config.failure_trials_ms;
        let step = failures.saturating_sub(FAILED_LIMIT) as usize;
        let wait = waits.get(step).or(waits.last())?;
        Some(self.now.plus(*wait))
    }

    /// Tells the hold's begin or end, once what the turn left is settled.
    pub(crate) fn tell_hold(&mut self, conversation: &ConversationId, change: HoldChange) {
        match change {
            HoldChange::None => {}
            HoldChange::Begins(reason) => {
                let trial =
                    (self.counted(conversation)).map_or(String::new(), |c| self.trial_told(&c));
                self.tell_pause(conversation, &reason, &format!(" Meanwhile {trial}."));
            }
            HoldChange::Ends(hold) => {
                let told = self.forget_untold(conversation, &hold);
                let mut text =
                    String::from("Going on again: a turn completed, and what waited goes on.");
                if self.goal_unknown(conversation) {
                    text.push_str(" The goal goes on after your next message: how its last step ended is not known.");
                }
                if told {
                    self.tell_cuts(conversation, &text);
                }
            }
        }
    }

    /// Whether the begin of this hold was told; if not, it is not told any
    /// more once it ended.
    fn forget_untold(&mut self, conversation: &ConversationId, hold: &LoopPause) -> bool {
        if let Some(mut c) = self.counted(conversation)
            && c.untold_pause.as_ref() == Some(&hold.reason)
        {
            c.untold_pause = None;
            self.put_conversation(c);
            return false;
        }
        true
    }

    /// Whether the notice of what this turn left cut is not given now: it is a
    /// trial of a hold that lasts. It is owed from here on, once for the turn,
    /// whatever ends the hold ([`Self::tell_cuts`]).
    pub(crate) fn owes_cut(&mut self, turn: &Turn) -> bool {
        let counted = self.counted(&turn.conversation);
        let Some(mut c) = counted.filter(|c| turn.trial && c.automatic.failing.is_some()) else {
            return false;
        };
        if !c.untold_cuts.contains(&turn.id) {
            c.untold_cuts.push(turn.id.clone());
            self.put_conversation(c);
        }
        true
    }

    /// Tells what silent trials left cut, after `text`: the one place that
    /// does, and that forgets it, once it was told. `false`: nowhere yet.
    fn tell_cuts(&mut self, conversation: &ConversationId, text: &str) -> bool {
        let owed = (self.counted(conversation)).map_or(0, |c| c.untold_cuts.len());
        let cut = match owed {
            0 => String::new(),
            n => format!(
                " Tried meanwhile and cut: {n}. I cannot confirm how far that got, and I do not repeat it by myself."
            ),
        };
        let told = self.notice_home(conversation, Vec::new(), format!("{text}{cut}"));
        if told
            && owed > 0
            && let Some(mut c) = self.counted(conversation)
        {
            c.untold_cuts.clear();
            self.put_conversation(c);
        }
        told
    }

    /// The hold is over, however it ended, and what its trials left cut is
    /// still owed: told as soon as there is where. A copy that does not serve
    /// tells nothing, and where nobody wrote yet it is not looked for again
    /// until a person does.
    pub(crate) fn settle_cuts(&mut self, conversation: &ConversationId) {
        let owed = (self.state.conversations.get(conversation))
            .is_some_and(|c| !c.untold_cuts.is_empty() && c.automatic.failing.is_none());
        if owed
            && !self.nowhere.contains(conversation)
            && self.handover_holds(conversation).is_empty()
            && !self.tell_cuts(
                conversation,
                "The conversation was held after failed turns, and goes on.",
            )
        {
            self.nowhere.insert(conversation.clone());
        }
    }

    fn goal_unknown(&self, conversation: &ConversationId) -> bool {
        (self.state.goals.get(conversation)).is_some_and(|g| g.status == GoalStatus::Active)
            && self.resume_record(conversation).is_none()
    }

    /// What a conversation held for its failed turns tries by itself and
    /// when, or why nothing, as a person reads it.
    pub(crate) fn trial_told(&self, c: &Conversation) -> String {
        let Some(at) = c.automatic.failures.retry_at else {
            return "nothing is tried by itself".into();
        };
        if (c.session.as_ref()).is_some_and(|sid| self.held(&c.id, sid)) {
            return "nothing is tried while another hold stands".into();
        }
        let when = |ready: Timestamp| match at.max(ready) {
            at if at > self.now => format!("at {}", short_time(at)),
            _ => "as soon as it can".into(),
        };
        // The queue goes first, whatever the goal does.
        let waiting: Vec<(&Original, Timestamp)> = (self.state.originals.values())
            .filter(|o| o.conversation == c.id)
            .filter_map(|o| match o.phase {
                Phase::Queued => Some((o, self.now)),
                Phase::RetainedUnsent { retry_at, .. } => Some((o, retry_at)),
                _ => None,
            })
            .collect();
        let free = waiting.iter().filter(|(o, _)| !self.waits_for_input(o));
        if let Some(ready) = free.map(|(_, at)| *at).min() {
            return format!("it tries one thing that waits {}", when(ready));
        }
        let goal = self.state.goals.get(&c.id);
        let active = goal.is_some_and(|g| g.status == GoalStatus::Active);
        let braked = self.loop_holds(c) || goal.is_some_and(|g| g.braked.is_some());
        if braked && (active || !waiting.is_empty()) {
            return "nothing is tried: the loop brake holds what waits".into();
        }
        if goal.is_some_and(|g| g.status == GoalStatus::Paused) {
            return "nothing is tried: its goal is paused (/goal resume)".into();
        }
        let parked = goal.is_some_and(|g| g.waiting.is_some());
        match self.resume_record(&c.id) {
            None if active => {
                "nothing is tried: its goal waits for your message, for how its last step ended is not known".into()
            }
            Some((ready, _)) if active && !parked => {
                format!("it tries its goal's next step {}", when(ready))
            }
            _ => format!("nothing waits, and the next thing that comes is tried {}", when(self.now)),
        }
    }

    /// Whether a conversation held for its failed turns tries one thing now.
    pub(crate) fn trial_due(&self, c: &Conversation) -> bool {
        let count = self.count_of(c);
        let at = count.failures.retry_at;
        count.failing.is_some() && at.is_some_and(|at| at <= self.now)
    }

    /// A turn starts: if a trial was due, it is this one. The next is set at
    /// once, so that one follows however this one ends, also withdrawn before
    /// it began.
    pub(crate) fn trial_starts(&mut self, conversation: &ConversationId) -> bool {
        let Some(mut c) = self.counted(conversation) else {
            return false;
        };
        let due = self.trial_due(&c);
        if due {
            c.automatic.failures.retry_at = self.next_trial(c.automatic.failures.count);
            self.put_conversation(c);
        }
        due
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
        if repeated || self.chain_spent(conv) || self.cuts_hold(conversation) {
            return;
        }
        let consult_rounds = self.count_of(conv).consult_rounds;
        let automatic = Automatic {
            consult_rounds,
            ..Automatic::default()
        };
        let automatic = self.with_failures(conversation, automatic);
        self.set_automatic(conversation, automatic);
    }

    /// Writes a count with no pause, and lifts the goal's brake with it.
    fn set_automatic(&mut self, conversation: &ConversationId, automatic: Automatic) {
        let conversation = &self.address_of(conversation);
        if let Some(mut c) = self.counted(conversation)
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
        if let Some(mut c) = self.counted(conversation) {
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
        let Some(mut c) = self.counted(&turn.conversation) else {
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
        if let Some(mut c) = self.counted(conversation) {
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
        let automatic = self.count_of(conv).clone();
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
        if let Some(mut c) = self.counted(conversation) {
            c.automatic.late_texts += 1;
            self.put_conversation(c);
        }
    }

    /// The automatic turns a conversation has on the harness it is on.
    fn automatic_limit(&self, conv: &Conversation) -> u32 {
        (conv.harness.as_ref())
            .and_then(|h| self.config.automatic_limits.get(h.as_str()))
            .copied()
            .unwrap_or(self.config.automatic_limit)
    }

    /// The conversation consulted on its own, or heard, up to the bound: its
    /// returns wait in the queue.
    pub(crate) fn chain_spent(&self, conv: &Conversation) -> bool {
        self.count_of(conv).consult_rounds >= self.automatic_limit(conv)
            || self.heard_spent(conv).is_some()
    }

    /// Counts a turn on what was heard, or what was heard that joins one: its
    /// answer is said aloud all the same.
    pub(crate) fn count_heard(&mut self, conversation: &ConversationId, batch: &[OriginalId]) {
        let originals = batch.iter().filter_map(|o| self.state.originals.get(o));
        if originals.filter(|o| counts(o)).count() > 0
            && let Some(mut c) = self.counted(conversation)
        {
            c.automatic.heard += 1;
            self.put_conversation(c);
        }
    }

    /// The turns on what was heard reached the bound, as the reason of the
    /// pause.
    fn heard_spent(&self, conv: &Conversation) -> Option<String> {
        let limit = self.automatic_limit(conv).max(1);
        (self.count_of(conv).heard >= limit).then(|| {
            format!("{limit} turns on what a microphone heard, with no message of a person")
        })
    }

    /// Whether a chain that fed itself up to the bound keeps this original in
    /// the queue. What was heard waits only for its own.
    pub(crate) fn chain_keeps(&self, conv: &Conversation, o: &Original) -> bool {
        waits_on_brake(o) && self.chain_spent(conv)
            || counts(o) && self.heard_spent(conv).is_some()
            || past_cap(o) && self.count_of(conv).heard_past
    }

    /// Something heard came in: past its cap it is kept, which the conversation
    /// says once; within it there is room again, also for what was kept.
    pub(crate) fn heard_came(&mut self, id: &OriginalId) {
        let Some(o) = self.state.originals.get(id) else {
            return;
        };
        let (Some(cap), Some(mut c)) =
            (o.heard().and_then(|h| h.cap), self.counted(&o.conversation))
        else {
            return;
        };
        if c.automatic.heard_past == cap.past {
            return;
        }
        c.automatic.heard_past = cap.past;
        let conversation = c.id.clone();
        self.put_conversation(c);
        if cap.past {
            self.notice_topic(
                &conversation,
                format!(
                    "Kept: what the microphones hear reached its limit of {} in an hour and {} in a day. What comes past it stays here with no answer until a person writes here, or until something is heard once there is room again.",
                    cap.hour, cap.day
                ),
            );
        }
    }

    /// The last continuation was granted a moment ago: it did not wait, and
    /// nothing waited after it.
    fn is_quick(&self, conv: &Conversation) -> bool {
        let last = self.count_of(conv).turn.as_ref();
        last.and_then(|turn| self.state.turns.get(turn))
            .is_some_and(|turn| self.now.0.saturating_sub(turn.started_at.0) < self.config.quick_ms)
    }

    /// Its last turns did nothing, as the reason of its pause.
    fn stalled(&self, conv: &Conversation) -> Option<String> {
        let (a, config) = (self.count_of(conv), &self.config);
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
        let (a, config) = (self.count_of(conv), &self.config);
        let automatic = self.automatic_limit(conv);
        // Before the others: less lifts it.
        if let Some(heard) = self.heard_spent(conv) {
            return Some(heard);
        }
        if self.chain_spent(conv) {
            return Some(format!(
                "{automatic} rounds of requests to other conversations, with nothing new from outside"
            ));
        }
        let limit = if a.own_goal >= automatic || a.late_texts >= automatic {
            automatic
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
        self.count_of(conv).failing.is_some() && !self.trial_due(conv) || self.loop_holds(conv)
    }

    /// The loop brake alone, without the hold for failed turns.
    fn loop_holds(&self, conv: &Conversation) -> bool {
        self.count_of(conv).paused.is_some()
            || self.stalled(conv).is_some()
            || self.spent(conv).is_some()
    }

    /// What lets a held conversation go on, as its notice, the answer of
    /// `goal_resume` and the alert say it. None: nothing holds it.
    pub(crate) fn lifted_by(&self, conv: &Conversation) -> Option<&'static str> {
        let count = self.count_of(conv);
        let goal = self.state.goals.get(&conv.id);
        Some(if !self.loop_holds(conv) {
            if count.failing.is_some() {
                "It goes on after a person's message here, their decision on its goal (/goal resume) or a turn that completes; goal_resume does not lift it."
            } else if goal.is_some_and(|g| g.braked.is_some()) {
                "It goes on after a person's message here or goal_resume."
            } else {
                return None;
            }
        } else if count.failing.is_some() {
            "It is also held for failed turns: a person's message here or their decision on its goal (/goal resume) lifts both; goal_resume lifts neither."
        } else if self.cuts_hold(&conv.id) || self.heard_spent(conv).is_some() {
            "It goes on after a person's message here or their decision on its goal (/goal resume); nothing else lifts it."
        } else if self.chain_spent(conv) {
            "It goes on after a person's message here, their decision on its goal (/goal resume) or a module's new event; neither goal_resume nor the answers of other conversations lift it."
        } else if self.spent(conv).is_none()
            && (count.paused.as_ref()).is_none_or(|paused| paused.stalled)
        {
            "It goes on after a person's message here, their decision on its goal (/goal resume), a module's new event, a new answer of another conversation or the end of its own background work; goal_resume does not lift it."
        } else {
            "It goes on after a person's message here, their decision on its goal (/goal resume), a module's new event or a new answer of another conversation; goal_resume does not lift it."
        })
    }

    /// What `goal_resume` answers, and the human reads, of a goal that it left
    /// held: why, and what lifts it.
    pub(crate) fn still_held(&self, conversation: &ConversationId) -> Option<String> {
        let conv = self.state.conversations.get(conversation)?;
        if !self.loop_braked(conv) {
            return None;
        }
        let lifts = self.lifted_by(conv)?;
        let count = self.count_of(conv);
        let holds = |c: &Conversation| self.stalled(c).or_else(|| self.spent(c));
        let reason = (count.paused.as_ref().map(|p| p.reason.clone()))
            .or_else(|| holds(conv))
            .or_else(|| count.failing.as_ref().map(|p| p.reason.clone()))?;
        Some(format!(
            "The loop brake still holds this goal: {reason}. {lifts}"
        ))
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
        let heard = self.heard_spent(conv).is_some();
        if let Some(reason) = self.stalled(conv).filter(|_| !heard) {
            self.pause_loop(conversation, &reason, true);
        } else if let Some(reason) = self.spent(conv) {
            self.pause_loop(conversation, &reason, false);
        }
    }

    /// Records the pause and its reason, once, and shows it at the
    /// conversation's home. The goal keeps its status. What was heard is
    /// answered in a conversation paused for anything else, so that it is not
    /// any more is said there too.
    fn pause_loop(&mut self, conversation: &ConversationId, reason: &str, stalled: bool) {
        let Some(mut c) = self.counted(conversation) else {
            return;
        };
        let conversation = &c.id.clone();
        let heard = self.heard_spent(&c);
        if (c.automatic.paused.as_ref())
            .is_some_and(|p| p.reason == reason || heard.as_deref() != Some(reason))
        {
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
        let lifts = (self.state.conversations.get(conversation)).and_then(|c| self.lifted_by(c));
        let lifts = lifts.unwrap_or("Send any message to go on.");
        let told = self.notice_home(
            conversation,
            Vec::new(),
            format!("Paused: {reason}. Nothing queued is lost and no goal is marked complete. {lifts}{or}"),
        );
        if !told && let Some(mut c) = self.counted(conversation) {
            c.untold_pause = Some(reason.to_string());
            self.put_conversation(c);
        }
    }

    /// A pause from before any human wrote here had no address to be told
    /// at: it is told at the first one's.
    pub(crate) fn tell_missed_pause(&mut self, conversation: &ConversationId) {
        let Some(mut c) = self.counted(conversation) else {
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

#[cfg(test)]
mod tests {
    use crate::engine::{Core, CoreConfig, Incoming, NewConversation};
    use crate::ids::{ConversationId, HumanId, Timestamp, TurnId};
    use crate::model::{
        Audience, Author, Embodiment, InputKind, ReturnAddress, Surface, WakeClass,
    };
    use crate::store::Store;

    /// What is owed where nobody wrote is looked for once, and not at every
    /// operation, until a person's message arrives.
    #[test]
    fn a_count_with_nowhere_to_go_is_looked_for_again_only_when_a_person_writes() {
        let at = |n: u64| Timestamp(1_000 + n);
        let store = Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let mut core =
            Core::open(store, CoreConfig::default(), at(0)).unwrap_or_else(|e| panic!("{e}"));
        let id = ConversationId::new("c1");
        let new = NewConversation {
            id: id.clone(),
            owner: "test".into(),
            participants: vec![HumanId::new("100")],
            workspace: "/w".into(),
            embodiment: Embodiment {
                being: "b".into(),
                embodiment: "e".into(),
            },
            arbiter: false,
        };
        assert!(core.create_conversation(at(1), new).is_ok());
        let owe = |core: &mut Core| {
            let mut c = core.state.conversations[&id].clone();
            c.untold_cuts = vec![TurnId::new("t1")];
            core.put_conversation(c);
        };
        let owed = |core: &Core| core.state.conversations[&id].untold_cuts.len();
        let write = |core: &mut Core, n, author| {
            let message = Incoming {
                conversation: id.clone(),
                author,
                surface: Surface::Telegram,
                kind: InputKind::Text,
                text: "hello".into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "7".into(),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: Some(format!("m{n}")),
                envelope: None,
                wake: WakeClass::Evidence,
            };
            assert!(core.receive(at(n), message).is_ok());
        };
        owe(&mut core);
        assert!(core.tick(at(2)).is_ok());
        assert!(core.nowhere.contains(&id), "looked for once");
        write(&mut core, 3, Author::Module { name: "ci".into() });
        assert!(core.nowhere.contains(&id) && owed(&core) == 1);
        let person = || Author::Human {
            id: HumanId::new("100"),
        };
        write(&mut core, 4, person());
        assert!(!core.nowhere.contains(&id) && owed(&core) == 0, "told");
        // Marked so, it is not looked for, though there is a place now.
        owe(&mut core);
        core.nowhere.insert(id.clone());
        assert!(core.tick(at(5)).is_ok());
        assert_eq!(owed(&core), 1, "looked for with no word of a person");
        write(&mut core, 6, person());
        assert_eq!(owed(&core), 0);
    }
}
