//! What a Codex turn is offered while it prepares or runs. A steer the turn never
//! read was never sent, however the turn ended: it goes back to its place in the
//! queue and runs once, also when its receipt timed out meanwhile. One the turn
//! did read has the outcome the harness gives it, or stays uncertain.
use super::*;

pub(super) struct SteerInbox {
    receiver: mpsc::UnboundedReceiver<CodexSteerRequest>,
    shared: Arc<AppShared>,
    key: SessionKey,
    turn: i64,
}

impl SteerInbox {
    pub(super) fn new(
        receiver: mpsc::UnboundedReceiver<CodexSteerRequest>,
        shared: Arc<AppShared>,
        key: SessionKey,
        turn: i64,
    ) -> Self {
        Self {
            receiver,
            shared,
            key,
            turn,
        }
    }

    /// For the harness, which reads from it.
    pub(super) fn receiver(&mut self) -> &mut mpsc::UnboundedReceiver<CodexSteerRequest> {
        &mut self.receiver
    }
}

impl Drop for SteerInbox {
    fn drop(&mut self) {
        self.receiver.close();
        let unread: Vec<_> = std::iter::from_fn(|| self.receiver.try_recv().ok()).collect();
        if unread.is_empty() {
            return;
        }
        let ids: Vec<_> = unread
            .iter()
            .filter_map(|steer| steer.client_message_id.as_deref())
            .collect();
        let store = &self.shared.store;
        // Before their senders learn it: the queue then waits for all of them.
        if let Err(error) = store
            .steers_never_sent(self.turn, &ids)
            .and_then(|()| routing::requeue_unsent(&self.shared, self.key, self.turn, &ids))
        {
            tracing::warn!(%error, "Steers a turn never read could not all be queued again");
        }
        for steer in unread {
            let _ = steer.response.send(Err(CodexSteerError::Rejected(
                "The turn ended before this was sent".into(),
            )));
        }
    }
}

#[cfg(all(test, unix))]
#[path = "../../tests/unit/unsent_second_instruction.rs"]
mod tests;
