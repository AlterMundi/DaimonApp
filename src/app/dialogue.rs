//! Conversational decisions select retained original input; the controller dispatches it.
use super::*;
use crate::interaction::InputReference;
use serde_json::Value;

/// The general's side of a voice dialogue's context: reading it, saying it
/// was incorporated, its checkpoint and its guides; never what the voice
/// producer writes. The batch after the incorporated one follows by itself.
pub(super) async fn live_context(
    app: &App,
    key: SessionKey,
    human: i64,
    arguments: Value,
) -> Result<Value> {
    use crate::store::LiveContextCommand as C;
    let cfg = super::routing::profile(&app.shared)?;
    if cfg.human_id != human || cfg.entry() != key {
        bail!("Live context belongs to the integrating entry");
    }
    let selected: C = serde_json::from_value(arguments)
        .map_err(|_| crate::store::invalid_live_context_command())?;
    let incorporated = match &selected {
        C::Incorporate { dialogue, .. } => Some(dialogue.clone()),
        C::Read { .. }
        | C::Part { .. }
        | C::Checkpoint { .. }
        | C::Guide { .. }
        | C::GuideStatus { .. } => None,
        _ => bail!("Native Live context cannot impersonate the voice producer"),
    };
    let result = app.shared.store.live_context(human, key, selected)?;
    if let Some(dialogue) = incorporated {
        super::workflows::foreground(app, human, &dialogue).await?;
    }
    Ok(result)
}

/// Reuse Telegram task-local attribution only for an actual Telegram update.
pub(super) async fn dispatch_original(
    app: &App,
    id: &str,
    human: i64,
    reference: &InputReference,
) -> Result<()> {
    match reference.update() {
        Some(update) => {
            HUMAN_UPDATE_ID
                .scope(update, super::routing::dispatch(app, id, human))
                .await
        }
        None => super::routing::dispatch(app, id, human).await,
    }
}
