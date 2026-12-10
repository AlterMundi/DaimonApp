//! The visible Telegram receipt on a human's original, after stage one
//! (`RECEIVED`, set when the Gateway receives the message): `ACCEPTED` once
//! the selected harness natively accepted the message (the model has it and
//! is preparing its reply), then `DONE` once its turn completed and the
//! answer was observed sent, `FAILED` when its turn failed without one, no
//! reaction at all when its turn was interrupted or cancelled (a Stop the
//! human asked for is not a failure), or `HELD` while it is retained unsent
//! for capacity or a usage limit. The store records each stage once
//! (see store/acceptance_reactions.rs); a finished answer is never
//! downgraded. All are best effort; a failed reaction never affects the
//! input. Telegram's reaction set has no check mark, cross or hourglass, so
//! the nearest allowed emoji stand for them.
use super::*;

/// The Gateway received the message.
pub(super) const RECEIVED: &str = "👀";
/// The harness natively accepted it: the model is preparing the reply.
pub(super) const ACCEPTED: &str = "✍";
/// The turn completed and its answer was observed sent.
pub(super) const DONE: &str = "👌";
/// The turn failed without an answer.
pub(super) const FAILED: &str = "😱";
/// Retained unsent until capacity or a usage window allows it.
pub(super) const HELD: &str = "😴";

/// The reaction of a recorded lifecycle stage.
pub(super) fn reaction(stage: &str) -> Option<&'static str> {
    match stage {
        "accepted" => Some(ACCEPTED),
        "done" => Some(DONE),
        "failed" => Some(FAILED),
        "held" => Some(HELD),
        _ => None,
    }
}

/// Serializes claims with their sends, so an earlier stage's request never
/// lands after a later one's.
static SENDS: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

/// Send the stages recorded since the last wake, once each. Called where
/// acceptance already wakes the topic projection, where a turn of any
/// harness settles and after a projected publication is sent (its answer
/// part records `done`).
pub(super) fn wake(shared: &Arc<AppShared>) {
    if !shared.config.telegram.enabled || !shared.config.telegram.acknowledge_human_messages {
        return;
    }
    let shared = shared.clone();
    tokio::spawn(async move {
        let _order = SENDS.lock().await;
        let claimed = match shared.store.claim_reaction_lifecycle() {
            Ok(claimed) => claimed,
            Err(error) => {
                tracing::debug!(%error, "Human message reactions unavailable");
                return;
            }
        };
        for (chat, message, stage) in claimed {
            // An interrupted or cancelled turn only removes the working
            // reaction: the Stop was the human's own request.
            let sent = if stage == "cleared" {
                shared.telegram.clear_message_reaction(chat, message).await
            } else if let Some(emoji) = reaction(&stage) {
                shared
                    .telegram
                    .set_message_reaction(chat, message, emoji)
                    .await
            } else {
                continue;
            };
            if let Err(error) = sent {
                tracing::debug!(%error, stage, "Telegram did not accept the lifecycle reaction");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_stage_uses_a_reaction_telegram_allows() {
        // Telegram Bot API ReactionTypeEmoji: the allowed subset used here.
        let allowed = ["👀", "✍", "👌", "😱", "😴"];
        for stage in ["accepted", "done", "failed", "held"] {
            assert!(allowed.contains(&super::reaction(stage).unwrap()));
        }
        assert!(allowed.contains(&super::RECEIVED));
        assert_eq!(super::reaction("received"), None);
        assert_eq!(super::reaction("cleared"), None);
    }
}
