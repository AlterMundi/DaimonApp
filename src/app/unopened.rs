//! With the old engine switched off, whoever opens its topics on the new core
//! is also the one that says why one does not open. When that one stops, the
//! Gateway says it: once in each topic where a person waits, and one alert.
//! Whoever commissioned something to one reads it as the state of its request
//! (`session_requests::answer_new_engine`).
use super::*;

/// How long nobody has to look, seen from here, before it is told: after a
/// restart of the host the opener starts some moments later than this.
const SEEN: Duration = Duration::from_secs(90);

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
    let held = shared.engine_flag.held(human)?;
    let first = *seen.get_or_insert_with(tokio::time::Instant::now);
    if held.is_empty() || first.elapsed() < SEEN {
        return Ok(());
    }
    shared.store.unopened_observe(Some(since), alerts, now)?;
    // What came later was answered with the truth when it came.
    for held in held.iter().filter(|held| held.person && held.at < since) {
        let id = held.conversation.as_str();
        let Some(key) = super::telegram_ingress::conversation_key(id) else {
            continue;
        };
        if !shared.store.unopened_tells(since, id)? {
            continue;
        }
        let text = if super::silence::spanish(shared) {
            "Todavía no pude abrir este Topic: lo que lo abre en el motor nuevo dejó de funcionar. Tu mensaje está guardado y se atiende cuando vuelva. No hace falta reenviarlo."
        } else {
            "I could not open this Topic yet: what opens it on the new engine stopped working. Your message is kept and is handled when that works again. You need not send it again."
        };
        if let Err(error) = app
            .send_plain_status(
                key.chat_id,
                (key.thread_id != 0).then_some(key.thread_id),
                text,
            )
            .await
        {
            shared.store.unopened_not_told(since, id)?;
            tracing::warn!("Could not say that nobody opens a topic: {error:#}");
        }
    }
    Ok(())
}
