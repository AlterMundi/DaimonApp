//! The general conversation never stays stopped by a Codex usage limit.
//!
//! A Codex turn of the general that fails with `usageLimitExceeded` before
//! any native work is retained once (`general_quota_refusals`). Each
//! original-delivery pass, and right after the refusal, continues it exactly
//! once:
//!
//! - while Codex is still exhausted and Claude has room, the general answers
//!   through Claude (a provider fallback of the entry, with its continuity
//!   block and one notice) and the refused original goes there as one
//!   attributed delivery;
//! - once Codex has room again and serves the general, the original is
//!   continued on the same Codex thread.
//!
//! With no provider available it stays retained and the human is told once
//! that it resumes automatically. A refusal with observed native work, an
//! uncertain effect, a Stop fence, a maintenance hold or an open circuit is
//! never continued. See docs/provider-fallback.md#the-general-conversation.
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
    if key != cfg.entry()
        || cfg.human_id != human
        || cfg.general_harness() != Harness::Codex
        || cfg.general_claude(key).is_some()
    {
        return;
    }
    let store = &app.shared.store;
    let now = Utc::now().timestamp();
    let resets = store
        .provider_exhausted_until(Harness::Codex)
        .ok()
        .flatten()
        .unwrap_or(
            now + cfg
                .provider_fallback
                .unknown_reset_seconds
                .clamp(60, 7 * 86400) as i64,
        );
    match store.general_quota_refusal_record(local, human, native_thread, native_turn, resets) {
        Ok(true) => {}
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

/// One pass: continue the general's newest retained refusal where a
/// provider has room. True when nothing is left waiting for this pass.
pub(super) async fn run(app: &App) -> Result<bool> {
    let cfg = routing::profile(&app.shared)?;
    if cfg.general_harness() != Harness::Codex || app.shared.shutdown.is_cancelled() {
        return Ok(true);
    }
    let entry = cfg.entry();
    let store = &app.shared.store;
    // A Claude delivery that its worker could not take is queued again.
    if cfg.general_claude(entry).is_some() {
        for refusal in store.general_quota_refusal_on_claude(entry, cfg.human_id)? {
            super::general::deliver_quota(app, &refusal, entry).await?;
        }
    }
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
    if cfg.general_claude(entry).is_none() {
        if super::provider_fallback::codex_exhausted_until(&app.shared)
            .await
            .is_none()
        {
            // Codex has room again and serves the general: continue there.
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
            return Ok(true);
        }
        if !super::provider_fallback::general(app, &cfg, origin(entry, &refusal)).await? {
            notice_waiting(app, &cfg, &refusal);
            return Ok(false);
        }
    }
    if cfg.general_claude(entry).is_none()
        || !store.general_quota_refusal_claim(refusal.local_turn, "claude")?
    {
        return Ok(false);
    }
    tracing::info!(
        local_turn = refusal.local_turn,
        "General original refused by Codex's usage limit continues on Claude"
    );
    super::general::deliver_quota(app, &refusal, entry).await?;
    Ok(true)
}

/// With no provider available, tell the human once that the original is
/// saved and resumes automatically at the reset.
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
    let text = super::provider_fallback::quota_wait_text(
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
