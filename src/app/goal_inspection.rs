//! Reading the goal of a topic, whoever serves it. Nothing here changes a goal
//! or starts work, and nothing here asks the Gateway's App Server except
//! for a topic that engine still serves (`goals::observe_native`): the goal of
//! a conversation of the new core is that core's own.
use super::*;
use serde_json::json;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalInspection {
    selector: String,
}

/// Goal controls can target the integrating entry itself. This does not enroll
/// that entry as an ordinary routing destination or permit creating new work.
pub(super) fn resolve_goal_target(
    cfg: &crate::interaction::InteractionConfig,
    selector: &str,
) -> Vec<SessionKey> {
    if selector == "self"
        || selector == "general"
        || selector == format!("t{}", cfg.entry().thread_id)
    {
        vec![cfg.entry()]
    } else {
        cfg.resolve(selector)
    }
}

/// Inspect only: a native goal status is never a proxy for current execution.
pub(super) async fn inspect(
    app: &App,
    human: i64,
    args: serde_json::Value,
) -> Result<serde_json::Value> {
    let args: GoalInspection = serde_json::from_value(args)?;
    let cfg = super::routing::profile(&app.shared)?;
    if cfg.human_id != human {
        bail!("Goal inspection owner mismatch");
    }
    let selector = args
        .selector
        .strip_prefix("/self#")
        .or_else(|| args.selector.strip_prefix('#'))
        .unwrap_or(&args.selector);
    let targets = resolve_goal_target(&cfg, selector);
    if targets.len() != 1 {
        return Ok(
            json!({"kind":"clarification_required","selector":args.selector,"candidates":targets,"read_only":true}),
        );
    }
    inspect_target(app, human, targets[0]).await
}

pub(super) async fn inspect_target(
    app: &App,
    human: i64,
    target: SessionKey,
) -> Result<serde_json::Value> {
    inspect_shared(&app.shared, human, target).await
}

/// Shared read-only inspection for the existing controller and portfolio view.
pub(super) async fn inspect_shared(
    shared: &AppShared,
    human: i64,
    target: SessionKey,
) -> Result<serde_json::Value> {
    let binding = shared.store.conversation_request_binding(human, target)?;
    let session = shared
        .store
        .get_session(target)?
        .context("Selected session is unavailable")?;
    if shared.engine_flag.foreign(target)? {
        let pending = shared.store.interactions_pending(target, human)?;
        if shared.store.conversation_request_binding(human, target)? != binding {
            bail!("Selected session changed during inspection");
        }
        return Ok(
            json!({"kind":"goal_inspection","target":target,"label":super::routing::label(shared,target),
            "availability":"new_core","native_thread":session.codex_thread_id,"target_binding":binding,"receiver_busy":session.busy,
            "pending_human_actions":pending,"read_only":true,
            "meaning":"The new core serves this topic and keeps its goal; this Gateway has no record of it. Read it with goal_get and its `conversation`. pending_human_actions counts only what this Gateway retains. No goal change or new turn was requested."}),
        );
    }
    Ok(
        json!({"kind":"goal_inspection","target":target,"label":super::routing::label(shared,target),
            "availability":"not_served","native_thread":session.codex_thread_id,"target_binding":binding,"read_only":true,
            "meaning":"Nobody serves this topic now: the new core does not have it. No goal runs here. Its history stays readable. No goal change or new turn was requested."}),
    )
}
