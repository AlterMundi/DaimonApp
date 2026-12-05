//! Typed, model-free conditions for a retained local handoff.
use anyhow::{Result, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HoldSpec {
    pub start: HoldStart,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum HoldStart {
    All { all: Vec<HoldCondition> },
    Single(HoldCondition),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
/// `Idle` starts only while the target topic has no running turn, so a
/// low-priority request (for example a nightly learning harvest) never steers
/// into work.
pub(crate) enum HoldCondition {
    Time { not_before: DateTime<Utc> },
    Dependency { after_request: AfterRequest },
    Capacity { capacity: HoldCapacity },
    Idle { idle: HoldIdle },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HoldIdle {
    Target,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AfterRequest {
    pub request_id: uuid::Uuid,
    #[serde(default)]
    pub outcome: AfterOutcome,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AfterOutcome {
    #[default]
    Completed,
    Any,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HoldCapacity {
    Target,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HoldPhase {
    Held,
    Released,
    Expired,
    Canceled,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct HoldReceipt {
    pub spec: HoldSpec,
    pub phase: HoldPhase,
    pub held_at: DateTime<Utc>,
    pub settled_at: Option<DateTime<Utc>>,
    pub cancellation_original: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<HeldQuotaBoundary>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct HeldQuotaBoundary {
    pub predecessor: String,
    pub profile: String,
    pub window: String,
    pub reset: DateTime<Utc>,
}

impl HoldSpec {
    pub(crate) fn conditions(&self) -> &[HoldCondition] {
        match &self.start {
            HoldStart::All { all } => all,
            HoldStart::Single(condition) => std::slice::from_ref(condition),
        }
    }

    pub(crate) fn validate(&self, now: DateTime<Utc>) -> Result<()> {
        ensure!(
            self.expires_at > now && self.expires_at - now <= TimeDelta::days(7),
            "The hold must expire within the next seven days"
        );
        ensure!(
            !self.conditions().is_empty(),
            "A hold needs at least one start condition"
        );
        for condition in self.conditions() {
            if let HoldCondition::Time { not_before } = condition {
                ensure!(
                    *not_before < self.expires_at,
                    "The start time must precede the hold expiry"
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deserializes_the_closed_wire_contract() {
        let hold = serde_json::from_value::<HoldSpec>(json!({
            "start":{"all":[
                {"not_before":"2026-11-30T13:00:00Z"},
                {"after_request":{"request_id":"7b572dc3-2e95-4454-8051-46202542d711","outcome":"any"}},
                {"capacity":"target"},
                {"idle":"target"}
            ]},
            "expires_at":"2026-11-30T14:00:00Z"
        })).unwrap();
        assert_eq!(hold.conditions().len(), 4);
        assert_eq!(
            hold.conditions()[3],
            HoldCondition::Idle {
                idle: HoldIdle::Target
            }
        );
        assert!(
            hold.validate("2026-11-30T12:00:00Z".parse().unwrap())
                .is_ok()
        );
        for malformed in [
            json!({"probe":{"command":"ignored"}}),
            json!({"not_before":"2026-11-30T13:00:00Z","capacity":"target"}),
            json!({"all":[{"capacity":"somewhere_else"}]}),
            json!({"idle":"caller"}),
        ] {
            assert!(
                serde_json::from_value::<HoldSpec>(json!({
                    "start":malformed,"expires_at":"2026-11-30T14:00:00Z"
                }))
                .is_err()
            );
        }
    }

    #[test]
    fn validates_finite_start_and_expiry() {
        let now = "2026-11-30T12:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let start = HoldStart::Single(HoldCondition::Time {
            not_before: now + TimeDelta::minutes(3),
        });
        assert!(
            HoldSpec {
                start: start.clone(),
                expires_at: now + TimeDelta::days(7)
            }
            .validate(now)
            .is_ok()
        );
        for expires_at in [now, now + TimeDelta::minutes(3), now + TimeDelta::days(8)] {
            assert!(
                HoldSpec {
                    start: start.clone(),
                    expires_at
                }
                .validate(now)
                .is_err()
            );
        }
        assert!(
            HoldSpec {
                start: HoldStart::All { all: vec![] },
                expires_at: now + TimeDelta::hours(1)
            }
            .validate(now)
            .is_err()
        );
    }
}
