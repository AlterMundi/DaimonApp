//! A paired human's typed stop order interrupts only the running turn of the
//! topic it was written in (see `crate::stop_phrase`).
//!
//! It is the same scoped interruption as `/interrupt` in that topic, so every
//! harness keeps its own supported cancel: the Claude console its native
//! interrupt key, Codex `turn/interrupt`, ACP harnesses their cancel, and a
//! worker without a negotiated interrupt its bounded abort. The order is
//! consumed as a control and never replayed as a prompt. Gateway confirms in
//! that topic only what it observed: "stopped" when the harness confirmed a
//! native interruption, otherwise that only Gateway's collector ended.
use super::*;

const CONFIRM_WITHIN: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

/// Record that a person ordered this turn to stop, so that the failure guard
/// does not read it as a failure of the session.
pub(super) fn mark(shared: &AppShared, turn: Option<i64>) {
    if let Some(turn) = turn
        && let Err(error) = shared.store.mark_person_stopped(turn)
    {
        tracing::warn!(turn, "The person's stop was not recorded: {error:#}");
    }
}

impl App {
    /// Interrupt the running turn of `key` for a typed stop order. False when
    /// no turn runs there: the text is then an ordinary message.
    pub(super) async fn stop_order_interrupt(&self, key: SessionKey, update: Option<i64>) -> bool {
        let started = std::time::Instant::now();
        let turn = self
            .shared
            .store
            .stop_order_running_turn(key)
            .ok()
            .flatten();
        if !self.interrupt_session(key).await {
            return false;
        }
        self.confirm_stop_order(key, turn, started, update);
        true
    }

    /// Announce, once the interrupted turn released its writer, that it stopped.
    pub(super) fn confirm_stop_order(
        &self,
        key: SessionKey,
        turn: Option<i64>,
        started: std::time::Instant,
        update: Option<i64>,
    ) {
        let app = self.clone();
        tokio::spawn(async move {
            let released = app.interrupted_turn_released(key, CONFIRM_WITHIN).await;
            let elapsed = started.elapsed();
            let mut native = false;
            if released && let Some(turn) = turn {
                // The harness outcome is recorded right after the writer release.
                for _ in 0..30 {
                    native = app
                        .shared
                        .store
                        .stop_order_native_confirmed(turn)
                        .unwrap_or(false);
                    if native {
                        break;
                    }
                    tokio::time::sleep(POLL).await;
                }
            }
            let outcome = match (released, native) {
                (true, true) => StopOutcome::Stopped(elapsed),
                (true, false) => StopOutcome::CollectorOnly,
                (false, _) => StopOutcome::Pending,
            };
            let label = super::routing::label(&app.shared, key);
            let spanish = matches!(
                app.shared.config.telegram.human_request_language,
                crate::config::HumanRequestLanguage::Es
            );
            let text = stop_confirmation(spanish, &label, outcome);
            if let Err(error) = app.shared.store.audit(
                None,
                "stop_order_interrupt",
                serde_json::json!({
                    "chat_id": key.chat_id,
                    "thread_id": key.thread_id,
                    "update_id": update,
                    "turn": turn,
                    "writer_released": released,
                    "native_stop_confirmed": native,
                    "elapsed_ms": elapsed.as_millis() as u64,
                }),
            ) {
                tracing::warn!("Stop order receipt was not recorded: {error:#}");
            }
            tracing::info!(
                thread_id = key.thread_id,
                released,
                native,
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

#[derive(Clone, Copy, Debug)]
enum StopOutcome {
    /// The harness confirmed the native interruption.
    Stopped(Duration),
    /// Gateway's collector ended, but the harness confirmed no native stop.
    CollectorOnly,
    /// The turn has not released its writer yet.
    Pending,
}

fn stop_confirmation(spanish: bool, label: &str, outcome: StopOutcome) -> String {
    match (spanish, outcome) {
        (true, StopOutcome::Stopped(elapsed)) => {
            format!(
                "Paré el turno de #{label} ({:.1} s).",
                elapsed.as_secs_f64()
            )
        }
        (true, StopOutcome::CollectorOnly) => format!(
            "Corté el turno de #{label} en el Gateway, pero el harness no confirmó que se detuvo; puede seguir trabajando."
        ),
        (true, StopOutcome::Pending) => {
            format!("Pedí parar el turno de #{label}; todavía no terminó. No se reenvía nada.")
        }
        (false, StopOutcome::Stopped(elapsed)) => {
            format!(
                "Stopped the turn in #{label} ({:.1} s).",
                elapsed.as_secs_f64()
            )
        }
        (false, StopOutcome::CollectorOnly) => format!(
            "Ended Gateway's collector for #{label}, but the harness did not confirm a stop; it may still be working."
        ),
        (false, StopOutcome::Pending) => {
            format!("Asked the turn in #{label} to stop; it has not ended yet. Nothing is resent.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{StopOutcome, stop_confirmation};
    use std::time::Duration;

    #[test]
    fn confirmation_claims_a_stop_only_when_the_harness_confirmed_it() {
        assert_eq!(
            stop_confirmation(
                true,
                "test",
                StopOutcome::Stopped(Duration::from_millis(1240))
            ),
            "Paré el turno de #test (1.2 s)."
        );
        assert!(
            stop_confirmation(true, "test", StopOutcome::CollectorOnly)
                .contains("no confirmó que se detuvo")
        );
        assert!(
            stop_confirmation(true, "test", StopOutcome::Pending)
                .starts_with("Pedí parar el turno de #test")
        );
        assert_eq!(
            stop_confirmation(
                false,
                "t7",
                StopOutcome::Stopped(Duration::from_millis(300))
            ),
            "Stopped the turn in #t7 (0.3 s)."
        );
    }
}
