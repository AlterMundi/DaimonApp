//! Consult-only arbiter topics (for example SabioGPT and SabioClaude).
//!
//! An arbiter works like an ordinary topic (its full native tools) for one
//! bounded turn per consultation. The Gateway enforces, independently of any
//! prompt: a single answer per request, a forced visible handoff, no goal or
//! loop control and no onward requests from the arbiter topic, and an optional
//! turn time cap. Reason/evidence, per-caller daily/weekly quotas and token
//! caps are optional owner limits (absent means none).
use anyhow::{Result, ensure};
use chrono::{DateTime, Datelike, TimeDelta, TimeZone, Utc};
use serde::{Deserialize, Serialize};

pub(crate) const MAX_REASON_BYTES: usize = 2000;
pub(crate) const MAX_EVIDENCE_ITEMS: usize = 16;
pub(crate) const MAX_EVIDENCE_ITEM_BYTES: usize = 2000;
/// The local handoff text bound is 16000 bytes; roughly four bytes per token.
pub(crate) const MAX_TOKEN_CAP: u32 = 4000;
/// Upper bound of an owner-configured arbiter turn time cap.
pub(crate) const MAX_TURN_MINUTES: u32 = 240;
/// A quota-held consultation waits at most this long after its window opens.
pub(crate) const QUOTA_HOLD_GRACE_HOURS: i64 = 24;
pub(crate) const TRUNCATION_MARKER: &str =
    "\n\n[Gateway: answer truncated at this consultation's token cap]";

/// Owner configuration for one consult-only topic. Every limit is per topic
/// and optional: an absent limit does not apply.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArbiterTopic {
    /// Configured or enrolled target topic in the interaction chat.
    pub topic_id: i64,
    /// Consultations one caller topic may charge per UTC day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_requests_per_caller: Option<u32>,
    /// Consultations one caller topic may charge per ISO week (Monday 00:00 UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_requests_per_caller: Option<u32>,
    /// Estimated tokens of the composed request (reason, evidence and question).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_request_tokens: Option<u32>,
    /// Estimated tokens of the single answer returned to the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_answer_tokens: Option<u32>,
    /// Require a reason and 1-16 evidence items on every consultation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_reason_and_evidence: bool,
    /// Wall-clock cap of one arbiter turn; the Gateway stops the turn at the
    /// cap exactly like a paired stop order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turn_minutes: Option<u32>,
}

impl ArbiterTopic {
    pub(crate) fn validate(&self) -> Result<()> {
        let tokens = |cap: Option<u32>| cap.is_none_or(|cap| (1..=MAX_TOKEN_CAP).contains(&cap));
        let quotas = match (
            self.daily_requests_per_caller,
            self.weekly_requests_per_caller,
        ) {
            (None, None) => true,
            (Some(daily), Some(weekly)) => {
                (1..=1000).contains(&daily) && (daily..=7000).contains(&weekly)
            }
            _ => false,
        };
        ensure!(
            self.topic_id > 0
                && quotas
                && tokens(self.max_request_tokens)
                && tokens(self.max_answer_tokens)
                && self
                    .max_turn_minutes
                    .is_none_or(|minutes| (1..=MAX_TURN_MINUTES).contains(&minutes)),
            "Invalid arbiter topic limits"
        );
        Ok(())
    }

    /// Both quota windows, when the owner configured them.
    pub(crate) fn quotas(&self) -> Option<(u32, u32)> {
        self.daily_requests_per_caller
            .zip(self.weekly_requests_per_caller)
    }
}

/// Caller-supplied justification, retained verbatim in the usage log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ArbiterRequest {
    pub reason: String,
    pub evidence: Vec<String>,
}

impl ArbiterRequest {
    /// Missing, blank or oversized reason/evidence is rejected, never repaired.
    #[cfg(test)]
    pub(crate) fn new(reason: Option<&str>, evidence: Option<&[String]>) -> Result<Self> {
        Self::with_policy(reason, evidence, true)
    }

