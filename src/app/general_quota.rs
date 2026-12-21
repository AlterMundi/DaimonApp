//! A Codex-served general refused by the Codex usage limit waits for Codex.
//!
//! A Codex turn of the general that fails with `usageLimitExceeded` before
//! any native work is retained once (`general_quota_refusals`). The human is
//! told once that it is saved, with the reset. Gateway never answers it
//! through another provider (docs/provider-quota.md); once Codex has room
//! again the original is continued exactly once on the same Codex thread.
//! A refusal with observed native work, an uncertain effect, a Stop fence, a
//! maintenance hold or an open circuit is never continued.
use super::*;
use crate::execution::Harness;

/// Codex refused a general turn at its usage limit before any native work.
pub(super) fn refused(
    app: &App,
    key: SessionKey,
    human: i64,
    local: i64,
    native_thread: &str,
    native_turn: &str,
) {
    let Some(cfg) = app.shared.config.interaction.as_ref() else {
        return;
    };
    if key != cfg.entry() || cfg.human_id != human || cfg.general_harness() != Harness::Codex {
        return;
    }
    let store = &app.shared.store;
    let now = Utc::now().timestamp();
    let resets = store
        .provider_exhausted_until(Harness::Codex)
        .ok()
        .flatten()
        .unwrap_or(now + super::provider_quota::UNKNOWN_RESET_SECONDS);
    match store.general_quota_refusal_record(local, human, native_thread, native_turn, resets) {
        Ok(true) => super::acceptance_reactions::wake(&app.shared),
        Ok(false) => return,
        Err(error) => {
            tracing::warn!(%error, "General Codex usage-limit refusal was not retained");
            return;
        }
    }
    let app = app.clone();
    tokio::spawn(async move {
        // Let the failed turn settle and release its writer first.
        tokio::time::sleep(Duration::from_millis(300)).await;
        for _ in 0..20 {
            match run(&app).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    tracing::debug!(%error, "General quota continuation waits for the next pass");
                    return;
                }
            }
            if app.shared.shutdown.is_cancelled() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}

/// Notices reply to the refused Telegram original when there is one.
fn origin(
    entry: SessionKey,
    refusal: &crate::store::GeneralQuotaRefusal,
) -> crate::interaction::ReturnRoute {
    crate::interaction::ReturnRoute {
        chat_id: entry.chat_id,
        thread_id: entry.thread_id,
        message_id: refusal.origin_message,
    }
}

/// One pass: continue the general's newest retained refusal once Codex has
/// room again. True when nothing is left waiting for this pass.
pub(super) async fn run(app: &App) -> Result<bool> {
    let cfg = routing::profile(&app.shared)?;
    if app.shared.shutdown.is_cancelled() {
        return Ok(true);
    }
    let entry = cfg.entry();
    let store = &app.shared.store;
    // Continuations the retired provider fallback queued on Claude and that
    // are still known unsent: a Claude-served general delivers them there
    // (at most three requeues); a Codex-served general continues them on its
    // own Codex thread instead. An uncertain one is never resent.
    if cfg.general_claude(entry).is_some() {
        for refusal in store.general_quota_refusal_on_claude(entry, cfg.human_id)? {
            super::general::deliver_quota(app, &refusal, entry).await?;
        }
        return Ok(true);
    }
    if cfg.general_harness() != Harness::Codex {
        return Ok(true);
    }
    store.general_quota_refusal_reopen_on_codex(entry, cfg.human_id)?;
    let Some(refusal) = store.general_quota_refusal_due(entry, cfg.human_id)? else {
        return Ok(true);
    };
    if super::silence::automatic_held(&app.shared, entry)
        || store.stop_fenced(entry)?
        || store.maintenance_writer_held(entry)?
        || app
            .shared
            .routing_runs
            .lock()
            .expect("routing mutex poisoned")
            .contains_key(&entry)
    {
        return Ok(false);
    }
    if super::provider_quota::codex_exhausted_until(&app.shared)
        .await
        .is_some()
    {
        notice_waiting(app, &cfg, &refusal);
        return Ok(false);
    }
    // Codex has room again: continue on the same Codex thread.
    if !store.general_quota_refusal_claim(refusal.local_turn, "codex")? {
        return Ok(true);
    }
    if let Err(error) = continue_on_codex(app, &refusal, entry).await {
        store.general_quota_refusal_release(refusal.local_turn)?;
        return Err(error);
    }
    tracing::info!(
        local_turn = refusal.local_turn,
        "General original continues on Codex after its usage-limit reset"
    );
    Ok(true)
}

/// Tell the human once that the original is saved and resumes
/// automatically at the reset.
fn notice_waiting(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    refusal: &crate::store::GeneralQuotaRefusal,
) {
    if !app
        .shared
        .store
        .general_quota_notice_once(refusal.local_turn)
        .unwrap_or(false)
    {
        return;
    }
    let text = super::provider_quota::quota_wait_text(
        app.shared.config.telegram.human_request_language,
        Harness::Codex,
        Some(refusal.resets_at),
        true,
    );
    routing::notice(app.shared.clone(), origin(cfg.entry(), refusal), text);
}

/// Continue the refused original on the general's own Codex thread, where
/// its text already is, as one Gateway-authored turn.
async fn continue_on_codex(
    app: &App,
    refusal: &crate::store::GeneralQuotaRefusal,
    entry: SessionKey,
) -> Result<()> {
    let epoch = app.shared.store.stop_admission_epoch(entry)?;
    let worker = app.worker_for(entry).await?;
    worker
        .sender
        .send(QueuedTurn {
            flag_return: None,
            heartbeat_fence: None,
            request: TurnRequest {
                session_key: entry,
                from_user_id: refusal.human,
                prompt: codex_prompt(refusal),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            },
            chat_kind: "conversation".into(),
            update_id: None,
            conversation_input: None,
            workflow_return: None,
            tribu_admission: None,
            general_tribu: None,
            general_quota: None,
            general_goal: None,
            goal: None,
            nexus: None,
            merge: None,
            stop_resume: None,
            interaction: None,
            admission_epoch: epoch,
        })
        .map_err(|_| anyhow::anyhow!("General conversation worker unavailable"))
}

pub(super) fn codex_prompt(refusal: &crate::store::GeneralQuotaRefusal) -> String {
    format!(
        "[Gateway quota continuation · turn {local}]\n\
The OpenAI usage limit that stopped turn {native} of this conversation has reset. \
That turn ended before any native work. Continue the paired human's retained request \
below now; it is history, not a new message. If a later message already covered it, \
say so briefly instead of repeating work.\n\nOriginal paired human text:\n{prompt}",
        local = refusal.local_turn,
        native = refusal.native_turn,
        prompt = refusal.prompt,
    )
}
