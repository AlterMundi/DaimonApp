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

/// What a worker runs now, or nothing.
pub(super) type CancelSlot = Arc<StdMutex<Option<TurnStop>>>;

/// The cancellation of one execution together with the local turn it became.
/// Whoever takes it keeps both: a person's stop is recorded on the turn that
/// was chosen, never on the one that runs when the order is applied.
#[derive(Clone)]
pub(super) struct TurnStop {
    token: CancellationToken,
    /// The turn, once it is recorded, and whether a person ordered the stop.
    state: Arc<StdMutex<(Option<i64>, bool)>>,
}

impl TurnStop {
    pub(super) fn new(token: CancellationToken) -> Self {
        Self {
            token,
            state: Arc::default(),
        }
    }

    /// This execution is now the recorded turn `turn`. A stop that a person
    /// ordered before that is recorded here.
    pub(super) fn bind(&self, store: &Store, turn: i64) {
        let ordered = {
            let mut state = self.state.lock().expect("turn stop mutex poisoned");
            state.0 = Some(turn);
            state.1
        };
        if ordered {
            record(turn, store.mark_person_stopped(turn));
        }
    }

    /// A person orders this execution to stop: `mark` records it on its turn,
    /// so that the failure guard reads the end of that turn neither as a
    /// failure nor as an answer of the session, and it is cancelled.
    pub(super) fn order(&self, mark: impl FnOnce(i64) -> Result<()>) {
        let turn = {
            let mut state = self.state.lock().expect("turn stop mutex poisoned");
            state.1 = true;
            state.0
        };
        if let Some(turn) = turn {
            record(turn, mark(turn));
        }
        self.token.cancel();
    }

    pub(super) fn turn(&self) -> Option<i64> {
        self.state.lock().expect("turn stop mutex poisoned").0
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }
}

fn record(turn: i64, marked: Result<()>) {
    if let Err(error) = marked {
        tracing::warn!(turn, "The person's stop was not recorded: {error:#}");
    }
}

impl App {
    /// Interrupt the running turn of `key` for a typed stop order. False when
    /// no turn runs there: the text is then an ordinary message.
    pub(super) async fn stop_order_interrupt(&self, key: SessionKey, update: Option<i64>) -> bool {
        let started = std::time::Instant::now();
        let Some(stop) = self.interrupt_worker(key).await else {
            return false;
        };
        self.confirm_stop_order(key, stop, started, update);
        true
    }