    /// Reason and evidence are optional unless `required`; whatever is given
    /// is still bounded and never repaired.
    pub(crate) fn with_policy(
        reason: Option<&str>,
        evidence: Option<&[String]>,
        required: bool,
    ) -> Result<Self> {
        let reason = reason.map(str::trim).unwrap_or_default();
        ensure!(
            (!required || !reason.is_empty()) && reason.len() <= MAX_REASON_BYTES,
            "An arbiter consultation requires a reason of at most {MAX_REASON_BYTES} bytes"
        );
        let evidence: Vec<String> = evidence
            .unwrap_or_default()
            .iter()
            .map(|item| item.trim().to_owned())
            .collect();
        let count = if required { 1 } else { 0 }..=MAX_EVIDENCE_ITEMS;
        ensure!(
            count.contains(&evidence.len())
                && evidence
                    .iter()
                    .all(|item| !item.is_empty() && item.len() <= MAX_EVIDENCE_ITEM_BYTES),
            "An arbiter consultation requires 1 to {MAX_EVIDENCE_ITEMS} non-empty evidence items of at most {MAX_EVIDENCE_ITEM_BYTES} bytes"
        );
        Ok(Self {
            reason: reason.to_owned(),
            evidence,
        })
    }

    /// The exact text handed to the arbiter and shown in both topics.
    pub(crate) fn compose(&self, question: &str) -> String {
        let mut text = String::from("[Arbiter consultation]");
        if !self.reason.is_empty() {
            text.push_str("\nReason: ");
            text.push_str(&self.reason);
        }
        if !self.evidence.is_empty() {
            text.push_str("\nEvidence:");
        }
        for item in &self.evidence {
            text.push_str("\n- ");
            text.push_str(item);
        }
        text.push_str("\n\nQuestion:\n");
        text.push_str(question.trim());
        text
    }
}

/// Deterministic approximation: one token per four characters, rounded up.
pub(crate) fn estimate_tokens(text: &str) -> u32 {
    u32::try_from(text.chars().count().div_ceil(4)).unwrap_or(u32::MAX)
}

/// Bound an answer to the cap; the marker states the cut explicitly.
pub(crate) fn truncate_to_tokens(text: &str, max_tokens: Option<u32>) -> (String, bool) {
    let Some(max_tokens) = max_tokens.filter(|cap| estimate_tokens(text) > *cap) else {
        return (text.to_owned(), false);
    };
    let keep = usize::try_from(max_tokens)
        .unwrap_or(usize::MAX)
        .saturating_mul(4);
    let mut kept: String = text.chars().take(keep).collect();
    kept.push_str(TRUNCATION_MARKER);
    (kept, true)
}

