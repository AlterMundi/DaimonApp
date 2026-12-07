//! Provider fallback: a topic whose provider is exhausted answers through the
//! other harness instead of waiting for the reset. Claude falls back to
//! Codex, Codex to Claude, and other harnesses to whichever of Claude or Codex
//! has capacity. Gateway tells the paired human once, in plain language, and
//! returns the topic to its native session when the provider resets.
//!
//! It reuses the original-delivery loop, the ordinary admission and dispatch
//! path, the continuity seeds and the standing identity of each harness. It
//! never replays an original with an accepted or uncertain native exposure.
//! See docs/provider-fallback.md.
use super::*;
use crate::execution::Harness;
use crate::interaction::ForegroundEngine;
use crate::store::provider_fallback::{FallbackCandidate, ProviderFallback, display_name};

const LEXICON: &str = include_str!("../../dashboard/alert_lexicon.json");

/// Load the active fallbacks into the routing view shared by every profile clone.
pub(super) fn sync(shared: &AppShared) -> Result<()> {
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(());
    };
    let routes = shared.store.provider_fallback_routes(cfg.chat_id)?;
    cfg.fallback_routes.replace(routes);
    Ok(())
}

fn claude_worker(
    cfg: &crate::interaction::InteractionConfig,
) -> Option<&crate::interaction::ForegroundConfig> {
    cfg.foreground(ForegroundEngine::Claude)
        .filter(|worker| worker.interaction_direct)
}

/// The instant until which Codex is known to be exhausted: a recorded usage
/// limit, or a current rate-limit window at 100%.
pub(super) async fn codex_exhausted_until(shared: &Arc<AppShared>) -> Option<i64> {
    if let Ok(Some(until)) = shared.store.provider_exhausted_until(Harness::Codex) {
        return Some(until);
    }
    let snapshot = super::turns::latest_limits_snapshot_from_shared(shared)
        .await
        .ok()
        .flatten()?;
    let now = Utc::now().timestamp();
    [snapshot.primary.as_ref(), snapshot.secondary.as_ref()]
        .into_iter()
        .flatten()
        .filter(|window| window.used_percent.is_some_and(|used| used >= 100.0))
        .filter_map(|window| window.resets_at.filter(|reset| *reset > now))
        .max()
}

/// When the harness is configured for this topic and not known exhausted.
async fn available(
    shared: &Arc<AppShared>,
    cfg: &crate::interaction::InteractionConfig,
    harness: Harness,
) -> bool {
    match harness {
        Harness::Codex => codex_exhausted_until(shared).await.is_none(),
        harness => {
            ForegroundEngine::for_harness(harness)
                .and_then(|engine| cfg.foreground(engine))
                .is_some_and(|worker| worker.interaction_direct)
                && shared
                    .store
                    .provider_exhausted_until(harness)
                    .ok()
                    .flatten()
                    .is_none()
        }
    }
}

/// Where a topic goes when the given harness is exhausted, in preference order.
fn alternatives(native: Harness, exhausted: Harness) -> Vec<Harness> {
    let preferred = match exhausted {
        Harness::Claude => vec![Harness::Codex],
        Harness::Codex => vec![Harness::Claude],
        _ => vec![Harness::Claude, Harness::Codex],
    };
    // A fallback provider that is itself exhausted sends the topic home first.
    let mut order = if native == exhausted {
        preferred
    } else {
        std::iter::once(native).chain(preferred).collect()
    };
    order.retain(|harness| *harness != exhausted);
    order.dedup();
    order
}

fn eligible(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    key: SessionKey,
) -> Option<Harness> {
    if !cfg.provider_fallback.enabled {
        return None;
    }
    let native = cfg.native_harness(key)?;
    // Topics created with their own worker profile keep their retained worker.
    let profiled = app
        .shared
        .store
        .empty_topic_profile(key, cfg.human_id)
        .ok()
        .flatten()
        .is_some();
    (!profiled).then_some(native)
}

fn body(
    cfg: &crate::interaction::InteractionConfig,
    harness: Harness,
) -> Option<crate::interaction::MatrixDestination> {
    ForegroundEngine::for_harness(harness)
        .and_then(|engine| cfg.foreground(engine))
        .map(|worker| worker.transport.source.clone())
}

