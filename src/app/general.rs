//! The general conversation's harness-neutral integrator layer.
//!
//! Integrator duties (heartbeat attention with its mailbox offers, workflow,
//! routed and Live returns) are expressed as one delivery to the general
//! conversation's current native session. The sink depends on the harness
//! selected by `interaction.general_harness`:
//!
//! - Codex (default): a native tool output into the idle thread, or a steer
//!   into its running turn (`workflows::deliver`).
//! - Claude: one attributed next-turn input of the general's native session,
//!   queued behind the running turn and journaled in `general_deliveries`
//!   (`foreground::run_general_delivery`).
//!
//! Both keep the reservation's idempotency key and its no-replay rule: an
//! attempt that may have reached the native session is never sent again.
use super::*;

/// The Claude worker serving the general conversation, if it is selected.
pub(super) fn claude(
    shared: &AppShared,
    key: SessionKey,
) -> Option<&crate::interaction::ForegroundConfig> {
    shared.config.interaction.as_ref()?.general_claude(key)
}

/// A Gateway alert for the daimon (topic_failure_alerts): one attributed
/// delivery of the general's native session per (kind, source), queued behind
/// its running turn. A known-unsent delivery is queued again at most three
/// times; one that may have reached the native session is never resent.
/// Returns true once the delivery is settled and needs no further attempt.
pub(super) fn deliver_alert(
    app: &App,
    entry: SessionKey,
    kind: &str,
    source: &str,
    body: &str,
) -> Result<()> {
    app.shared.engine_flag.admit(
        entry,
        crate::engine_flag::EntryPoint::Alert,
        crate::engine_flag::IngressKind::Return,
        &format!("alert:{kind}:{source}"),
        || serde_json::json!({ "kind": kind, "source": source, "text": body }),
    )
}
