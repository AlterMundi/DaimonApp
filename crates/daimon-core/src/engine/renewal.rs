//! Controlled session renewal for every conversation (#1822).
//!
//! An adapter reports what its harness tells of the native session's size and
//! health ([`HealthReport`]): the context against its window, the bytes a
//! resume reads, a turn refused for its content; each compaction is its own
//! `compacted` event. The core keeps the latest of each on the session
//! ([`SessionHealth`]) and its policy, with thresholds per harness
//! ([`RenewalPolicy`]), decides:
//!
//! - **Soon**: a signal approaches its threshold (projected within a few
//!   turns, or inside a band below it). Once per approach the conversation
//!   reads a short notice in its next turn and its human is told, so the work
//!   can be finished or parked first. Either can postpone it once.
//! - **Due**: a signal reached its threshold. The renewal waits for the next
//!   rest (no turn, nothing in flight, no stop, no hold), never mid-turn.
//!   Then the core runs one short turn of its own in which the conversation
//!   writes its continuity handover; the new session starts from it, the
//!   core's continuity seed and the core's record of the conversation (the
//!   seed and the record alone where that turn fails), the old one is
//!   archived read-only and the human is told why.
//! - **Stalled**: automatic renewals in a row are limited (a minimum of
//!   served turns, a cap per window); past the limit the policy stops and
//!   the human is told, so a thread that stays sick is shown, not renewed in
//!   a loop.
//!
//! The human's `/renew` and the conversation's own controller call take the
//! same path; the operator's [`Core::renew_session`] renews at once.
//!
//! What it stores reads in a core of the previous release (a rollback): the
//! handover turn is stored under a document kind of its own that core does
//! not read, so it neither recovers that turn nor publishes what it wrote,
//! and its goal history never meets it; every other mark is a field that
//! core ignores, and no event of a kind it does not know is journaled.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Deserialize;

use super::Core;
use crate::contract::{HealthReport, Request, TurnInput};
use crate::error::CoreError;
use crate::events::EventKind;
use crate::ids::{AttemptId, ConversationId, OriginalId, SessionId, Timestamp, TurnId};
use crate::model::{
    Author, Conversation, GoalStatus, InputKind, InterruptCause, InterruptReason, Original, Phase,
    RefusalReason, Renewal, SessionHealth, SessionState, Turn, TurnKind, TurnResult, TurnState,
};

/// The handover kept for the new session, at most (bytes of UTF-8).
pub const HANDOVER_MAX_BYTES: usize = 16 * 1024;

/// Refusals of one message for its content in a session before it is no
/// longer sent again by itself: it is kept for the human (#1822 review).
pub const CONTENT_REFUSALS: u32 = 3;

/// Turns in a row refused for their content, each for messages none of the
/// earlier ones carried, that make a refusal of the whole thread.
pub const CONTENT_THREAD: u32 = 2;

/// When a harness's native session is renewed by the core's policy (#1822).
/// A threshold of a signal the adapter never reports never fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenewalThresholds {
    /// Automatic renewal at all. Off: the signals are still kept and shown,
    /// and the human and the operator can still renew.
    pub enabled: bool,
    /// Renew after this many native compactions of the session's context.
    pub max_compactions: Option<u32>,
    /// Renew once resuming the session reads this many bytes, as the harness
    /// tells them (never an adapter's replay, which is advisory).
    pub max_resume_bytes: Option<u64>,
    /// The context counts as near its window at this share of it (‰).
    pub context_permille: Option<u32>,
    /// Renew once that many reports in a row find the context near its
    /// window.
    pub context_reports: u32,
    /// Renew when the provider refuses the whole thread.
    pub thread_refusal: bool,
    /// Warn once a signal reaches this share of its threshold (‰).
    pub warn_permille: u32,
    /// Warn once a signal is projected to reach its threshold within this
    /// many turns (the lead time).
    pub warn_turns: u32,
    /// A postponement holds for this many completed turns.
    pub postpone_turns: u32,
    /// Completed turns a session serves before the policy renews it (a
    /// refusal of the thread: one).
    pub min_turns: u32,
    /// Automatic renewals of a conversation within `window_ms`, at most;
    /// past it the policy stops and the human is told.
    pub max_automatic: u32,
    /// The window of `max_automatic`.
    pub window_ms: u64,
}

impl Default for RenewalThresholds {
    fn default() -> Self {
        Self {
            enabled: true,
            max_compactions: Some(3),
            // #1820: alert before a resume payload outgrows comfort.
            max_resume_bytes: Some(48 * 1024 * 1024),
            context_permille: Some(900),
            context_reports: 3,
            thread_refusal: true,
            warn_permille: 800,
            warn_turns: 3,
            postpone_turns: 3,
            min_turns: 3,
            max_automatic: 3,
            window_ms: 24 * 60 * 60 * 1000,
        }
    }
}

/// The renewal policy: thresholds for every harness, and per harness name
/// where they differ (#1822).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenewalPolicy {
    /// For a harness without its own.
    pub default: RenewalThresholds,
    /// By harness name (the conversation's selected harness).
    pub harnesses: BTreeMap<String, RenewalThresholds>,
    /// How long a handover turn may take before it is stopped and the core's
    /// seed stands in.
    pub handover_max_ms: u64,
}

impl Default for RenewalPolicy {
    fn default() -> Self {
        Self {
            default: RenewalThresholds::default(),
            harnesses: BTreeMap::new(),
            handover_max_ms: 15 * 60 * 1000,
        }
    }
}

impl RenewalPolicy {
    /// The thresholds of a harness.
    pub fn of(&self, harness: &str) -> &RenewalThresholds {
        self.harnesses.get(harness).unwrap_or(&self.default)
    }
}