/// Native goal or loop commands cannot reach a consult-only topic.
pub(crate) fn refused_control(text: &str) -> bool {
    let text = text.trim_start();
    ["/goal", "/loop"].iter().any(|command| {
        text.strip_prefix(command)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

pub(crate) fn day_start(at: DateTime<Utc>) -> DateTime<Utc> {
    Utc.from_utc_datetime(&at.date_naive().and_hms_opt(0, 0, 0).expect("midnight"))
}

pub(crate) fn week_start(at: DateTime<Utc>) -> DateTime<Utc> {
    day_start(at) - TimeDelta::days(i64::from(at.weekday().num_days_from_monday()))
}

/// The time to charge a new consultation: now when both windows have room,
/// otherwise the first later UTC day start with room in its day and week.
/// None when no slot opens before the seven-day hold limit.
/// `count(from, until)` returns the caller's charged consultations in [from, until).
pub(crate) fn quota_slot(
    now: DateTime<Utc>,
    policy: &ArbiterTopic,
    mut count: impl FnMut(DateTime<Utc>, DateTime<Utc>) -> Result<u32>,
) -> Result<Option<DateTime<Utc>>> {
    let Some((daily, weekly)) = policy.quotas() else {
        return Ok(Some(now));
    };
    let horizon = now + TimeDelta::days(7) - TimeDelta::minutes(1);
    let today = day_start(now);
    let candidates = std::iter::once(now).chain((1..=7).map(|days| today + TimeDelta::days(days)));
    for at in candidates.filter(|at| *at < horizon) {
        let day = day_start(at);
        let week = week_start(at);
        if count(day, day + TimeDelta::days(1))? < daily
            && count(week, week + TimeDelta::days(7))? < weekly
        {
            return Ok(Some(at));
        }
    }
    Ok(None)
}

/// Expiry of a quota hold that opens at `slot`, within the seven-day bound.
pub(crate) fn quota_hold_expiry(now: DateTime<Utc>, slot: DateTime<Utc>) -> DateTime<Utc> {
    (slot + TimeDelta::hours(QUOTA_HOLD_GRACE_HOURS)).min(now + TimeDelta::days(7))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(daily: u32, weekly: u32) -> ArbiterTopic {
        ArbiterTopic {
            topic_id: 9,
            daily_requests_per_caller: Some(daily),
            weekly_requests_per_caller: Some(weekly),
            max_request_tokens: Some(100),
            max_answer_tokens: Some(50),
            require_reason_and_evidence: true,
            max_turn_minutes: None,
        }
    }

    fn at(value: &str) -> DateTime<Utc> {
        value.parse().unwrap()
    }

    #[test]
    fn limits_are_validated_per_topic() {
        assert!(policy(2, 5).validate().is_ok());
        assert!(policy(0, 5).validate().is_err());
        assert!(policy(6, 5).validate().is_err());
        let mut tokens = policy(1, 1);
        tokens.max_request_tokens = Some(MAX_TOKEN_CAP + 1);
        assert!(tokens.validate().is_err());
        tokens.max_request_tokens = Some(10);
        tokens.max_answer_tokens = Some(0);
        assert!(tokens.validate().is_err());
        // Every limit is optional; a lone quota window is refused.
        let open = ArbiterTopic {
            topic_id: 9,
            max_turn_minutes: Some(45),
            ..Default::default()
        };
        assert!(open.validate().is_ok());
        assert!(
            ArbiterTopic {
                daily_requests_per_caller: Some(1),
                ..open.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            ArbiterTopic {
                max_turn_minutes: Some(0),
                ..open.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            ArbiterTopic {
                max_turn_minutes: Some(MAX_TURN_MINUTES + 1),
                ..open.clone()
            }
            .validate()
            .is_err()
        );
        let wire: ArbiterTopic = serde_json::from_value(serde_json::json!({
            "topic_id":9,"max_turn_minutes":45
        }))
        .unwrap();
        assert_eq!(wire, open);
        assert_eq!(
            serde_json::to_value(&wire).unwrap(),
            serde_json::json!({"topic_id":9,"max_turn_minutes":45})
        );
        let wire = serde_json::from_value::<ArbiterTopic>(serde_json::json!({
            "topic_id":9,"daily_requests_per_caller":1,"weekly_requests_per_caller":2,
            "max_request_tokens":3,"max_answer_tokens":4,"model":"ignored"
        }));
        assert!(wire.is_err(), "unknown fields are refused");
    }

    #[test]
    fn reason_and_evidence_are_required() {
        let evidence = vec!["test log line".to_owned()];
        assert!(ArbiterRequest::new(None, Some(&evidence)).is_err());
        assert!(ArbiterRequest::new(Some("  "), Some(&evidence)).is_err());
        assert!(ArbiterRequest::new(Some("why"), None).is_err());
        assert!(ArbiterRequest::new(Some("why"), Some(&[])).is_err());
        assert!(ArbiterRequest::new(Some("why"), Some(&[" ".to_owned()])).is_err());
        let too_long = "x".repeat(MAX_REASON_BYTES + 1);
        assert!(ArbiterRequest::new(Some(&too_long), Some(&evidence)).is_err());
        let many = vec!["e".to_owned(); MAX_EVIDENCE_ITEMS + 1];
        assert!(ArbiterRequest::new(Some("why"), Some(&many)).is_err());
        // Optional when the topic does not require them; still bounded.
        let plain = ArbiterRequest::with_policy(None, None, false).unwrap();
        assert_eq!(
            plain.compose(" Q "),
            "[Arbiter consultation]\n\nQuestion:\nQ"
        );
        assert!(ArbiterRequest::with_policy(Some(&too_long), None, false).is_err());
        assert!(ArbiterRequest::with_policy(None, Some(&[" ".to_owned()]), false).is_err());
        let request = ArbiterRequest::new(Some(" why "), Some(&evidence)).unwrap();
        assert_eq!(
            request.compose(" Which design? "),
            "[Arbiter consultation]\nReason: why\nEvidence:\n- test log line\n\nQuestion:\nWhich design?"
        );
    }

    #[test]
    fn tokens_are_estimated_and_answers_truncated_explicitly() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        assert_eq!(estimate_tokens("ññññ"), 1);
        assert_eq!(
            truncate_to_tokens("abcdefgh", Some(2)),
            ("abcdefgh".into(), false)
        );
        assert_eq!(
            truncate_to_tokens("abcdefghij", None),
            ("abcdefghij".into(), false)
        );
        let (cut, truncated) = truncate_to_tokens("abcdefghij", Some(2));
        assert!(truncated);
        assert_eq!(cut, format!("abcdefgh{TRUNCATION_MARKER}"));
    }

    #[test]
    fn goal_and_loop_commands_are_recognized() {
        for refused in [
            "/goal",
            "/goal ship it",
            "  /loop 5m /check",
            "/loop",
            "/goal\nx",
        ] {
            assert!(refused_control(refused), "{refused}");
        }
        for allowed in ["/goals are fine", "/looper", "what is a /goal?", "Question"] {
            assert!(!refused_control(allowed), "{allowed}");
        }
    }

    #[test]
    fn quota_charges_now_or_holds_until_the_first_window_with_room() {
        // Wednesday.
        let now = at("2026-12-02T15:30:00Z");
        assert_eq!(week_start(now), at("2026-11-30T00:00:00Z"));
        let charged = std::cell::RefCell::new(Vec::<DateTime<Utc>>::new());
        let count = |from: DateTime<Utc>, until: DateTime<Utc>| {
            Ok(charged
                .borrow()
                .iter()
                .filter(|t| **t >= from && **t < until)
                .count() as u32)
        };
        let daily_two = policy(2, 3);
        let first = quota_slot(now, &daily_two, count).unwrap().unwrap();
        assert_eq!(first, now);
        charged.borrow_mut().push(first);
        let second = quota_slot(now, &daily_two, count).unwrap().unwrap();
        charged.borrow_mut().push(second);
        // The daily window is full: hold until tomorrow, not drop.
        let held = quota_slot(now, &daily_two, count).unwrap().unwrap();
        assert_eq!(held, at("2026-12-03T00:00:00Z"));
        charged.borrow_mut().push(held);
        // The weekly window is full too: hold until next Monday.
        let next_week = quota_slot(now, &daily_two, count).unwrap().unwrap();
        assert_eq!(next_week, at("2026-12-07T00:00:00Z"));
        assert!(quota_hold_expiry(now, next_week) <= now + TimeDelta::days(7));
        assert!(quota_hold_expiry(now, next_week) > next_week);
        // A backlog beyond the seven-day hold bound is refused, not dropped silently.
        for _ in 0..3 {
            charged.borrow_mut().push(next_week);
        }
        assert_eq!(quota_slot(now, &daily_two, count).unwrap(), None);
        // Without quotas every consultation is charged now.
        let open = ArbiterTopic {
            topic_id: 9,
            ..Default::default()
        };
        assert_eq!(quota_slot(now, &open, count).unwrap(), Some(now));
    }
}
