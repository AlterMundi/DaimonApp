//! Gateway-owned delivery of paired human originals.
//!
//! A paired human original (text or voice, Telegram or web) is the signal.
//! Gateway has already retained it (reception). When the receiving session
//! could not take it, this loop restores the receiver and requeues the same
//! known-unsent original through the ordinary admission path, oldest capture
//! first, until the native session incorporates it and the reply is
//! projected. The human never resends, asks for status or restarts anything.
//!
//! It never replays an uncertain or accepted effect, never interrupts an
//! active turn (a live writer receives the original through the existing
//! steer or queue rules) and never issues a Stop.
use super::*;

pub(super) async fn run(app: App) {
    let Some(cfg) = app.shared.config.interaction.clone() else {
        return;
    };
    if super::provider_fallback::sync(&app.shared).is_err() {
        tracing::warn!("Active provider fallbacks could not be loaded");
    }
    let settings = cfg.original_delivery.clone();
    if !settings.enabled {
        return;
    }
    let human = cfg.human_id;
    let cutoff = match app
        .shared
        .store
        .original_delivery_cutoff(settings.backfill_since.as_deref())
    {
        Ok(cutoff) => cutoff,
        Err(error) => {
            tracing::warn!(%error, "Original delivery stays manual: no activation receipt");
            return;
        }
    };
    let mut interval =
        tokio::time::interval(Duration::from_secs(settings.interval_seconds.clamp(5, 300)));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = app.shared.shutdown.cancelled() => return,
            _ = interval.tick() => {},
        }
        if let Err(error) = tick(&app, human, &cutoff).await {
            tracing::warn!(%error, "Original delivery pass incomplete; it retries");
        }
    }
}

/// One bounded pass. Each candidate keeps its own retry schedule.
pub(super) async fn tick(app: &App, human: i64, cutoff: &str) -> Result<usize> {
    let store = &app.shared.store;
    if let Err(error) = super::provider_fallback::returns(app).await {
        tracing::warn!(%error, "Provider fallback returns wait for the next pass");
    }
    // The general conversation never stays stopped by a Codex usage limit.
    if let Err(error) = super::general_quota::run(app).await {
        tracing::warn!(%error, "General quota continuation waits for the next pass");
    }
    // Originals that waited past the late threshold go once, together, as a
    // late packet of historical context; only fresher ones are requeued live.
    if let Err(error) = super::late_originals::tick(app, human, cutoff).await {
        tracing::warn!(%error, "Late originals pass incomplete; it retries");
    }
    let late_before = super::late_originals::late_before(app);
    let candidates = store.original_delivery_candidates(human, cutoff, Some(&late_before), 16)?;
    let mut repaired = std::collections::HashSet::new();
    let mut delivered = 0;
    for candidate in candidates {
        if !routing::enrolled(&app.shared, candidate.target) {
            store.original_delivery_attempt(&candidate.id, "target_not_enrolled")?;
            continue;
        }
        // An exhausted provider: answer through the other harness now.
        match super::provider_fallback::route_candidate(app, human, &candidate.id, candidate.target)
            .await
        {
            Ok(Some((moved, outcome))) => {
                delivered += usize::from(moved);
                store.original_delivery_attempt(&candidate.id, &outcome)?;
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(%error, instruction = candidate.id, "Provider fallback unavailable for this pass");
            }
        }
        #[cfg(target_os = "linux")]
        if candidate.claude
            && repaired.insert(candidate.session)
            && let Some((crate::interaction::ForegroundEngine::Claude, worker)) =
                routing::portable_topic(&app.shared, candidate.target)
            && let Some(resident) = worker.resident_worker.as_ref()
            && let Some(boundary) =
                foreground::repair_claude_writer_boundary(app, resident, candidate.session, human)
                    .await
        {
            tracing::info!(
                session = candidate.session,
                boundary,
                "Restored a retired Claude writer boundary"
            );
        }
        #[cfg(not(target_os = "linux"))]
        let _ = &mut repaired;
        let outcome = if candidate.telegram {
            routing::recover_retained_telegram(app, human, &candidate.id)
                .await
                .map(|(recovered, phase)| (recovered, phase.to_owned()))
        } else {
            recover_conversation(app, human, &candidate.id).await
        };
        let outcome = match outcome {
            Ok((true, phase)) => {
                delivered += 1;
                format!("requeued:{phase}")
            }
            Ok((false, phase)) => format!("waiting_for_receiver:{phase}"),
            Err(error) => {
                tracing::debug!(%error, instruction = candidate.id, "Original still waits for its receiver");
                "receiver_unavailable".to_owned()
            }
        };
        store.original_delivery_attempt(&candidate.id, &outcome)?;
    }
    #[cfg(target_os = "linux")]
    {
        delivered += reattach(app, human, cutoff).await?;
    }
    Ok(delivered)
}

/// The session accepted the original but Gateway lost its turn (its own
/// failure record says so). Reattach the collector: read the exact native
/// terminal receipt of that original and publish its reply. This reads only;
/// the original is never submitted again, and an original without a receipt
/// stays uncertain and visible with its own retry schedule.
#[cfg(target_os = "linux")]
async fn reattach(app: &App, human: i64, cutoff: &str) -> Result<usize> {
    let store = &app.shared.store;
    let mut recovered = 0;
    for (id, target) in store.original_reattach_candidates(human, cutoff, 8)? {
        if !routing::enrolled(&app.shared, target) {
            store.original_reattach_attempt(&id, "target_not_enrolled")?;
            continue;
        }
        let outcome = match foreground::recover_claude_console(
            app,
            human,
            &id,
            "--console-terminal-receipt",
        )
        .await
        {
            Ok(_) => {
                recovered += 1;
                "reply_recovered".to_owned()
            }
            Err(error) => {
                tracing::debug!(%error, instruction = id, "No exact native terminal receipt yet");
                "no_terminal_receipt".to_owned()
            }
        };
        store.original_reattach_attempt(&id, &outcome)?;
    }
    Ok(recovered)
}

async fn recover_conversation(app: &App, human: i64, id: &str) -> Result<(bool, String)> {
    let store = &app.shared.store;
    let recovered = store.original_delivery_requeue_conversation(id, human)?;
    if recovered && let Err(error) = routing::dispatch(app, id, human).await {
        store.interaction_unfinished(id, human)?;
        return Err(error);
    }
    let phase = store
        .interaction_instruction(id, human)?
        .context("Retained original missing")?
        .phase;
    Ok((recovered, phase.as_str().to_owned()))
}