/// Requeue the original to the harness the topic now answers through.
async fn requeue(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    human: i64,
    id: &str,
    harness: Harness,
    fallback: Option<&str>,
) -> Result<(bool, String)> {
    let body = body(cfg, harness);
    if harness.is_portable() && body.is_none() {
        return Ok((false, "fallback_worker_unavailable".into()));
    }
    let requeued =
        app.shared
            .store
            .provider_fallback_requeue(id, human, harness, body.as_ref(), fallback)?;
    if !requeued {
        return Ok((false, "fallback_refused".into()));
    }
    if let Err(error) = routing::dispatch(app, id, human).await {
        app.shared.store.interaction_unfinished(id, human)?;
        return Err(error);
    }
    Ok((true, format!("fallback:{}", harness.name())))
}

/// Handle a known-unsent original whose provider is exhausted, or that a
/// fallback moved and whose topic has since changed route. None leaves it to
/// the ordinary delivery path.
pub(super) async fn route_candidate(
    app: &App,
    human: i64,
    id: &str,
    key: SessionKey,
) -> Result<Option<(bool, String)>> {
    let cfg = routing::profile(&app.shared)?;
    let Some(native) = eligible(app, &cfg, key) else {
        return Ok(None);
    };
    let Some(FallbackCandidate {
        bound,
        exhausted,
        moved,
    }) = app.shared.store.provider_fallback_candidate(id, human)?
    else {
        return Ok(None);
    };
    let now = Utc::now().timestamp();
    let Some((harness, reason, resets)) = exhausted else {
        // Moved by a fallback that has since ended or changed: follow the route.
        let current = cfg.fallback_routes.get(key.thread_id).unwrap_or(native);
        if moved && current != bound {
            let fallback = app
                .shared
                .store
                .provider_fallback_active(key)?
                .map(|f| f.id);
            return requeue(app, &cfg, human, id, current, fallback.as_deref())
                .await
                .map(Some);
        }
        return Ok(None);
    };
    let min_wait = cfg.provider_fallback.min_wait_seconds.min(3600) as i64;
    if resets.is_some_and(|reset| reset <= now + min_wait) {
        // The provider has reset since it refused, or resets in a moment:
        // deliver it there through the ordinary schedule.
        return Ok(None);
    }
    let known = resets.is_some();
    let until = resets.unwrap_or_else(|| {
        now + cfg
            .provider_fallback
            .unknown_reset_seconds
            .clamp(60, 7 * 86400) as i64
    });
    app.shared
        .store
        .provider_exhaustion_record(harness, until, &reason)?;
    let mut target = None;
    for candidate in alternatives(native, harness) {
        if available(&app.shared, &cfg, candidate).await {
            target = Some(candidate);
            break;
        }
    }
    let Some(target) = target else {
        return Ok(Some((false, "all_providers_exhausted".into())));
    };
    let active = app.shared.store.provider_fallback_active(key)?;
    let fallback = if target == native {
        // The stand-in is exhausted too and the topic's own provider has room.
        if let Some(active) = active {
            app.shared.store.provider_fallback_return(&active.id)?;
            sync(&app.shared)?;
        }
        None
    } else {
        let (fallback, fresh) = match active {
            Some(active) if active.fallback == target => (active, false),
            Some(active) => {
                // Move from one stand-in to the other only at a boundary.
                if app
                    .shared
                    .store
                    .provider_fallback_return(&active.id)?
                    .is_none()
                {
                    return Ok(Some((false, "fallback_busy".into())));
                }
                app.shared
                    .store
                    .provider_fallback_activate(key, human, native, target, &reason, until, known)?
            }
            None => app
                .shared
                .store
                .provider_fallback_activate(key, human, native, target, &reason, until, known)?,
        };
        sync(&app.shared)?;
        if fresh {
            tracing::info!(
                topic = key.thread_id,
                native = native.name(),
                fallback = target.name(),
                "Provider exhausted; the topic answers through its fallback"
            );
        }
        if let Some(instruction) = app.shared.store.interaction_instruction(id, human)? {
            notify(&app.shared, &fallback, harness, instruction.origin);
        }
        Some(fallback.id)
    };
    requeue(app, &cfg, human, id, target, fallback.as_deref())
        .await
        .map(Some)
}

/// Before a Codex topic takes a paired original: if Codex is exhausted and
/// Claude has room, the topic answers through Claude until the reset.
pub(super) async fn preflight(
    app: &App,
    key: SessionKey,
    human: i64,
    origin: crate::interaction::ReturnRoute,
) {
    if let Err(error) = preflight_inner(app, key, human, origin).await {
        tracing::warn!(%error, "Provider fallback preflight unavailable; the topic keeps its route");
    }
}

