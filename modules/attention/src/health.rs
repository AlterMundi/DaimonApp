//! Health at read time (design §5.7, §9.5): computed from the committed
//! record and the core, not by the tick thread, so a stalled loop cannot
//! hide its own failure.

use daimon_core::Core;
use daimon_core::ids::{ConversationId, Timestamp};
use serde_json::{Value, json};

use crate::config::AttentionConfig;
use crate::driver::MODULE;
use crate::state::Body;

/// A source failing this long is raised.
pub const FAILING_AFTER_MS: u64 = 600_000;

/// The `attention` member of an entry's `/v1/health` for one conversation.
pub fn health(core: &Core, now: Timestamp, config: &AttentionConfig) -> Value {
    let conv = ConversationId::new(&config.conversation);
    let Some(record) = core.module_record(&conv, MODULE) else {
        return json!({"state": "off", "reasons": ["no attention record yet"]});
    };
    let Ok(body) = serde_json::from_value::<Body>(record.body.clone()) else {
        return json!({"state": "degraded", "reasons": ["the attention record cannot be read"]});
    };
    let now = now.0;
    let mut reasons: Vec<String> = Vec::new();
    if now.saturating_sub(body.last_tick_at) > 3 * config.interval_ms {
        reasons.push("tick_stalled".into());
    }
    let mut pending = Value::Null;
    if let Some(b) = &body.pending {
        let found = core.original_by_dedup(&conv, &b.dedup);
        let age = now.saturating_sub(b.admitted_at);
        if age > config.stuck_after_ms {
            // Raised, never dismissed by age (design §9.1).
            reasons.push("attention_unsettled".into());
        }
        if found.is_none() {
            reasons.push("pending_original_missing".into());
        }
        pending = json!({
            "batch": b.id, "dedup": b.dedup, "members": b.members.len(),
            "admitted_at": b.admitted_at, "age_ms": age,
            "original": found.as_ref().map(|(id, _, _)| id.0.clone()),
            "phase": found.as_ref().map(|(_, p, _)| p.name()),
        });
    }
    if !body.unreconciled.is_empty() {
        reasons.push("unreconciled".into());
    }
    if body.unreconciled.len() >= crate::state::MAX_UNRECONCILED {
        // No new batch until some are reconciled (none is forgotten).
        reasons.push("unreconciled_full".into());
    }
    // State or backlog of a source no longer configured: kept until
    // reconciled, never dropped by a configuration change.
    let mut retired: Vec<&String> = body
        .sources
        .keys()
        .chain(body.backlog.iter().map(|o| &o.source))
        .filter(|s| config.source(s).is_none())
        .collect();
    retired.sort();
    retired.dedup();
    for s in retired {
        reasons.push(format!("retired_source:{s}"));
    }
    let mut sources = serde_json::Map::new();
    for sc in &config.sources {
        let st = body.sources.get(&sc.id).cloned().unwrap_or_default();
        let failing = st
            .health
            .failing_since
            .is_some_and(|t| now.saturating_sub(t) > FAILING_AFTER_MS);
        if failing {
            reasons.push(format!("source_failing:{}", sc.id));
        }
        if st.backlog_full || st.gap.is_some() {
            reasons.push(format!("backlog_full:{}", sc.id));
        }
        if st.health.partial.is_some() {
            reasons.push(format!("source_partial:{}", sc.id));
        }
        if st.health.held.is_some() {
            // A member waits: its evidence is not in the content store yet,
            // or it does not fit a batch (review #1855 r2 §3, §4).
            reasons.push(format!("held:{}", sc.id));
        }
        let inbox = crate::inbox::health(sc, &st, now, &mut reasons);
        let oldest = body
            .backlog
            .iter()
            .filter(|o| o.source == sc.id)
            .map(|o| o.observed_at)
            .min();
        sources.insert(
            sc.id.clone(),
            json!({
                "state": if st.health.failures > 0 {
                    "failing"
                } else if st.health.partial.is_some() {
                    "partial"
                } else {
                    "ok"
                },
                "partial": st.health.partial,
                "last_check_at": st.health.last_check_at,
                "last_success_at": st.health.last_success_at,
                "failures": st.health.failures,
                "reason": st.health.reason,
                "held": st.health.held,
                "open_items": st.items.values().filter(|i| i.open).count(),
                "backlog": body.backlog.iter().filter(|o| o.source == sc.id).count(),
                "oldest_backlog_at": oldest,
                "backlog_full": st.backlog_full,
                "gap": st.gap,
                "inbox": inbox,
            }),
        );
    }
    let state = if body.paused {
        "paused"
    } else if !reasons.is_empty() {
        "degraded"
    } else if body.throttled_since.is_some() {
        "throttled"
    } else {
        "healthy"
    };
    json!({
        "state": state,
        "reasons": reasons,
        "paused": body.paused,
        "control_generation": record.control_generation,
        "last_tick_at": body.last_tick_at,
        "last_offer_at": body.last_offer_at,
        "throttled_since": body.throttled_since,
        "wakes_in_window": record.charges.iter()
            .filter(|t| t.0.saturating_add(crate::driver::WAKE_WINDOW_MS) > now).count(),
        "pending": pending,
        "backlog": body.backlog.len(),
        "unreconciled": body.unreconciled,
        "outcomes": body.outcomes,
        "sources": sources,
    })
}
