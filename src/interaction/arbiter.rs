//! Consult-only arbiter topics (for example SabioGPT and SabioClaude).
//!
//! An arbiter works like an ordinary topic (its full native tools) for one
//! bounded turn per consultation. The Gateway enforces, independently of any
//! prompt: a single answer per request, a forced visible handoff, no goal or
//! loop control and no onward requests from the arbiter topic, and an optional
//! turn time cap. Reason/evidence, per-caller daily/weekly quotas and token
//! caps are optional owner limits (absent means none).
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// The local handoff text bound is 16000 bytes; roughly four bytes per token.
pub(crate) const MAX_TOKEN_CAP: u32 = 4000;
/// Upper bound of an owner-configured arbiter turn time cap.
pub(crate) const MAX_TURN_MINUTES: u32 = 240;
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
}