async fn preflight_inner(
    app: &App,
    key: SessionKey,
    human: i64,
    origin: crate::interaction::ReturnRoute,
) -> Result<()> {
    let cfg = routing::profile(&app.shared)?;
    if key == cfg.entry() {
        // A Codex-served general answers through Claude while Codex is out.
        if cfg.human_id == human
            && !app
                .shared
                .store
                .get_session(key)?
                .is_some_and(|session| session.busy)
        {
            general(app, &cfg, origin).await?;
        }
        return Ok(());
    }
    if cfg.human_id != human
        || eligible(app, &cfg, key) != Some(Harness::Codex)
        || app.shared.store.provider_fallback_active(key)?.is_some()
        || claude_worker(&cfg).is_none()
    {
        return Ok(());
    }
    let Some(until) = codex_exhausted_until(&app.shared).await else {
        return Ok(());
    };
    // Busy is not dead: a running Codex turn keeps its writer.
    if app
        .shared
        .store
        .get_session(key)?
        .is_some_and(|session| session.busy)
        || !available(&app.shared, &cfg, Harness::Claude).await
    {
        return Ok(());
    }
    let (fallback, _) = app.shared.store.provider_fallback_activate(
        key,
        human,
        Harness::Codex,
        Harness::Claude,
        "codex_usage_limit",
        until,
        true,
    )?;
    sync(&app.shared)?;
    notify(&app.shared, &fallback, Harness::Codex, origin);
    Ok(())
}

/// The Codex-served general conversation answers through Claude while Codex
/// is known exhausted and Claude has room: one fallback of the entry, the
/// same continuity block and notice as a topic, and the same return at the
/// reset. True when Claude serves the general now.
pub(super) async fn general(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    origin: crate::interaction::ReturnRoute,
) -> Result<bool> {
    let entry = cfg.entry();
    if !cfg.general_codex_fallback() {
        return Ok(false);
    }
    if let Some(active) = app.shared.store.provider_fallback_active(entry)? {
        return Ok(active.fallback == Harness::Claude);
    }
    let Some(until) = codex_exhausted_until(&app.shared).await else {
        return Ok(false);
    };
    if !available(&app.shared, cfg, Harness::Claude).await {
        return Ok(false);
    }
    let (fallback, fresh) = app.shared.store.provider_fallback_activate(
        entry,
        cfg.human_id,
        Harness::Codex,
        Harness::Claude,
        "codex_usage_limit",
        until,
        true,
    )?;
    sync(&app.shared)?;
    if fresh {
        tracing::info!(
            topic = entry.thread_id,
            "Codex exhausted; the general conversation answers through Claude until its reset"
        );
    }
    notify(&app.shared, &fallback, Harness::Codex, origin);
    Ok(fallback.fallback == Harness::Claude)
}

/// Return due topics to their native harness, or keep them on the fallback
/// while the native provider is still exhausted.
pub(super) async fn returns(app: &App) -> Result<()> {
    let cfg = routing::profile(&app.shared)?;
    for fallback in app.shared.store.provider_fallbacks_due()? {
        if fallback.native == Harness::Codex
            && let Some(until) = codex_exhausted_until(&app.shared).await
        {
            app.shared
                .store
                .provider_fallback_extend(&fallback.id, until, true)?;
            continue;
        }
        if fallback.native != Harness::Codex
            && let Some(until) = app.shared.store.provider_exhausted_until(fallback.native)?
        {
            app.shared
                .store
                .provider_fallback_extend(&fallback.id, until, true)?;
            continue;
        }
        if app
            .shared
            .store
            .provider_fallback_return(&fallback.id)?
            .is_some()
        {
            tracing::info!(
                topic = fallback.key.thread_id,
                native = fallback.native.name(),
                "Provider reset; the topic returned to its native session"
            );
        }
    }
    let _ = cfg;
    sync(&app.shared)
}

/// Codex's structured classification of a usage-limit failure.
pub(super) fn usage_limited(error: &serde_json::Value) -> bool {
    let info = &error["codexErrorInfo"];
    info == "usageLimitExceeded" || info.get("usageLimitExceeded").is_some()
}