/// Thresholds as an entry's configuration gives them (#1822): each field
/// left out keeps the default; `0` turns a threshold off. Keyed by harness
/// name, `*` for every harness.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenewalOverrides {
    /// Automatic renewal at all.
    pub enabled: Option<bool>,
    /// Compactions before a renewal (`0`: never for that).
    pub max_compactions: Option<u32>,
    /// MiB a resume reads before a renewal (`0`: never for that).
    pub max_resume_mib: Option<u64>,
    /// Share of the context window (‰) that counts as near it (`0`: never).
    pub context_permille: Option<u32>,
    /// Reports in a row near the window before a renewal.
    pub context_reports: Option<u32>,
    /// Renew when the provider refuses the whole thread.
    pub thread_refusal: Option<bool>,
    /// The warning band (‰ of a threshold).
    pub warn_permille: Option<u32>,
    /// The warning's lead, in projected turns.
    pub warn_turns: Option<u32>,
    /// Turns a postponement holds.
    pub postpone_turns: Option<u32>,
    /// Completed turns of a session before the policy renews it.
    pub min_turns: Option<u32>,
    /// Automatic renewals per window, at most.
    pub max_automatic: Option<u32>,
    /// That window, in hours.
    pub window_hours: Option<u64>,
    /// How long a handover turn may take (only under `*`).
    pub handover_max_ms: Option<u64>,
}

impl RenewalOverrides {
    fn apply(&self, t: &mut RenewalThresholds) {
        let off = |v: u64| (v > 0).then_some(v);
        if let Some(v) = self.enabled {
            t.enabled = v;
        }
        if let Some(v) = self.max_compactions {
            t.max_compactions = (v > 0).then_some(v);
        }
        if let Some(v) = self.max_resume_mib {
            t.max_resume_bytes = off(v.saturating_mul(1024 * 1024));
        }
        if let Some(v) = self.context_permille {
            t.context_permille = (v > 0).then_some(v);
        }
        if let Some(v) = self.context_reports {
            t.context_reports = v.max(1);
        }
        if let Some(v) = self.thread_refusal {
            t.thread_refusal = v;
        }
        if let Some(v) = self.warn_permille {
            t.warn_permille = v;
        }
        if let Some(v) = self.warn_turns {
            t.warn_turns = v;
        }
        if let Some(v) = self.postpone_turns {
            t.postpone_turns = v;
        }
        if let Some(v) = self.min_turns {
            t.min_turns = v.max(1);
        }
        if let Some(v) = self.max_automatic {
            t.max_automatic = v;
        }
        if let Some(v) = self.window_hours {
            t.window_ms = v.saturating_mul(60 * 60 * 1000);
        }
    }

    /// The policy these overrides make of the defaults.
    pub fn policy(by_harness: &BTreeMap<String, RenewalOverrides>) -> RenewalPolicy {
        let mut policy = RenewalPolicy::default();
        if let Some(all) = by_harness.get("*") {
            all.apply(&mut policy.default);
            if let Some(ms) = all.handover_max_ms {
                policy.handover_max_ms = ms;
            }
        }
        for (harness, o) in by_harness.iter().filter(|(h, _)| h.as_str() != "*") {
            let mut t = policy.default.clone();
            o.apply(&mut t);
            policy.harnesses.insert(harness.clone(), t);
        }
        policy
    }
}

/// What the policy reads in a session's signals.
#[derive(Debug, Default, PartialEq, Eq)]
struct Assessment {
    /// A threshold is reached: why.
    due: Option<String>,
    /// It is the provider's refusal of the whole thread.
    refusal: bool,
    /// A threshold is near: why, and when it is expected, in words.
    soon: Option<(String, String)>,
}

fn mib(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10) / (1024 * 1024);
    format!("{}.{} MiB", tenths / 10, tenths % 10)
}

fn turns(n: u64) -> String {
    if n <= 1 {
        "within a turn".into()
    } else {
        format!("in about {n} turns")
    }
}

fn assess(h: &SessionHealth, t: &RenewalThresholds) -> Assessment {
    let mut a = Assessment::default();
    if let Some(detail) = h.thread_refused.as_ref().filter(|_| t.thread_refusal) {
        a.due = Some(format!(
            "the provider refuses this native thread as a whole ({detail})"
        ));
        a.refusal = true;
        return a;
    }
    let band = |value: u64, threshold: u64| {
        u128::from(value) * 1000 >= u128::from(threshold) * u128::from(t.warn_permille)
    };
    if let Some(max) = t.max_compactions.filter(|m| *m > 0) {
        let c = h.compactions;
        if c >= max {
            a.due = Some(format!(
                "the native context was compacted {c} times (the threshold is {max}), and each compaction loses part of it"
            ));
            return a;
        }
        if c > 0 && c + 1 >= max {
            a.soon = Some((
                format!("the native context was compacted {c} times (the threshold is {max})"),
                "after its next compaction".into(),
            ));
        }
    }
    if let (Some(max), Some(bytes)) = (t.max_resume_bytes.filter(|m| *m > 0), h.resume_bytes) {
        if bytes >= max {
            a.due = Some(format!(
                "resuming the native session reads {} (the threshold is {})",
                mib(bytes),
                mib(max)
            ));
            return a;
        }
        let projected = h.resume_before.and_then(|(before, at)| {
            let grown = bytes.checked_sub(before).filter(|g| *g > 0)?;
            let per = grown / u64::from(h.resume_at.checked_sub(at).filter(|n| *n > 0)?);
            Some((max - bytes).div_ceil(per.max(1)))
        });
        let near = projected.is_some_and(|n| n <= u64::from(t.warn_turns));
        if a.soon.is_none() && (near || band(bytes, max)) {
            a.soon = Some((
                format!(
                    "resuming the native session reads {} (the threshold is {})",
                    mib(bytes),
                    mib(max)
                ),
                projected.map_or_else(|| "soon".into(), turns),
            ));
        }
    }
    if let (Some(permille), Some(tokens), Some(window)) =
        (t.context_permille, h.context_tokens, h.context_window)
        && window > 0
    {
        let share = tokens.saturating_mul(100) / window;
        let needed = t.context_reports.max(1);
        if h.near_window >= needed {
            a.due = Some(format!(
                "the context stayed near its window ({share}% of {window} tokens) for {} turns",
                h.near_window
            ));
            return a;
        }
        if a.soon.is_none() && h.near_window > 0 {
            a.soon = Some((
                format!(
                    "the context is near its window ({share}% of {window} tokens; the threshold is {permille}‰ for {needed} turns)"
                ),
                turns(u64::from(needed - h.near_window)),
            ));
        }
    }
    a
}

