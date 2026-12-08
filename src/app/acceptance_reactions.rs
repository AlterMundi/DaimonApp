//! Stage two of the visible Telegram receipt on a human's original:
//! stage one (`RECEIVED`) is set when the Gateway receives the message,
//! stage two (`ACCEPTED`) replaces it once the selected harness natively
//! accepted the message, so the model has it and is preparing its reply.
//! Both are best effort; a failed reaction never affects the input.
use super::*;

/// The Gateway received the message.
pub(super) const RECEIVED: &str = "👀";
/// The harness natively accepted it: the model is preparing the reply.
pub(super) const ACCEPTED: &str = "✍";

/// Send the acceptances recorded since the last wake, once each. Called
/// where acceptance already wakes the topic projection, from any harness.
pub(super) fn wake(shared: &Arc<AppShared>) {
    if !shared.config.telegram.enabled || !shared.config.telegram.acknowledge_human_messages {
        return;
    }
    let claimed = match shared.store.claim_acceptance_reactions() {
        Ok(claimed) => claimed,
        Err(error) => {
            tracing::debug!(%error, "Native acceptance reactions unavailable");
            return;
        }
    };
    for (chat, message) in claimed {
        let telegram = shared.telegram.clone();
        tokio::spawn(async move {
            if let Err(error) = telegram.set_message_reaction(chat, message, ACCEPTED).await {
                tracing::debug!(%error, "Telegram did not accept the native acceptance reaction");
            }
        });
    }
}