/// Codex reported a usage limit: remember it so the next original of a
/// Codex topic goes to Claude instead.
pub(super) async fn codex_usage_limited(shared: &Arc<AppShared>) {
    let window = shared
        .config
        .interaction
        .as_ref()
        .map_or(3600, |cfg| cfg.provider_fallback.unknown_reset_seconds)
        .clamp(60, 7 * 86400) as i64;
    // The refusal is newer than any cached reading: read the windows afresh.
    *shared.limits_cache.lock().await = None;
    let snapshot_reset = super::turns::latest_limits_snapshot_from_shared(shared)
        .await
        .ok()
        .flatten()
        .and_then(|snapshot| {
            [snapshot.primary, snapshot.secondary]
                .into_iter()
                .flatten()
                .filter(|window| window.used_percent.is_some_and(|used| used >= 100.0))
                .filter_map(|window| window.resets_at)
                .max()
        })
        .filter(|reset| *reset > Utc::now().timestamp());
    let until = snapshot_reset.unwrap_or_else(|| Utc::now().timestamp() + window);
    if shared
        .store
        .provider_exhaustion_record(Harness::Codex, until, "usageLimitExceeded")
        .is_err()
    {
        tracing::warn!("Codex usage limit evidence was not retained");
    }
}

/// The one plain notice for the human, from the alert lexicon.
pub(crate) fn notice_text(
    language: crate::config::HumanRequestLanguage,
    exhausted: Harness,
    fallback: Harness,
    resets_at: Option<i64>,
) -> String {
    let lexicon: serde_json::Value =
        serde_json::from_str(LEXICON).expect("the alert lexicon is valid JSON");
    let section = &lexicon["provider_fallback"];
    let tag = match language {
        crate::config::HumanRequestLanguage::Es => "es",
        crate::config::HumanRequestLanguage::En => "en",
    };
    let words = if section[tag].is_object() {
        &section[tag]
    } else {
        &section["en"]
    };
    let reset = resets_at
        .and_then(|reset| chrono::DateTime::from_timestamp(reset, 0))
        .map(|reset| reset.with_timezone(&chrono::Local));
    let template = match reset {
        Some(reset) if reset - chrono::Local::now() > chrono::Duration::hours(20) => {
            words["until_day"].as_str()
        }
        Some(_) => words["until"].as_str(),
        None => words["unknown"].as_str(),
    }
    .unwrap_or_default();
    template
        .replace("{provider}", display_name(exhausted))
        .replace("{fallback}", display_name(fallback))
        .replace(
            "{time}",
            &reset
                .map(|t| t.format("%H:%M").to_string())
                .unwrap_or_default(),
        )
        .replace(
            "{date}",
            &reset
                .map(|t| t.format("%d/%m").to_string())
                .unwrap_or_default(),
        )
}

/// The plain notice for a topic that waits for its own provider's quota
/// reset, in the paired human's language, with the reset in UTC.
pub(crate) fn quota_wait_text(
    language: crate::config::HumanRequestLanguage,
    harness: Harness,
    resets_at: Option<i64>,
    resumes: bool,
) -> String {
    let lexicon: serde_json::Value =
        serde_json::from_str(LEXICON).expect("the alert lexicon is valid JSON");
    let section = &lexicon["provider_quota_wait"];
    let tag = match language {
        crate::config::HumanRequestLanguage::Es => "es",
        crate::config::HumanRequestLanguage::En => "en",
    };
    let words = if section[tag].is_object() {
        &section[tag]
    } else {
        &section["en"]
    };
    let reset = resets_at.and_then(|reset| chrono::DateTime::from_timestamp(reset, 0));
    let template = match reset {
        Some(reset) if reset.date_naive() != Utc::now().date_naive() => words["until_day"].as_str(),
        Some(_) => words["until"].as_str(),
        None => words["unknown"].as_str(),
    }
    .unwrap_or_default();
    let follow = if resumes && reset.is_some() {
        words["resume"].as_str()
    } else {
        words["saved"].as_str()
    }
    .unwrap_or_default();
    format!(
        "{} {}",
        template
            .replace("{provider}", display_name(harness))
            .replace(
                "{time}",
                &reset
                    .map(|t| t.format("%H:%M").to_string())
                    .unwrap_or_default(),
            )
            .replace(
                "{date}",
                &reset
                    .map(|t| t.format("%d/%m").to_string())
                    .unwrap_or_default(),
            ),
        follow
    )
}

