//! A paired human's typed stop order interrupts only the running turn of the
//! topic it was written in (see `crate::stop_phrase`).
//!
//! It is the same scoped interruption as `/interrupt` in that topic, so every
//! harness keeps its own supported cancel: the Claude console its native
//! interrupt key, Codex `turn/interrupt`, ACP harnesses their cancel, and a
//! worker without a negotiated interrupt its bounded abort. The order is
//! consumed as a control and never replayed as a prompt. Gateway confirms the
//! interruption visibly in that topic once the turn released its writer.
use super::*;

const CONFIRM_WITHIN: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

impl App {
    /// Interrupt the running turn of `key` for a typed stop order. False when
    /// no turn runs there: the text is then an ordinary message.
    pub(super) async fn stop_order_interrupt(&self, key: SessionKey, update: Option<i64>) -> bool {
        let started = std::time::Instant::now();
        if !self.interrupt_session(key).await {
            return false;
        }
        self.confirm_stop_order(key, started, update);
        true
    }

    /// Announce, once the interrupted turn released its writer, that it stopped.
    pub(super) fn confirm_stop_order(
        &self,
        key: SessionKey,
        started: std::time::Instant,
        update: Option<i64>,
    ) {
        let app = self.clone();
        tokio::spawn(async move {
            let stopped = app.interrupted_turn_released(key, CONFIRM_WITHIN).await;
            let elapsed = started.elapsed();
            let label = super::routing::label(&app.shared, key);
            let spanish = matches!(
                app.shared.config.telegram.human_request_language,
                crate::config::HumanRequestLanguage::Es
            );
            let text = stop_confirmation(spanish, &label, stopped.then_some(elapsed));
            if let Err(error) = app.shared.store.audit(
                None,
                "stop_order_interrupt",
                serde_json::json!({
                    "chat_id": key.chat_id,
                    "thread_id": key.thread_id,
                    "update_id": update,
                    "stopped": stopped,
                    "elapsed_ms": elapsed.as_millis() as u64,
                }),
            ) {
                tracing::warn!("Stop order receipt was not recorded: {error:#}");
            }
            tracing::info!(
                thread_id = key.thread_id,
                stopped,
                elapsed_ms = elapsed.as_millis() as u64,
                "Typed stop order interrupted the topic's running turn"
            );
            if app.shared.config.telegram.enabled
                && let Err(error) = app
                    .send_plain_status(
                        key.chat_id,
                        (key.thread_id != 0).then_some(key.thread_id),
                        &text,
                    )
                    .await
            {
                tracing::warn!("Stop order confirmation was not delivered: {error:#}");
            }
        });
    }

    /// Whether the interrupted turn of `key` released its writer in time.
    async fn interrupted_turn_released(&self, key: SessionKey, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let interrupted = self.workers.lock().await.get(&key).is_some_and(|worker| {
                worker
                    .cancel
                    .lock()
                    .expect("cancel mutex poisoned")
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
            });
            if !interrupted {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

fn stop_confirmation(spanish: bool, label: &str, elapsed: Option<Duration>) -> String {
    match (spanish, elapsed) {
        (true, Some(elapsed)) => format!(
            "Paré el turno de #{label} ({:.1} s).",
            elapsed.as_secs_f64()
        ),
        (true, None) => {
            format!("Pedí parar el turno de #{label}; todavía no terminó. No se reenvía nada.")
        }
        (false, Some(elapsed)) => format!(
            "Stopped the turn in #{label} ({:.1} s).",
            elapsed.as_secs_f64()
        ),
        (false, None) => {
            format!("Asked the turn in #{label} to stop; it has not ended yet. Nothing is resent.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::stop_confirmation;
    use std::time::Duration;

    #[test]
    fn confirmation_names_the_topic_and_the_measured_time() {
        assert_eq!(
            stop_confirmation(true, "test", Some(Duration::from_millis(1240))),
            "Paré el turno de #test (1.2 s)."
        );
        assert!(stop_confirmation(true, "test", None).starts_with("Pedí parar el turno de #test"));
        assert_eq!(
            stop_confirmation(false, "t7", Some(Duration::from_millis(300))),
            "Stopped the turn in #t7 (0.3 s)."
        );
    }
}
