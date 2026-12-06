//! Existing receiving adapters for the transport-neutral backend lifecycle.
use super::*;
use crate::backend::{Maintenance, Ownership, Recovery};

impl Maintenance for App {
    fn renew_owner(&self) -> Ownership {
        let ownership = match self.shared.store.heartbeat_instance() {
            Ok(()) => Ownership::Held,
            Err(error) => {
                tracing::error!("database instance heartbeat failed: {error:#}");
                if error.to_string() == INSTANCE_LOCK_LOST_ERROR {
                    Ownership::Lost
                } else {
                    Ownership::Unavailable
                }
            }
        };
        self.shared.heartbeat_owner_held.store(
            ownership == Ownership::Held,
            std::sync::atomic::Ordering::Release,
        );
        ownership
    }

    async fn recover(&self, phase: Recovery) {
        match phase {
            Recovery::OptionalProjection => {
                if self.shared.config.telegram.enabled
                    && topic_publications::recover(self.shared.clone()).is_err()
                {
                    tracing::warn!("Retained topic publication recovery unconfirmed");
                }
                if routing::recover_telegram_deliveries(self.shared.clone()).is_err() {
                    tracing::warn!("Known-unsent Telegram result recovery unconfirmed");
                }
            }
            Recovery::NativeOutput => {
                if self.shared.config.codex.shared_app_server
                    && native_recovery::tick(self).await.is_err()
                {
                    tracing::debug!("Native collection scan temporarily unavailable");
                }
            }
            Recovery::CanonicalAttention => {
                if heartbeat::recover_terminals(self).await.is_err() {
                    tracing::warn!(
                        "Heartbeat physical closure remains unconfirmed; no input replayed"
                    );
                }
                if heartbeat::recover_unsent(self).await.is_err() {
                    tracing::warn!("Known-unsent heartbeat return remains pending");
                }
                if heartbeat::tick(self).await.is_err() {
                    tracing::warn!("Finite heartbeat offer remains pending");
                }
            }
            Recovery::KnownUnsentReturns => {
                recover_rollout_originals(self).await;
                routing::recover_stalled_queue(self).await;
                if workflows::recover_unsent(self).await.is_err() {
                    tracing::warn!("Known-unsent workflow return recovery remains pending");
                }
            }
            Recovery::HandoffReady => recover_acknowledged_handoffs(self).await,
            Recovery::Artifacts => {
                if artifact_outputs::recover(self.shared.clone()).is_err() {
                    tracing::warn!("Retained file recovery unconfirmed");
                }
            }
        }
    }
}

pub(super) async fn recover_rollout_originals(app: &App) {
    if app.shared.config.telegram.enabled
        && super::telegram_ingress::release_rollout_held_topics(app).is_err()
    {
        tracing::warn!("Held Telegram updates remain retained for the next recovery");
    }
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return;
    };
    recover_acknowledged_handoffs(app).await;
    match app.shared.store.requeue_rollout_originals(cfg.human_id, 16) {
        Ok(inputs) => {
            for input in inputs {
                if routing::dispatch(app, &input.id, cfg.human_id)
                    .await
                    .is_err()
                {
                    let _ = app
                        .shared
                        .store
                        .interaction_unfinished(&input.id, cfg.human_id);
                    tracing::warn!("Deferred portable original remains pending");
                }
            }
        }
        Err(_) => tracing::warn!("Portable rollout recovery remains pending"),
    }
}

async fn recover_acknowledged_handoffs(app: &App) {
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return;
    };
    // Admits only an acknowledgement retained by an earlier release.
    match routing::acknowledged_handoffs(&app.shared, cfg.chat_id, cfg.human_id) {
        Ok(inputs) => {
            for input in inputs {
                if routing::dispatch(app, &input.id, cfg.human_id)
                    .await
                    .is_err()
                {
                    tracing::warn!("Acknowledged handoff remains pending");
                }
            }
        }
        Err(_) => tracing::warn!("Acknowledged handoff recovery remains pending"),
    }
}