#[cfg(test)]
#[test]
fn quota_wait_text_names_the_reset_in_the_human_language() {
    // Every non-Claude provider names itself, never Claude Code.
    for harness in [Harness::Qwen, Harness::MiniMax, Harness::Antigravity] {
        for language in [
            crate::config::HumanRequestLanguage::Es,
            crate::config::HumanRequestLanguage::En,
        ] {
            let text = quota_wait_text(language, harness, None, false);
            assert!(
                text.starts_with(display_name(harness)) && !text.contains("Claude"),
                "{text}"
            );
        }
    }
    use crate::config::HumanRequestLanguage::{En, Es};
    let reset = (Utc::now() + chrono::Duration::days(2)).timestamp();
    let when = chrono::DateTime::from_timestamp(reset, 0).unwrap();
    let es = quota_wait_text(Es, Harness::Muse, Some(reset), true);
    assert_eq!(
        es,
        format!(
            "Muse agotó su cuota de suscripción. Vuelve a estar disponible el {} a las {} UTC. Tu mensaje quedó guardado y lo retomo automáticamente en ese momento; no hace falta que lo reenvíes.",
            when.format("%d/%m"),
            when.format("%H:%M")
        )
    );
    let en = quota_wait_text(En, Harness::Muse, Some(reset), false);
    assert!(en.starts_with("Muse has used up its subscription quota. It is available again on "));
    assert!(en.ends_with("Your message is saved; write again once it is available to continue."));
    let unknown = quota_wait_text(En, Harness::Muse, None, true);
    assert_eq!(
        unknown,
        "Muse has used up its subscription quota and did not say when it resets. Your message is saved; write again once it is available to continue."
    );
    // Every language in the lexicon carries the same keys as English.
    let lexicon: serde_json::Value = serde_json::from_str(LEXICON).unwrap();
    let section = lexicon["provider_quota_wait"].as_object().unwrap();
    let keys = |tag: &str| {
        let mut keys: Vec<_> = section[tag].as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    for (tag, value) in section {
        if value.is_object() {
            assert_eq!(keys(tag), keys("en"), "{tag}");
        }
    }
}

fn notify(
    shared: &Arc<AppShared>,
    fallback: &ProviderFallback,
    exhausted: Harness,
    origin: crate::interaction::ReturnRoute,
) {
    if !shared
        .store
        .provider_fallback_claim_notice(&fallback.id)
        .unwrap_or(false)
    {
        return;
    }
    let text = notice_text(
        shared.config.telegram.human_request_language,
        exhausted,
        fallback.fallback,
        fallback.reset_known.then_some(fallback.resets_at),
    );
    routing::notice(shared.clone(), origin, text);
}

/// Deliver a just-refused original without waiting for the next pass.
pub(super) fn nudge(app: &App, human: i64, id: String, key: SessionKey) {
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        match route_candidate(&app, human, &id, key).await {
            Ok(Some((_, outcome))) => {
                let _ = app.shared.store.original_delivery_attempt(&id, &outcome);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(%error, "Provider fallback waits for the next delivery pass");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HumanRequestLanguage;

    #[test]
    fn alternatives_prefer_the_other_harness_and_return_home_first() {
        assert_eq!(
            alternatives(Harness::Claude, Harness::Claude),
            [Harness::Codex]
        );
        assert_eq!(
            alternatives(Harness::Codex, Harness::Codex),
            [Harness::Claude]
        );
        assert_eq!(
            alternatives(Harness::Muse, Harness::Muse),
            [Harness::Claude, Harness::Codex]
        );
        // The stand-in is exhausted too: home first, then the other one.
        assert_eq!(
            alternatives(Harness::Codex, Harness::Claude),
            [Harness::Codex]
        );
        assert_eq!(
            alternatives(Harness::Muse, Harness::Claude),
            [Harness::Muse, Harness::Codex]
        );
    }

    #[test]
    fn the_notice_comes_from_the_lexicon_in_the_human_language() {
        let soon = Utc::now().timestamp() + 3600;
        let time = chrono::DateTime::from_timestamp(soon, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%H:%M")
            .to_string();
        assert_eq!(
            notice_text(
                HumanRequestLanguage::Es,
                Harness::Claude,
                Harness::Codex,
                Some(soon)
            ),
            format!("Las cuentas de Claude están agotadas hasta las {time}; sigo en Codex.")
        );
        assert_eq!(
            notice_text(
                HumanRequestLanguage::En,
                Harness::Codex,
                Harness::Claude,
                None
            ),
            "Codex is out of quota for now; I'm continuing in Claude."
        );
        let later = Utc::now().timestamp() + 3 * 86400;
        assert!(
            notice_text(
                HumanRequestLanguage::Es,
                Harness::Muse,
                Harness::Claude,
                Some(later)
            )
            .starts_with("Las cuentas de Muse están agotadas hasta el ")
        );
    }
}
