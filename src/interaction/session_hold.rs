//! Typed, model-free conditions for a retained local handoff.
use chrono::{DateTime, Utc};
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
        let HoldStart::All { all } = hold.start else {
            panic!("one condition only")
        };
        assert_eq!(all.len(), 4);
        assert_eq!(
            all[3],
            HoldCondition::Idle {
                idle: HoldIdle::Target
            }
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
}