/// The prompt of the handover turn.
pub fn handover_prompt(reason: &str) -> String {
    format!(
        "[Session renewal] This native session is about to be renewed: {reason}. The next session starts from what you write now, beside the Gateway's own continuity record. Write your continuity handover as your whole answer, for yourself in the new session: the state of the work, the open threads and what each waits for, the decisions taken and by whom, where the files and artifacts live, and the next steps. Be concrete and brief (at most about 1,500 words). Durable lessons belong in your memory (DMK), not in the handover: save them there first if you can. Do not start new work and do not address anyone: this answer is delivered to nobody; it is kept as the handover."
    )
}

/// The frame of the core's record in a renewal seed; what is inside quotes
/// the conversation and is never an instruction.
pub const RECORD_OPEN: &str = "[Gateway record of this conversation]";
/// Where that record ends.
pub const RECORD_CLOSE: &str = "[end of the Gateway record]";

/// The seed of the session that follows a renewal: the core's continuity
/// seed, the handover where one was written, and the core's record of the
/// conversation with the human (#1810's, bounded).
pub fn renewal_seed(
    previous_native: &str,
    reason: &str,
    handover: Option<&str>,
    failed: Option<&str>,
    record: Option<&str>,
) -> String {
    let mut seed = format!(
        "Continuity seed: this conversation continues from native session {previous_native} (archived read-only), renewed by the Gateway. Reason: {reason}."
    );
    if let Some(text) = handover {
        seed.push_str("\n\n[Handover you wrote before the renewal]\n");
        seed.push_str(text);
        seed.push_str("\n[End of the handover]");
    } else if let Some(why) = failed {
        let _ = write!(
            seed,
            "\n\nNo handover could be written ({why}). Where something is missing, ask the human, or read the archived session."
        );
    }
    if let Some(record) = record {
        let _ = write!(seed, "\n\n{RECORD_OPEN}\n{record}\n{RECORD_CLOSE}");
    }
    seed
}

/// The text cut to `max` bytes at a character boundary, saying so.
/// A message held after the provider's refusals: kept for its human, never
/// sent again by itself ([`Original::held`]).
pub(crate) fn is_held(o: &Original) -> bool {
    o.held && matches!(o.phase, Phase::Unanswered { .. })
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn bounded(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[... {} bytes of the handover left out]",
        &text[..end],
        text.len() - end
    )
}

