//! Dispatch the one continuation admitted for each turn a Gateway replacement
//! cut. See `store::rollout_continuation`. Runs in the shared recovery loop.
use super::*;

pub(super) async fn run_due(app: &App) -> Result<()> {
    let cfg = super::routing::profile(&app.shared)?;
    let store = &app.shared.store;
    for id in store.rollout_cuts_due(cfg.human_id)? {
        // A cut Claude writer may still fence its native session. Reuse the
        // terminated-writer proof; the cut original stays uncertain.
        #[cfg(target_os = "linux")]
        if let Some((key, session)) = store.rollout_cut_session(&id, cfg.human_id)?
            && let Some((crate::interaction::ForegroundEngine::Claude, worker)) =
                super::routing::portable_topic(&app.shared, key)
            && let Some(resident) = worker.resident_worker.as_ref()
        {
            let _ = super::foreground::repair_claude_writer_boundary(
                app,
                resident,
                session,
                cfg.human_id,
            )
            .await;
        }
        match store.claim_rollout_continuation(&cfg, &id) {
            Ok(Some(next)) => {
                tracing::info!(
                    cut = id,
                    continuation = next.id,
                    "Continuing a turn cut by a Gateway replacement"
                );
                if let Err(error) = super::routing::dispatch(app, &next.id, cfg.human_id).await {
                    tracing::warn!(%error, "Rollout continuation dispatch unconfirmed; not replayed");
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, cut = id, "Rollout continuation not admitted"),
        }
    }
    Ok(())
}