    /// Announce, once the interrupted turn released its writer, that it stopped.
    pub(super) fn confirm_stop_order(
        &self,
        key: SessionKey,
        stop: TurnStop,
        started: std::time::Instant,
        update: Option<i64>,
    ) {
        let app = self.clone();
        tokio::spawn(async move {
            let released = app.interrupted_turn_released(key, CONFIRM_WITHIN).await;
            let elapsed = started.elapsed();
            let turn = stop.turn();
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
                    .is_some_and(TurnStop::is_cancelled)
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
    use super::super::{tests::sample_app, *};
    use super::{StopOutcome, TurnStop, stop_confirmation};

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

    const ENTRY: SessionKey = SessionKey {
        chat_id: 100,
        thread_id: 7,
    };
    const BEE: SessionKey = SessionKey {
        chat_id: 100,
        thread_id: 8,
    };

    /// An app whose general is 7, with topic 8 enrolled as `Bee`.
    fn bee_app() -> (App, tempfile::NamedTempFile) {
        let (mut app, db) = sample_app();
        Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
            serde_json::from_value(serde_json::json!({
                "human_id": 100, "chat_id": 100, "topic_id": 7, "telegram_ingress": true,
                "targets": [{"name": "Bee", "topic_id": 8}]
            }))
            .unwrap(),
        );
        for (key, native) in [(ENTRY, "native-entry"), (BEE, "native-bee")] {
            let store = &app.shared.store;
            store
                .ensure_session(key, 100, &app.shared.session_defaults)
                .unwrap();
            store.set_session_codex_thread(key, native).unwrap();
        }
        (app, db)
    }

    fn begin(app: &App) -> i64 {
        let session = app.shared.store.get_session(BEE).unwrap().unwrap().id;
        let request = TurnRequest {
            session_key: BEE,
            from_user_id: 100,
            prompt: "synthetic".into(),
            runtime_instructions: None,
            attachments: vec![],
            review_mode: None,
            override_search_mode: None,
        };
        app.shared
            .store
            .record_turn_started(session, &request)
            .unwrap()
    }

    /// The worker of Bee starts a turn, as every turn does: its cancellation
    /// first, then its recorded turn.
    async fn run(app: &App) -> (TurnStop, i64) {
        let stop = TurnStop::new(CancellationToken::new());
        let mut workers = app.workers.lock().await;
        let worker = workers.entry(BEE).or_insert_with(|| SessionWorkerHandle {
            sender: mpsc::unbounded_channel().0,
            cancel: Arc::default(),
            steer: Arc::default(),
        });
        *worker.cancel.lock().unwrap() = Some(stop.clone());
        let turn = begin(app);
        stop.bind(&app.shared.store, turn);
        (stop, turn)
    }

    async fn fail(app: &App, turn: i64) {
        app.shared
            .store
            .record_turn_finished(turn, "failed", None)
            .unwrap();
        *app.workers.lock().await[&BEE].cancel.lock().unwrap() = None;
    }

    fn marked(app: &App, turn: i64) -> bool {
        app.shared
            .store
            .bot_state_value(&format!("person_stopped_turn:{turn}"))
            .unwrap()
            .is_some()
    }

    /// The guard's notice once three turns of Bee failed in a row.
    fn noticed(app: &App) -> bool {
        let voice = crate::store::NoticeVoice {
            spanish: true,
            general: Some(ENTRY),
            general_quota_resumes: false,
            general_projected: false,
        };
        let now = Utc::now().timestamp();
        app.shared
            .store
            .turn_failure_guard_prepare(100, None, now, &voice)
            .unwrap()
            == vec![BEE]
    }

    /// Telegram: `#Bee ...`, as its text or as the transcript of a voice clip.
    async fn telegram(app: &App, text: &str) {
        let update: crate::telegram::Update = serde_json::from_value(serde_json::json!({
            "update_id": 71, "message": {
                "message_id": 10, "message_thread_id": 7,
                "chat": {"id": 100, "type": "private"},
                "from": {"id": 100, "is_bot": false, "first_name": "Human"},
                "text": text
            }
        }))
        .unwrap();
        app.shared.store.admit_update(&update).unwrap();
        let message = update.message.unwrap();
        assert!(
            HUMAN_UPDATE_ID
                .scope(71, routing::handle(app, &message, 100, text))
                .await
                .unwrap()
        );
    }

    fn web(app: &App, text: &str) -> String {
        let list = app
            .shared
            .store
            .interaction_presentation_list(100, ENTRY, 0, 0)
            .unwrap();
        let id = uuid::Uuid::now_v7().to_string();
        let request = serde_json::json!({"binding": list["binding"], "id": id, "text": text});
        format!("submit {request}")
    }

    /// While a voice Stop is transcribed (or a web one waits its turn), turn A
    /// ends and B starts: the order belongs to A, and B's failure still counts.
    #[tokio::test]
    async fn a_stop_belongs_to_the_turn_that_ran_when_it_was_said() {
        for order in ["#Bee /interrupt", "#Bee pará"] {
            for from_web in [false, true] {
                let (app, _db) = bee_app();
                let (a, first) = run(&app).await;
                let (b, second) = if from_web {
                    // The executions are captured before the ingress lock.
                    let held = app.shared.conversation_ingress.lock().await;
                    let command = web(&app, order);
                    let submitted = conversation_inputs::command_input(&app, 100, &command);
                    tokio::pin!(submitted);
                    assert!(futures_util::poll!(&mut submitted).is_pending());
                    fail(&app, first).await;
                    let next = run(&app).await;
                    drop(held);
                    submitted.await.unwrap();
                    next
                } else {
                    let captured = voice::snapshot(&app).await;
                    fail(&app, first).await;
                    let next = run(&app).await;
                    voice::INTERRUPT_TARGETS
                        .scope(captured, telegram(&app, order))
                        .await;
                    next
                };
                let case = format!("{order} web={from_web}");
                assert!(a.is_cancelled(), "{case}: the chosen turn");
                assert!(!b.is_cancelled(), "{case}: the later turn goes on");
                assert!(!marked(&app, second), "{case}: nor is it marked");
                assert!(!marked(&app, first), "{case}: it had failed on its own");
                fail(&app, second).await;
                assert!(!noticed(&app));
                let (_, third) = run(&app).await;
                fail(&app, third).await;
                assert!(noticed(&app), "{case}: three failures of its own");
            }
        }
    }

    /// The same orders with no change of turn stop and mark the running one.
    #[tokio::test]
    async fn a_stop_marks_the_running_turn_it_chose() {
        for route in ["voice", "text", "web", "topic", "stop", "owner"] {
            let (app, _db) = bee_app();
            let (stop, turn) = run(&app).await;
            match route {
                "voice" => {
                    let captured = voice::snapshot(&app).await;
                    voice::INTERRUPT_TARGETS
                        .scope(captured, telegram(&app, "#Bee /interrupt"))
                        .await;
                }
                "text" => telegram(&app, "#Bee /interrupt").await,
                "web" => {
                    let command = web(&app, "#Bee /interrupt");
                    conversation_inputs::command_input(&app, 100, &command)
                        .await
                        .unwrap();
                }
                "topic" => assert!(app.stop_order_interrupt(BEE, None).await),
                "stop" => assert!(app.stop_session(BEE).await),
                _ => {
                    let answer = owner_interrupt(&app, turn).await;
                    assert_eq!(answer["interruption_requested"], true);
                }
            }
            assert!(stop.is_cancelled(), "{route}");
            assert!(marked(&app, turn), "{route}");
            assert_eq!(stop.turn(), Some(turn));
        }
    }

    async fn owner_interrupt(app: &App, turn: i64) -> serde_json::Value {
        stopping::command(app, 100, &format!("topics interrupt-turn 8 {turn}"), None)
            .await
            .unwrap()
    }

    /// A turn publishes its cancellation before it has a local id: an order in
    /// between is recorded on the turn it becomes.
    #[tokio::test]
    async fn a_stop_before_the_turn_is_recorded_marks_it_when_it_is() {
        let (app, _db) = bee_app();
        let (_, earlier) = run(&app).await;
        let stop = TurnStop::new(CancellationToken::new());
        *app.workers.lock().await[&BEE].cancel.lock().unwrap() = Some(stop.clone());
        assert!(app.interrupt_session(BEE).await);
        assert!(
            !marked(&app, earlier),
            "never what else is recorded running"
        );
        let turn = begin(&app);
        assert!(!marked(&app, turn));
        stop.bind(&app.shared.store, turn);
        assert!(marked(&app, turn));
    }

    /// `topics interrupt-turn` names a turn; the worker runs another one.
    #[tokio::test]
    async fn an_exact_interruption_leaves_another_execution_alone() {
        let (app, _db) = bee_app();
        let (_, named) = run(&app).await;
        let next = TurnStop::new(CancellationToken::new());
        *app.workers.lock().await[&BEE].cancel.lock().unwrap() = Some(next.clone());
        let answer = owner_interrupt(&app, named).await;
        assert_eq!(answer["interruption_requested"], false);
        assert!(!next.is_cancelled());
        assert!(!marked(&app, named));
    }
}