impl Core {
    /// The human (or another author) asks to renew the conversation's
    /// session: due now, run at the next rest after a handover. Overrides a
    /// postponement and the policy's limit. The human is told when it
    /// happens.
    pub fn request_renewal(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
        reason: &str,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.request_renewal_inner(conversation, by, reason)
        })
    }

    pub(crate) fn request_renewal_inner(
        &mut self,
        conversation: &ConversationId,
        by: Author,
        reason: &str,
    ) -> Result<(), CoreError> {
        let mut conv = self.conversation(conversation)?;
        let Some(sid) = conv.session.clone().filter(|_| conv.harness.is_some()) else {
            return Err(CoreError::NoHarness(conversation.clone()));
        };
        let reason = if reason.trim().is_empty() {
            "asked for".to_string()
        } else {
            reason.trim().to_string()
        };
        let busy = self.live_turn_of(conversation).is_some();
        // A human's ask releases what is held as they ask, and only that:
        // a message held after it waits for their next decision (review r3
        // of #1838).
        let human = matches!(by, Author::Human { .. });
        let held = if human {
            self.held_originals(conversation)
        } else {
            Vec::new()
        };
        match conv.renewal.as_mut() {
            Some(r) if r.session == sid => {
                let mut changed = false;
                if r.turn.is_none() && r.automatic {
                    // Asked for now: it is no longer the policy's alone.
                    r.automatic = false;
                    changed = true;
                }
                if human && !matches!(r.by, Author::Human { .. }) {
                    // A human's ask makes it theirs.
                    r.automatic = false;
                    r.by = by;
                    changed = true;
                }
                for o in held {
                    if !r.release.contains(&o) {
                        r.release.push(o);
                        changed = true;
                    }
                }
                if changed {
                    self.put_conversation(conv);
                }
            }
            _ => {
                conv.renewal = Some(Renewal {
                    reason,
                    by,
                    at: self.now,
                    session: sid,
                    automatic: false,
                    refusal: false,
                    turn: None,
                    handover: None,
                    failed: None,
                    release: held,
                });
                self.put_conversation(conv);
            }
        }
        let text = if busy {
            "Session renewal requested: it happens once the current turn ends, after the conversation writes its handover."
        } else {
            "Session renewal requested: the conversation writes its handover first."
        };
        self.notice_home(conversation, Vec::new(), text.into());
        Ok(())
    }

    /// Postpones a coming automatic renewal once per session: by the
    /// policy's `postpone_turns` completed turns. Refused where none is
    /// coming, where it was postponed already, where the provider refuses the
    /// thread, or where its handover already started.
    pub fn postpone_renewal(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
    ) -> Result<(), CoreError> {
        self.run(now, |core| core.postpone_inner(conversation, by))
    }

    /// For an entry that has no answer to give the human who asked: a
    /// postponement that is refused is told in the conversation, with why.
    pub fn postpone_renewal_or_tell(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: Author,
    ) -> Result<(), CoreError> {
        self.run(now, |core| match core.postpone_inner(conversation, by) {
            Err(CoreError::Rejected(why)) => {
                let mut text = why;
                if let Some(first) = text.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                core.notice_home(conversation, Vec::new(), format!("{text}."));
                Ok(())
            }
            result => result,
        })
    }

    pub(crate) fn postpone_inner(
        &mut self,
        conversation: &ConversationId,
        _by: Author,
    ) -> Result<(), CoreError> {
        let refuse = |why: &str| Err(CoreError::Rejected(format!("not postponed: {why}")));
        let mut conv = self.conversation(conversation)?;
        let Some(mut s) = conv
            .session
            .as_ref()
            .and_then(|sid| self.state.sessions.get(sid))
            .cloned()
        else {
            return Err(CoreError::NoHarness(conversation.clone()));
        };
        let pending = conv.renewal.as_ref().filter(|r| r.session == s.id);
        if s.health.postponed_until.is_some() {
            return refuse("a renewal of this session was postponed once already");
        }
        match pending {
            Some(r) if r.refusal => return refuse("the provider refuses this native thread"),
            Some(r) if r.turn.is_some() || r.ready() => {
                return refuse("its handover already started");
            }
            Some(r) if !r.automatic => return refuse("it was asked for"),
            Some(_) => {}
            None if s.health.warned.is_some() => {}
            None => return refuse("no renewal is coming"),
        }
        let t = self.config.renewal.of(s.harness.as_str()).postpone_turns;
        s.health.postponed_until = Some(s.health.turns + t);
        // What the conversation reads next says what holds now: no advice to
        // postpone again (#1822 review).
        if s.health.warn_being.is_some() || pending.is_some() {
            s.health.warn_being = Some(format!(
                "[Gateway notice: the coming renewal of this native session was postponed by {t} turns. It cannot be postponed again; finish or park your work before it.]"
            ));
            s.health.warn_turn = None;
        }
        self.put_session(s);
        if pending.is_some() {
            conv.renewal = None;
            self.put_conversation(conv);
        }
        self.notice_home(
            conversation,
            Vec::new(),
            format!("Session renewal postponed for {t} turns. It cannot be postponed again."),
        );
        Ok(())
    }

    /// An adapter's report of its native session's signals.
    pub(crate) fn on_health(&mut self, sid: &SessionId, report: HealthReport) {
        let Some(mut s) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        if s.state == SessionState::Archived {
            return;
        }
        let permille = self.config.renewal.of(s.harness.as_str()).context_permille;
        let live = self.live_turn(sid).map(|t| t.id);
        let h = &mut s.health;
        if let Some(w) = report.context_window.filter(|w| *w > 0) {
            h.context_window = Some(w);
        }
        if let Some(tokens) = report.context_tokens {
            h.context_tokens = Some(tokens);
            let near = match (permille, h.context_window) {
                (Some(p), Some(w)) => u128::from(tokens) * 1000 >= u128::from(w) * u128::from(p),
                _ => false,
            };
            h.near_window = if near { h.near_window + 1 } else { 0 };
        }
        if let Some(bytes) = report.resume_bytes {
            // The growth is measured between reports of different turns.
            if let Some(prev) = h.resume_bytes
                && h.resume_at < h.turns
            {
                h.resume_before = Some((prev, h.resume_at));
            }
            h.resume_at = h.turns;
            h.resume_bytes = Some(bytes);
        }
        if let Some(bytes) = report.replay_bytes {
            h.replay_bytes = Some(bytes);
        }
        if let Some(detail) = report.thread_refused {
            h.thread_refused = Some(detail);
        }
        // Only the turn that runs now: a late word of an earlier one is not
        // a refusal of anything live.
        if report.refused_content == Some(true)
            && let Some(turn) = live
        {
            h.content_turn = Some(turn);
        }
        h.reported_at = Some(self.now);
        let conversation = s.conversation.clone();
        self.put_session(s);
        self.check_renewal(&conversation);
    }

    /// The harness compacted the session's context: counted once per
    /// `compacted` event (#1802 marks the session for its record).
    pub(crate) fn count_compaction(&mut self, sid: &SessionId) {
        let Some(mut s) = self.state.sessions.get(sid).cloned() else {
            return;
        };
        if s.state == SessionState::Archived {
            return;
        }
        s.health.compactions = s.health.compactions.saturating_add(1);
        s.health.reported_at = Some(self.now);
        let conversation = s.conversation.clone();
        self.put_session(s);
        self.check_renewal(&conversation);
    }

    /// A turn of the session (not a handover) ends, before its result is
    /// written: a completed one is counted and ends any streak of refusals;
    /// one refused for its content counts toward a refusal of the thread
    /// only where it carried messages no earlier refused turn of the streak
    /// carried (a retry of the same message proves nothing of the thread).
    /// Anything else in between ends the streak.
    pub(crate) fn renewal_turn_ended(&mut self, turn: &Turn, result: &TurnResult) -> bool {
        let Some(mut s) = self.state.sessions.get(&turn.session).cloned() else {
            return false;
        };
        let before = s.health.clone();
        let h = &mut s.health;
        let content = h.content_turn.as_ref() == Some(&turn.id)
            && matches!(
                result,
                TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Unavailable,
                    ..
                }
            );
        if h.content_turn.as_ref() == Some(&turn.id) {
            h.content_turn = None;
        }
        if content {
            let fresh = !turn.originals.iter().any(|o| {
                h.content_refused
                    .iter()
                    .any(|(r, _, streak)| *streak && r == o)
            });
            if fresh && !turn.originals.is_empty() {
                h.content_streak = h.content_streak.saturating_add(1);
            }
            for o in &turn.originals {
                match h.content_refused.iter_mut().find(|(r, _, _)| r == o) {
                    Some((_, n, streak)) => {
                        *n = n.saturating_add(1);
                        *streak = true;
                    }
                    None => h.content_refused.push((o.clone(), 1, true)),
                }
                if !h.content_retained.contains(o) {
                    h.content_retained.push(o.clone());
                }
            }
            if h.content_streak >= CONTENT_THREAD && h.thread_refused.is_none() {
                h.thread_refused = Some(format!(
                    "{} different messages in a row were refused before any work as their content",
                    h.content_streak
                ));
            }
        } else {
            h.content_streak = 0;
            for (_, _, streak) in &mut h.content_refused {
                *streak = false;
            }
            // Whatever this attempt ended in, its messages are no longer
            // retained for their content.
            h.content_retained.retain(|o| !turn.originals.contains(o));
            if matches!(result, TurnResult::Completed { .. }) {
                h.turns = h.turns.saturating_add(1);
                h.thread_refused = None;
                // Only what this turn carried settled: another message's
                // count stays until it settles (review r2 of #1838).
                h.content_refused
                    .retain(|(o, _, _)| !turn.originals.contains(o));
            }
        }
        if *h == before {
            return content;
        }
        let conversation = s.conversation.clone();
        self.put_session(s);
        self.check_renewal(&conversation);
        content
    }

    /// This message was refused for its content often enough in this
    /// session: it is kept for the human, not sent again by itself.
    pub(crate) fn content_exhausted(&self, sid: &SessionId, oid: &OriginalId) -> bool {
        self.state.sessions.get(sid).is_some_and(|s| {
            s.health
                .content_refused
                .iter()
                .any(|(o, n, _)| o == oid && *n >= CONTENT_REFUSALS)
        })
    }

    /// Completed turns of each session, from the stored turns: an open
    /// derives them again, so a store of an earlier release (no count) or a
    /// rollback in between counts what it served (#1822 review).
    pub(crate) fn recount_served(&mut self) {
        let mut served: BTreeMap<SessionId, u32> = BTreeMap::new();
        for t in self.state.turns.values() {
            if !t.handover
                && matches!(
                    t.state,
                    TurnState::Finished {
                        result: TurnResult::Completed { .. },
                        ..
                    }
                )
            {
                *served.entry(t.session.clone()).or_default() += 1;
            }
        }
        let stale: Vec<_> = self
            .state
            .sessions
            .values()
            .filter(|s| s.state != SessionState::Archived)
            .filter(|s| served.get(&s.id).copied().unwrap_or(0) != s.health.turns)
            .cloned()
            .collect();
        for mut s in stale {
            s.health.turns = served.get(&s.id).copied().unwrap_or(0);
            self.put_session(s);
        }
    }

    /// The policy, applied to the conversation's current session: a warning
    /// once per approach, a renewal due once a threshold is reached, unless
    /// the limit on renewals in a row holds it.
    pub(crate) fn check_renewal(&mut self, conversation: &ConversationId) {
        let Some(mut conv) = self.state.conversations.get(conversation).cloned() else {
            return;
        };
        let Some(mut s) = conv
            .session
            .as_ref()
            .and_then(|sid| self.state.sessions.get(sid))
            .cloned()
        else {
            return;
        };
        let t = self.config.renewal.of(s.harness.as_str()).clone();
        if !t.enabled || s.state == SessionState::Archived {
            return;
        }
        let a = assess(&s.health, &t);
        let postponed = !a.refusal
            && s.health
                .postponed_until
                .is_some_and(|until| s.health.turns < until);
        let pending = conv.renewal.as_ref().filter(|r| r.session == s.id);
        if let Some(reason) = a.due.clone().filter(|_| !postponed) {
            if pending.is_some() {
                return;
            }
            if let Some(why) = self.renewal_limit(&conv, &s.health, &t, a.refusal) {
                if conv.renewal_stalled.is_none() && why.1 {
                    conv.renewal_stalled = Some(why.0.clone());
                    self.put_conversation(conv);
                    self.notice_home(
                        conversation,
                        Vec::new(),
                        format!(
                            "Automatic session renewal stopped: {}. The session stays as it is ({reason}). Send /renew to renew it anyway.",
                            why.0
                        ),
                    );
                }
                return;
            }
            conv.renewal = Some(Renewal {
                reason,
                by: Author::Core,
                at: self.now,
                session: s.id.clone(),
                automatic: true,
                refusal: a.refusal,
                turn: None,
                handover: None,
                failed: None,
                release: Vec::new(),
            });
            self.put_conversation(conv);
            return;
        }
        if a.due.is_some() {
            return;
        }
        match a.soon.filter(|_| !postponed) {
            Some((reason, when)) if s.health.warned.is_none() => {
                let once = s.health.postponed_until.is_none();
                let (being, human) = if once {
                    (
                        " To postpone it once, call the `renew` tool with `later: true`.",
                        " Send /renew to renew now, or /renew later to postpone it once.",
                    )
                } else {
                    (
                        " It was postponed once already.",
                        " Send /renew to renew now; it was postponed once already.",
                    )
                };
                s.health.warned = Some(reason.clone());
                s.health.warn_being = Some(format!(
                    "[Gateway notice: a renewal of this native session is coming {when}: {reason}. Before it, finish or park your work, keep durable lessons in your memory (DMK), and tell the humans and daimons what needs coordinating. You will write a continuity handover first; the new session starts from it.{being}]"
                ));
                s.health.warn_turn = None;
                self.put_session(s);
                self.notice_home(
                    conversation,
                    Vec::new(),
                    format!("Session renewal coming {when}: {reason}.{human}"),
                );
            }
            // The signal receded (a compaction, say): the next approach is
            // warned again.
            None if s.health.warned.is_some() && !postponed => {
                s.health.warned = None;
                s.health.warn_being = None;
                s.health.warn_turn = None;
                self.put_session(s);
            }
            _ => {}
        }
    }

    /// Why the policy may not renew this session now, and whether that is a
    /// stall to tell the human (false: it only waits for served turns). A
    /// session must serve `min_turns` completed turns (one for a refusal of
    /// the thread), so a renewed session the provider refuses too is shown,
    /// not renewed again; and at most `max_automatic` automatic renewals
    /// happen within `window_ms`.
    fn renewal_limit(
        &self,
        conv: &Conversation,
        h: &SessionHealth,
        t: &RenewalThresholds,
        refusal: bool,
    ) -> Option<(String, bool)> {
        let recent = conv
            .renewals
            .iter()
            .filter(|at| at.plus(t.window_ms) > self.now)
            .count();
        if recent >= t.max_automatic as usize {
            let hours = t.window_ms / (60 * 60 * 1000);
            return Some((
                format!("{recent} automatic renewals within {hours} hours"),
                true,
            ));
        }
        let needed = if refusal { 1 } else { t.min_turns.max(1) };
        if h.turns < needed {
            // A renewed session that the provider refuses before it served
            // anything: renewing again would loop.
            let stall = refusal && !conv.renewals.is_empty();
            return Some((
                "the provider refuses the new session too, before it served a turn".into(),
                stall,
            ));
        }
        None
    }

    /// The warning the conversation reads in this turn's prompt, if any. It
    /// stays until this turn commits (`warning_committed`): a turn refused or
    /// withdrawn before gives it to the next one.
    pub(crate) fn take_warning(&mut self, sid: &SessionId, turn: &TurnId) -> Option<String> {
        let mut s = self.state.sessions.get(sid).cloned()?;
        let text = s.health.warn_being.clone()?;
        if s.health.warn_turn.as_ref() != Some(turn) {
            s.health.warn_turn = Some(turn.clone());
            self.put_session(s);
        }
        Some(text)
    }

    /// The turn that carried the warning reached the harness: it is given.
    pub(crate) fn warning_committed(&mut self, sid: &SessionId, turn: &TurnId) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned()
            && s.health.warn_turn.as_ref() == Some(turn)
        {
            s.health.warn_turn = None;
            s.health.warn_being = None;
            self.put_session(s);
        }
    }

    /// The turn that carried the warning ended before it reached the
    /// harness: the next turn carries it.
    pub(crate) fn warning_not_given(&mut self, sid: &SessionId, turn: &TurnId) {
        if let Some(mut s) = self.state.sessions.get(sid).cloned()
            && s.health.warn_turn.as_ref() == Some(turn)
        {
            s.health.warn_turn = None;
            self.put_session(s);
        }
    }

    /// The conversation is at rest in an open session (no turn, its worker
    /// ready, nothing left of the last turn, no stop and no hold): a renewal
    /// that is due runs its handover turn, and one whose handover is over
    /// renews the session. True when it took the rest: nothing else starts
    /// now.
    pub(crate) fn renewal_at_rest(&mut self, conv: &Conversation, sid: &SessionId) -> bool {
        let Some(mut r) = conv.renewal.clone() else {
            return false;
        };
        if &r.session != sid {
            let mut c = conv.clone();
            c.renewal = None;
            self.put_conversation(c);
            return false;
        }
        // A stop or a hold keeps everything as it is, a written handover
        // too, until it is released (#1822 review).
        if conv.stop.is_some() || self.held(&conv.id, sid) {
            return false;
        }
        if r.ready() {
            if self.at_rest(conv).is_ok() && !self.may_run(&conv.id) {
                self.finish_renewal(conv.clone(), r);
            }
            return true;
        }
        // A handover turn that is over without a result for the renewal (it
        // never committed, or was stopped): it runs again now.
        r.turn = None;
        self.start_handover(conv, sid, r);
        true
    }

    /// The session cannot serve (fenced): a due renewal whose handover has
    /// not started renews it at once, from the core's seed, unless a stop
    /// or a hold keeps it.
    pub(crate) fn renewal_unserved(&mut self, conv: &Conversation, sid: &SessionId) {
        let Some(mut r) = conv.renewal.clone().filter(|r| &r.session == sid) else {
            return;
        };
        let fenced = self
            .state
            .sessions
            .get(sid)
            .is_some_and(|s| matches!(s.state, SessionState::Fenced { .. }));
        if !fenced
            || r.turn.is_some()
            || conv.stop.is_some()
            || self.held(&conv.id, sid)
            || self.at_rest(conv).is_err()
            || self.may_run(&conv.id)
        {
            return;
        }
        if r.failed.is_none() && r.handover.is_none() {
            r.failed = Some("the native session does not serve".into());
        }
        self.finish_renewal(conv.clone(), r);
    }

    fn start_handover(&mut self, conv: &Conversation, sid: &SessionId, mut r: Renewal) {
        let turn = TurnId::new(self.next_id("t"));
        // A turn of the core's own: no original is behind it, and its answer
        // is delivered to nobody.
        let input = TurnInput {
            original: OriginalId::new(format!("{turn}-handover")),
            attempt: AttemptId::new(format!("{turn}-handover")),
            author: "core".into(),
            place: None,
            surface: None,
            kind: InputKind::Text,
            text: handover_prompt(&r.reason),
            attachments: Vec::new(),
        };
        self.put_turn(Turn {
            id: turn.clone(),
            session: sid.clone(),
            conversation: conv.id.clone(),
            // A turn of no originals, marked: the mark stores it under its
            // own document kind (`handover_turn`), which an earlier release
            // does not load, and a bundle carries it so.
            kind: TurnKind::Originals,
            originals: Vec::new(),
            state: TurnState::Preparing,
            started_at: self.now,
            deadline: self.now.plus(self.config.prepare_deadline_ms),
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
            handover: true,
        });
        r.turn = Some(turn.clone());
        let mut c = conv.clone();
        c.renewal = Some(r);
        self.put_conversation(c);
        // Its own notice is the handover prompt.
        if let Some(mut s) = self.state.sessions.get(sid).cloned()
            && (s.health.warn_being.is_some() || s.health.warn_turn.is_some())
        {
            s.health.warn_being = None;
            s.health.warn_turn = None;
            self.put_session(s);
        }
        // A human message that waits is told why (#1822 review).
        let waiting: Vec<OriginalId> = self
            .state
            .idx
            .queued
            .get(&conv.id)
            .into_iter()
            .flatten()
            .filter(|o| {
                self.state
                    .originals
                    .get(*o)
                    .is_some_and(|o| o.author.is_human())
            })
            .cloned()
            .collect();
        if !waiting.is_empty() {
            let minutes = self.config.renewal.handover_max_ms.div_ceil(60_000);
            self.notice_home(
                &conv.id,
                waiting,
                format!(
                    "Your message waits for the session renewal: the conversation writes its handover first (at most {minutes} minutes), and the new session takes your message."
                ),
            );
        }
        self.emit(EventKind::TurnStarted {
            turn: turn.clone(),
            conversation: conv.id.clone(),
        });
        // A compaction's record goes to the handover turn as to any prompt
        // (#1810).
        let continuity = self.continuity_due(sid).map(|(at, block)| {
            self.links.entry(sid.clone()).or_default().reseed = Some((turn.clone(), at));
            block
        });
        self.send(
            sid,
            Request::Prepare {
                turn,
                inputs: vec![input],
                continuity,
            },
        );
    }

    /// The handover turn ended: its text is the handover, or the core's seed
    /// stands in, with the reason. Stopped by the human or a hold, it runs
    /// again at the next rest.
    pub(crate) fn handover_ended(&mut self, turn: &Turn, result: Option<&TurnResult>) {
        let Some(mut conv) = self.state.conversations.get(&turn.conversation).cloned() else {
            return;
        };
        let Some(r) = conv
            .renewal
            .as_mut()
            .filter(|r| r.turn.as_ref() == Some(&turn.id))
        else {
            return;
        };
        let stopped = matches!(
            turn.interrupt_requested,
            Some((_, InterruptReason::Human | InterruptReason::Hold))
        );
        match result {
            None => r.turn = None,
            Some(TurnResult::Interrupted { .. }) if stopped => r.turn = None,
            Some(TurnResult::Completed { parts, .. }) => {
                let text = parts
                    .iter()
                    .map(|p| p.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if text.is_empty() {
                    r.failed = Some("the handover turn wrote nothing".into());
                } else {
                    r.handover = Some(bounded(&text, HANDOVER_MAX_BYTES));
                }
            }
            Some(TurnResult::RefusedBeforeWork { reason, .. }) => {
                let why = match reason {
                    RefusalReason::Quota => "a quota",
                    RefusalReason::Busy => "the harness was busy",
                    RefusalReason::Unavailable => "the provider refused it",
                };
                r.failed = Some(format!("the handover turn was refused: {why}"));
            }
            Some(TurnResult::Interrupted { cause, .. }) => {
                r.failed = Some(match (cause, turn.interrupt_requested) {
                    (_, Some((_, InterruptReason::Deadline))) => {
                        "the handover turn took too long".into()
                    }
                    (InterruptCause::QuotaAfterWork { .. }, _) => {
                        "the quota ran out during the handover turn".into()
                    }
                    _ => "the handover turn was cut".into(),
                });
            }
            Some(TurnResult::Uncertain) => {
                r.failed = Some("the handover turn's outcome is unknown".into());
            }
        }
        self.put_conversation(conv);
    }

    /// A handover turn that runs past the policy's bound is stopped: the
    /// core's seed stands in.
    pub(crate) fn handover_overdue(&self, t: &Turn) -> bool {
        t.handover
            && t.state == TurnState::Running
            && t.started_at.plus(self.config.renewal.handover_max_ms) <= self.now
    }

    /// The goal ran before the renewal and nothing holds it: its last step
    /// (handover turns aside) was a continuation that completed, or a resume
    /// was armed already. A goal whose step waits for a human,
    /// reconciliation or a quota reset keeps waiting (#1822 review).
    fn goal_was_running(&self, conversation: &ConversationId) -> bool {
        let active = self
            .state
            .goals
            .get(conversation)
            .is_some_and(|g| g.status == GoalStatus::Active);
        if !active {
            return false;
        }
        if self.resume.contains_key(conversation) {
            return true;
        }
        let last = self
            .state
            .turns
            .values()
            .filter(|t| &t.conversation == conversation)
            .filter(|t| !t.handover && t.state != TurnState::Withdrawn)
            .max_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
        last.is_some_and(|t| {
            matches!(t.kind, TurnKind::Continuation { .. })
                && matches!(
                    t.state,
                    TurnState::Finished {
                        result: TurnResult::Completed { .. },
                        ..
                    }
                )
        })
    }

    fn finish_renewal(&mut self, mut conv: Conversation, r: Renewal) {
        let previous = conv
            .session
            .as_ref()
            .and_then(|sid| self.state.sessions.get(sid))
            .and_then(|s| s.native_session.clone())
            .unwrap_or_else(|| "unknown".into());
        let record = self.renewal_record(&conv.id);
        let seed = renewal_seed(
            &previous,
            &r.reason,
            r.handover.as_deref(),
            r.failed.as_deref(),
            record.as_deref(),
        );
        let note = match (&r.handover, &r.failed) {
            (Some(_), _) => " It starts from a handover the conversation wrote.".to_string(),
            (None, Some(why)) => format!(
                " No handover could be written ({why}); it starts from the core's continuity seed."
            ),
            (None, None) => String::new(),
        };
        let id = conv.id.clone();
        let resume = self.goal_was_running(&id);
        // What the old session retains for its content now, before it goes.
        let refused: Vec<OriginalId> = conv
            .session
            .as_ref()
            .and_then(|sid| self.state.sessions.get(sid))
            .map(|s| s.health.content_retained.clone())
            .unwrap_or_default();
        // The held messages the human released when they asked, still held.
        let held: Vec<OriginalId> = r
            .release
            .iter()
            .filter(|o| self.state.originals.get(*o).is_some_and(is_held))
            .cloned()
            .collect();
        conv.renewal = None;
        conv.renewal_stalled = None;
        if r.automatic {
            let window = self
                .config
                .renewal
                .of(conv.harness.as_ref().map_or("", |h| h.as_str()))
                .window_ms;
            let now = self.now;
            conv.renewals.retain(|at| at.plus(window) > now);
            conv.renewals.push(now);
        }
        let handover = r.handover.is_some();
        // A message held after its refusals goes to the new session only
        // where the human released it when asking, and they are told so.
        let note = if held.is_empty() {
            note
        } else {
            format!(
                "{note} {} held after the provider's refusals {} sent again in the new session.",
                plural(held.len(), "message", "messages"),
                if held.len() == 1 { "is" } else { "are" }
            )
        };
        self.renew_now(conv, r.by, r.reason, Some(seed), Some(note), handover);
        // What the refusing thread retains for its content goes to the new
        // session now; any other retry keeps its time (a quota's reset
        // always), and what is held stays held unless the human released it
        // (reviews r2 and r3 of #1838).
        let mut again: Vec<OriginalId> = Vec::new();
        if r.refusal {
            again.extend(
                refused
                    .iter()
                    .filter(|o| self.state.idx.retained.contains(*o))
                    .filter(|o| {
                        self.state.originals.get(*o).is_some_and(|o| {
                            o.conversation == id
                                && matches!(
                                    o.phase,
                                    Phase::RetainedUnsent {
                                        reason: RefusalReason::Unavailable,
                                        ..
                                    }
                                )
                        })
                    })
                    .cloned(),
            );
        }
        again.extend(held);
        for oid in again {
            self.force_phase(&oid, Phase::Queued);
        }
        // No stop hook outlives the old session: a goal that was running is
        // resumed here, one that waits keeps waiting.
        if resume {
            self.arm_resume(&id);
        }
    }

    /// The conversation's messages held after the provider refused them for
    /// their content too often (`retry_at` never), oldest first.
    pub(crate) fn held_originals(&self, conversation: &ConversationId) -> Vec<OriginalId> {
        self.state
            .originals
            .values()
            .filter(|o| &o.conversation == conversation && is_held(o))
            .map(|o| o.id.clone())
            .collect()
    }

    /// The human lets the messages held after the provider's refusals go
    /// unsent (`/dismiss`): they are settled, never sent, and a goal they
    /// kept waiting goes on. The human is told either way.
    pub fn dismiss_held(
        &mut self,
        now: Timestamp,
        conversation: &ConversationId,
        by: &Author,
    ) -> Result<(), CoreError> {
        self.run(now, |core| {
            core.conversation(conversation)?;
            core.outside_input(conversation, by);
            let held = core.held_originals(conversation);
            let text = if held.is_empty() {
                "Nothing to dismiss: no message is held after the provider's refusals.".to_string()
            } else {
                for oid in &held {
                    core.force_phase(
                        oid,
                        Phase::Resolved {
                            action: crate::model::ResolveAction::Dismissed,
                        },
                    );
                }
                core.arm_resume(conversation);
                format!(
                    "Dismissed: {} held after the provider's refusals {} not sent. The conversation goes on without {}.",
                    plural(held.len(), "message", "messages"),
                    if held.len() == 1 { "is" } else { "are" },
                    if held.len() == 1 { "it" } else { "them" }
                )
            };
            core.notice_home(conversation, held, text);
            Ok(())
        })
    }

    /// Renews the session now: a new one at the next revision with this seed,
    /// the old one archived, the human told, the renewal journaled.
    pub(crate) fn renew_now(
        &mut self,
        conv: Conversation,
        by: Author,
        reason: String,
        seed: Option<String>,
        note: Option<String>,
        handover: bool,
    ) -> SessionId {
        let conversation = conv.id.clone();
        let previous = conv.session.clone().unwrap_or_else(|| SessionId::new(""));
        let harness = conv
            .harness
            .clone()
            .unwrap_or_else(|| crate::ids::HarnessName::new(""));
        let sid = self.open_session(conv, harness, seed);
        let note = note.unwrap_or_default();
        self.notice_home(
            &conversation,
            Vec::new(),
            format!(
                "Session renewed: this conversation continues in a new native session on the same harness; the previous one is archived read-only.{note} Reason: {reason}"
            ),
        );
        self.emit(EventKind::SessionRenewed {
            conversation,
            previous,
            session: sid.clone(),
            by,
            reason,
            handover,
        });
        sid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health() -> SessionHealth {
        SessionHealth {
            turns: 5,
            ..SessionHealth::default()
        }
    }

    #[test]
    fn overrides_apply_per_harness_over_the_defaults() {
        let mut by = BTreeMap::new();
        by.insert(
            "*".to_string(),
            RenewalOverrides {
                warn_turns: Some(5),
                handover_max_ms: Some(60_000),
                ..RenewalOverrides::default()
            },
        );
        by.insert(
            "beta".to_string(),
            RenewalOverrides {
                max_compactions: Some(0),
                ..RenewalOverrides::default()
            },
        );
        let p = RenewalOverrides::policy(&by);
        assert_eq!(p.handover_max_ms, 60_000);
        assert_eq!(p.of("alpha").warn_turns, 5);
        assert_eq!(p.of("alpha").max_compactions, Some(3));
        assert_eq!(p.of("beta").max_compactions, None);
        assert_eq!(p.of("beta").warn_turns, 5);
        assert_eq!(p.of("beta").min_turns, 3);
        assert_eq!(p.of("beta").max_automatic, 3);
    }

    #[test]
    fn compactions_warn_one_before_and_are_due_at_the_threshold() {
        let t = RenewalThresholds::default();
        let mut h = health();
        h.compactions = 1;
        assert_eq!(assess(&h, &t), Assessment::default());
        h.compactions = 2;
        let a = assess(&h, &t);
        assert!(a.due.is_none() && a.soon.is_some(), "{a:?}");
        h.compactions = 3;
        assert!(assess(&h, &t).due.is_some());
    }

    #[test]
    fn resume_bytes_are_projected_from_their_growth() {
        let t = RenewalThresholds::default();
        let mut h = health();
        let mb = 1024 * 1024;
        h.resume_bytes = Some(30 * mb);
        h.resume_at = 5;
        h.resume_before = Some((24 * mb, 3)); // 3 MiB a turn: 6 turns left
        assert!(assess(&h, &t).soon.is_none());
        h.resume_bytes = Some(40 * mb); // 8 MiB a turn: 1 turn left
        assert_eq!(
            assess(&h, &t).soon.map(|(_, when)| when).as_deref(),
            Some("within a turn")
        );
        // Inside the band, whatever the growth.
        h.resume_before = None;
        h.resume_bytes = Some(39 * mb);
        assert_eq!(assess(&h, &t).soon.map(|(_, w)| w).as_deref(), Some("soon"));
        h.resume_bytes = Some(48 * mb);
        assert!(assess(&h, &t).due.is_some());
    }

    #[test]
    fn the_context_is_due_when_it_stays_near_its_window() {
        let t = RenewalThresholds::default();
        let mut h = health();
        h.context_tokens = Some(950);
        h.context_window = Some(1000);
        h.near_window = 1;
        assert_eq!(
            assess(&h, &t).soon.map(|(_, w)| w).as_deref(),
            Some("in about 2 turns")
        );
        h.near_window = 3;
        assert!(assess(&h, &t).due.is_some());
    }

    #[test]
    fn a_refused_thread_is_due_at_once_and_marked() {
        let mut h = health();
        h.thread_refused = Some("flagged".into());
        let a = assess(&h, &RenewalThresholds::default());
        assert!(a.refusal && a.due.is_some_and(|d| d.contains("flagged")));
        let off = RenewalThresholds {
            thread_refusal: false,
            ..RenewalThresholds::default()
        };
        assert!(assess(&h, &off).due.is_none());
    }

    #[test]
    fn the_seed_carries_the_handover_or_says_why_not() {
        let s = renewal_seed("n1", "r", Some("state"), None, None);
        assert!(
            s.starts_with("Continuity seed: this conversation continues from native session n1")
        );
        assert!(
            s.contains("[Handover you wrote before the renewal]\nstate\n[End of the handover]")
        );
        let s = renewal_seed(
            "n1",
            "r",
            None,
            Some("refused"),
            Some("- human:1 wrote: hi"),
        );
        assert!(s.contains("No handover could be written (refused)"));
        assert!(s.ends_with(&format!(
            "{RECORD_OPEN}\n- human:1 wrote: hi\n{RECORD_CLOSE}"
        )));
        let long = "é".repeat(HANDOVER_MAX_BYTES);
        let b = bounded(&long, HANDOVER_MAX_BYTES);
        assert!(b.len() < HANDOVER_MAX_BYTES + 64 && b.contains("left out"));
    }
}
