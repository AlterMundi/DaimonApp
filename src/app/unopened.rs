//! With the old engine switched off, whoever opens its topics on the new core
//! is also the one that says why one does not open. When that one stops, the
//! Gateway says it: once in each topic where a person waits, and one alert.
//! Whoever commissioned something to one reads it as the state of its request
//! (`session_requests::answer_new_engine`).
//!
//! A topic that its person opened while the new core took none waits the same
//! way. Where nobody moves topics, the Gateway gives it to the core itself once
//! that takes new ones again, with all that waits in it.
//!
//! Nor is one of the new core that closed for want of use opened again while
//! that one is stopped: what its person writes there is told of too.
use super::*;

/// How long something has to wait, and nobody to look, seen from here, before
/// it is told: after a restart of the host the opener starts some moments later
/// than this, and what an entry that runs is about to take waits for nobody.
const SEEN: Duration = Duration::from_secs(90);

/// Whether a topic of the paired human may be born on the new core: not one
/// that this configuration names.
pub(super) fn may_be_born(cfg: &crate::interaction::InteractionConfig, key: SessionKey) -> bool {
    cfg.chat_id == key.chat_id
        && key.thread_id > 0
        && key.thread_id != cfg.topic_id
        && !cfg.targets.iter().any(|t| t.topic_id == key.thread_id)
        && cfg.arbiter(key).is_none()
}

/// Whether nobody ever served this topic of the paired human, and it waits for
/// the new core to take it, which its host does with new ones.
pub(super) fn unborn(shared: &AppShared, key: SessionKey) -> Result<bool> {
    let Some(cfg) = shared.config.interaction.as_ref() else {
        return Ok(false);
    };
    Ok(may_be_born(cfg, key)
        && shared.engine_flag.waits_for_new_topics()
        && shared.engine_flag.asleep(key)?
        && shared.store.never_served(key, cfg.human_id)?)
}

/// Gives the new core the topics that it did not take when their person opened
/// them, where they wrote since and it takes new ones now. What a Stop holds
/// stays until `/resume`.
fn born_late(shared: &AppShared, human: i64, held: &[daimon_engine_flag::Held]) -> Result<()> {
    if held.is_empty() || !shared.engine_flag.takes_new_topics()? {
        return Ok(());
    }
    for held in held.iter().filter(|held| held.person && !held.stopped) {
        let id = held.conversation.as_str();
        let Some(key) = super::telegram_ingress::conversation_key(id) else {
            continue;
        };
        if !unborn(shared, key)? {
            continue;
        }
        let title = (shared.store.get_session(key)?).and_then(|session| session.session_title);
        let name = title.unwrap_or_else(|| format!("Topic {}", key.thread_id));
        if shared.engine_flag.born_late(key, human, &name)? {
            tracing::info!(
                chat = key.chat_id,
                thread = key.thread_id,
                "This topic waited for the new core, which takes it now"
            );
        }
    }
    Ok(())
}

pub(super) async fn run(
    app: &App,
    human: i64,
    alerts: Option<&crate::config::GoalRecoveryAlerts>,
    seen: &mut Option<tokio::time::Instant>,
) -> Result<()> {
    let shared = &app.shared;
    let alerts = alerts.filter(|settings| settings.human_id == human);
    let now = Utc::now().timestamp();
    let Some(since) = shared.engine_flag.nobody_opens_since()? else {
        *seen = None;
        return shared.store.unopened_observe(None, alerts, now);
    };
    if let Err(error) = born_late(shared, human, &shared.engine_flag.held(human)?) {
        tracing::warn!("The topics that the new core did not take wait: {error:#}");
    }
    // Since when nobody opens each one that waits, whether its person is to be
    // told, and what waits. What a Stop holds waits for its person, not for the
    // new core.
    let waits = || -> Result<Vec<_>> {
        let sleeps = shared.engine_flag.held(human)?.into_iter();
        // To one that sleeps, what came later was answered with the truth when it came.
        let sleeps = sleeps.map(|held| (since, held.person && held.at < since, held));
        let (stopped, closed) = shared.engine_flag.unopened(human)?;
        let closed = closed.into_iter().map(|held| (stopped, true, held));
        let now = u64::try_from(Utc::now().timestamp_millis())?;
        let long = |since: u64| u128::from(now.saturating_sub(since)) >= SEEN.as_millis();
        let held = sleeps.chain(closed);
        Ok(held
            .filter(|(_, _, held)| !held.stopped && long(held.since))
            .collect())
    };
    let held = waits()?;
    let first = *seen.get_or_insert_with(tokio::time::Instant::now);
    // Where nobody ever moved topics, or once nothing waited any more, it
    // began with what waits.
    let began = held.iter().map(|(since, _, held)| held.since.max(*since));
    let Some(began) = began.min() else {
        return shared.store.unopened_observe(None, alerts, now);
    };
    if first.elapsed() < SEEN {
        return Ok(());
    }
    shared.store.unopened_observe(Some(began), alerts, now)?;
    for (since, _, held) in held.iter().filter(|one| one.1) {
        let id = held.conversation.as_str();
        let Some(key) = super::telegram_ingress::conversation_key(id) else {
            continue;
        };
        // Another one was told meanwhile: this one may have opened, or been stopped.
        let still = |now: &(u64, bool, daimon_engine_flag::Held)| {
            now.2.person && now.2.conversation == held.conversation
        };
        if !waits()?.iter().any(still) {
            continue;
        }
        let said = format!("unopened-{since}");
        let in_app = !shared.config.telegram.enabled;
        if in_app && super::new_core::said_in_app(app, key, &said)?
            || !in_app && !shared.store.unopened_tells(*since, id)?
        {
            continue;
        }
        let text = if super::support::spanish(shared) {
            "Todavía no pude abrir este Topic: lo que lo abre en el motor nuevo dejó de funcionar. Tu mensaje está guardado y se atiende cuando vuelva. No hace falta reenviarlo."
        } else {
            "I could not open this Topic yet: what opens it on the new engine stopped working. Your message is kept and is handled when that works again. You need not send it again."
        };
        if let Err(error) = super::new_core::say_where_they_are(app, key, &said, text).await {
            if !in_app {
                shared.store.unopened_not_told(*since, id)?;
            }
            tracing::warn!("Could not say that nobody opens a topic: {error:#}");
        }
    }
    Ok(())
}
