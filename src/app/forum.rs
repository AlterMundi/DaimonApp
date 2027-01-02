use super::*;

impl App {
    /// Telegram answered that this topic no longer exists. Record that fact in
    /// the topic catalog (lifecycle 'deleted'); never delete the session row,
    /// and never archive it: archiving is the owner's exact choice (#1561).
    pub(super) fn record_topic_missing_in_telegram(&self, key: SessionKey, evidence: &str) {
        if let Err(error) = self.shared.store.observe_topic(
            key,
            None,
            None,
            Some("deleted"),
            serde_json::json!({"kind":"lifecycle_receipt","operation":"telegram_missing","evidence":evidence}),
        ) {
            tracing::warn!(chat_id = key.chat_id, thread_id = key.thread_id, %error,
                "Telegram topic deletion evidence could not be retained");
        }
    }
}
