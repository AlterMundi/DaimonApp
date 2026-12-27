//! One person's originals to a Codex-served general reach its turns in the order
//! they were received, whatever the surface. Included from
//! `src/app/conversation_inputs.rs`.
use super::*;
use crate::app::tests::sample_app;
use tempfile::NamedTempFile;

const GENERAL: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 7,
};

struct General {
    app: App,
    _db: NamedTempFile,
    worker: SessionWorkerHandle,
    queue: mpsc::UnboundedReceiver<QueuedTurn>,
    pending: std::collections::VecDeque<QueuedTurn>,
    missing: std::collections::HashSet<i64>,
}

async fn general() -> General {
    let (mut app, db) = sample_app();
    Arc::get_mut(&mut app.shared).unwrap().config.interaction = Some(
        serde_json::from_value(
            json!({"human_id": 100, "chat_id": 100, "topic_id": GENERAL.thread_id}),
        )
        .unwrap(),
    );
    let store = &app.shared.store;
    store
        .ensure_session(GENERAL, 100, &app.shared.session_defaults)
        .unwrap();
    store
        .set_session_codex_thread(GENERAL, "native-entry")
        .unwrap();
    let (sender, queue) = mpsc::unbounded_channel();
    let worker = SessionWorkerHandle {
        sender,
        cancel: Arc::new(StdMutex::new(None)),
        steer: Arc::new(StdMutex::new(None)),
    };
    app.workers.lock().await.insert(GENERAL, worker.clone());
    General {
        app,
        _db: db,
        worker,
        queue,
        pending: Default::default(),
        missing: Default::default(),
    }
}

impl General {
    /// A turn of the general opens its steering; `started` once the harness
    /// confirmed the native turn.
    fn turn(&self, started: bool) -> mpsc::UnboundedReceiver<CodexSteerRequest> {
        let store = &self.app.shared.store;
        let session = store.get_session(GENERAL).unwrap().unwrap();
        let turn_id = store
            .record_turn_started(session.id, &request("Running"))
            .unwrap();
        store
            .record_turn_native_thread(turn_id, "native-entry")
            .unwrap();
        let (sender, steers) = mpsc::unbounded_channel();
        *self.worker.steer.lock().unwrap() = Some(ActiveTurnSteerHandle {
            harness: crate::execution::Harness::Codex,
            turn_id,
            attributed_root: false,
            claude_goal_clear: Default::default(),
            physical_turn: Arc::new(StdMutex::new(started.then(|| "native-turn".into()))),
            sender,
            attachments: Default::default(),
            controller_hint: None,
            steer_gate: Default::default(),
            steer_modes: Default::default(),
        });
        steers
    }

    async fn app_says(&self, text: &str) {
        let id = uuid::Uuid::now_v7().to_string();
        self.app_says_as(id, text).await;
    }

    async fn app_says_as(&self, id: String, text: &str) {
        let store = &self.app.shared.store;
        let binding = store.conversation_request_binding(100, GENERAL).unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        store
            .conversation_input_capture(100, GENERAL, &binding, &id, text)
            .unwrap();
        let input = store.conversation_input_event(100, &id, E::Queue).unwrap();
        submit(self.app.clone(), input).await.unwrap();
    }

    /// The person's Telegram message reaches the Gateway.
    fn receive(&self, update: i64, text: &str) {
        let store = &self.app.shared.store;
        let update = serde_json::from_value(json!({"update_id": update, "message": {
            "message_id": update, "message_thread_id": GENERAL.thread_id,
            "chat": {"id": 100, "type": "private"},
            "from": {"id": 100, "is_bot": false, "first_name": "Human"}, "text": text}}))
        .unwrap();
        assert!(store.admit_update(&update).unwrap());
        store.begin_update(update.update_id).unwrap();
    }

    /// The harness confirms the native turn.
    async fn native_start(&self) {
        let turn = {
            let slot = self.worker.steer.lock().unwrap();
            let active = slot.as_ref().unwrap();
            *active.physical_turn.lock().unwrap() = Some("native-turn".into());
            active.turn_id
        };
        reconsider_at_native_start(&self.app, GENERAL, 100, turn).await;
    }

    /// The turn ends: what it was offered is refused, a moment later.
    fn end(&self, mut steers: mpsc::UnboundedReceiver<CodexSteerRequest>) {
        *self.worker.steer.lock().unwrap() = None;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            steers.close();
            while let Some(steer) = steers.recv().await {
                refuse(steer);
            }
        });
    }

    async fn next(&mut self) -> Option<QueuedTurn> {
        let next = next_turn(
            &self.app.shared,
            GENERAL,
            &mut self.queue,
            &mut self.pending,
            &mut self.missing,
        );
        tokio::time::timeout(Duration::from_secs(60), next)
            .await
            .ok()
            .flatten()
    }

    /// The worker runs its queue until nothing is left. What reached a turn, as
    /// its original or into it, in that order.
    async fn run(&mut self) -> Vec<String> {
        let mut reached = vec![];
        while let Some(turn) = self.next().await {
            let store = &self.app.shared.store;
            match turn.original().unwrap() {
                OriginalId::App(id) => {
                    if !store
                        .conversation_input_claim_queue_start(100, &id)
                        .unwrap()
                    {
                        continue;
                    }
                }
                OriginalId::Telegram(update) => {
                    let session = store.get_session(GENERAL).unwrap().unwrap();
                    let started = store
                        .record_turn_started(session.id, &turn.request)
                        .unwrap();
                    store.link_update_turn(update, started).unwrap();
                }
            }
            reached.push(turn.request.prompt);
            let mut steers = self.turn(false);
            quiet().await;
            self.native_start().await;
            quiet().await;
            while accept(&mut steers, &mut reached) {
                quiet().await;
            }
            self.end(steers);
        }
        reached
    }
}

/// Everything that can go on now has gone on (the clock of the test is paused).
async fn quiet() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// The harness accepts what the turn was offered. False when that was nothing.
fn accept(
    steers: &mut mpsc::UnboundedReceiver<CodexSteerRequest>,
    reached: &mut Vec<String>,
) -> bool {
    let before = reached.len();
    while let Ok(steer) = steers.try_recv() {
        reached.push(steer.text);
        let _ = steer.response.send(Ok(Some("native-turn".into())));
    }
    reached.len() > before
}

fn request(text: &str) -> TurnRequest {
    TurnRequest {
        session_key: GENERAL,
        from_user_id: 100,
        prompt: text.into(),
        runtime_instructions: None,
        attachments: vec![],
        review_mode: None,
        override_search_mode: None,
    }
}

fn refuse(steer: CodexSteerRequest) {
    let _ = steer.response.send(Err(CodexSteerError::Rejected(
        "active turn finished before turn/steer was accepted".into(),
    )));
}

/// The originals of a sequence, written in the app (A) or in Telegram (T), with
/// a turn that opens, starts and ends before any of them. `late`: Telegram's
/// are dispatched only when the next one was already received.
async fn sequence(originals: &str, open: usize, start: usize, end: usize, late: bool) {
    let mut general = general().await;
    let (telegram, mut updates) = mpsc::unbounded_channel::<i64>();
    let app = general.app.clone();
    // As the dispatcher of a conversation: one at a time.
    tokio::spawn(async move {
        while let Some(update) = updates.recv().await {
            dispatch(&app, update).await;
        }
    });
    let (mut steers, mut reached) = (None, vec![]);
    let mut held = None;
    let steps = originals.chars().map(Some).chain([None, None]);
    for (n, surface) in steps.enumerate() {
        if n == open {
            steers = Some(general.turn(false));
        }
        if n == start {
            general.native_start().await;
        }
        if n == end {
            general.end(steers.take().unwrap());
        }
        quiet().await;
        // What the turn was offered has its receipt after the next arrival.
        let mut offered = vec![];
        if let Some(steers) = steers.as_mut().filter(|_| n >= start) {
            while let Ok(steer) = steers.try_recv() {
                offered.push(steer);
            }
        }
        let before = held.take();
        match surface {
            Some('A') => general.app_says(&name(n)).await,
            Some(_) => {
                general.receive(n as i64, &name(n));
                if late {
                    held = Some(n as i64);
                } else {
                    telegram.send(n as i64).unwrap();
                }
            }
            None => {}
        }
        if let Some(update) = before {
            telegram.send(update).unwrap();
        }
        quiet().await;
        for steer in offered {
            reached.push(steer.text);
            let _ = steer.response.send(Ok(Some("native-turn".into())));
        }
        quiet().await;
    }
    reached.extend(general.run().await);
    let expected: Vec<_> = (0..originals.len()).map(name).collect();
    let got: Vec<_> = reached
        .iter()
        .map(|text| {
            let found = expected.iter().find(|name| text.contains(*name));
            found.cloned().unwrap_or_else(|| text.clone())
        })
        .collect();
    assert_eq!(
        got, expected,
        "{originals}: open {open}, start {start}, end {end}, late {late}"
    );
}

fn name(n: usize) -> String {
    format!("ORIGINAL-{n}")
}

/// As `process_update` does with a text: into the turn, or queued.
async fn dispatch(app: &App, update: i64) {
    let text = name(update as usize);
    HUMAN_UPDATE_ID
        .scope(update, async {
            if !app
                .try_steer_active_turn(GENERAL, 100, &text)
                .await
                .unwrap()
            {
                app.enqueue_turn(request(&text), "private").await.unwrap();
            }
        })
        .await;
    offer_waiting(app, GENERAL, 100).await;
}

/// Before the turn takes input, while it runs and while it ends: at every place
/// of the sequence, each original reaches a turn once, and in order.
async fn at_every_moment(originals: &str) {
    let len = originals.len();
    for late in [false, true] {
        for open in 0..=len {
            for start in open..=len {
                for end in start..=len + 1 {
                    sequence(originals, open, start, end, late).await;
                }
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_app_original_and_two_of_telegram_keep_their_order() {
    at_every_moment("ATT").await;
}

#[tokio::test(start_paused = true)]
async fn a_telegram_original_between_two_of_the_app_keeps_its_place() {
    at_every_moment("ATA").await;
}

#[tokio::test(start_paused = true)]
async fn originals_of_both_surfaces_by_turns_keep_their_order() {
    at_every_moment("ATAT").await;
}

#[tokio::test(start_paused = true)]
async fn originals_that_start_in_telegram_keep_their_order() {
    at_every_moment("TA").await;
}

/// A file takes longer to download than the text after it, and does not hold it
/// back; the person was told so.
#[tokio::test(start_paused = true)]
async fn a_telegram_file_does_not_hold_back_later_text() {
    let general = general().await;
    let mut steers = general.turn(true);
    let file = serde_json::from_value(json!({"update_id": 1, "message": {
        "message_id": 1, "message_thread_id": GENERAL.thread_id,
        "chat": {"id": 100, "type": "private"},
        "from": {"id": 100, "is_bot": false, "first_name": "Human"},
        "document": {"file_id": "f", "file_unique_id": "f"}, "caption": "THE-FILE"}}))
    .unwrap();
    assert!(general.app.shared.store.admit_update(&file).unwrap());
    general.app.shared.store.begin_update(1).unwrap();
    general.app_says("LATER-TEXT").await;
    assert!(steers.try_recv().unwrap().text.contains("LATER-TEXT"));
}

/// An app message kept in the engines' journal is captured after what came in
/// from Telegram later, and still has its place before it.
#[tokio::test(start_paused = true)]
async fn an_app_original_kept_in_the_journal_keeps_its_place() {
    let mut general = general().await;
    let id = uuid::Uuid::now_v7().to_string();
    general.app.shared.store.reserve_app_place(&id).unwrap();
    general.receive(1, &name(1));
    general.app_says_as(id, &name(0)).await;
    dispatch(&general.app, 1).await;
    let reached = general.run().await;
    assert_eq!(reached.len(), 2);
    assert!(reached[0].contains(&name(0)) && reached[1].contains(&name(1)));
}

/// Originals that never reach the queue delay it once, together, and not again.
#[tokio::test(start_paused = true)]
async fn the_queue_waits_once_for_originals_that_never_come() {
    let mut general = general().await;
    general.receive(1, "NEVER-DISPATCHED");
    general.receive(2, "NEVER-DISPATCHED");
    for n in 3..6 {
        general.app_says(&name(n)).await;
    }
    let before = tokio::time::Instant::now();
    for n in 3..6 {
        let turn = general.next().await.unwrap();
        assert!(turn.request.prompt.contains(&name(n)));
        let Some(OriginalId::App(id)) = turn.original() else {
            panic!("not of the app");
        };
        let store = &general.app.shared.store;
        assert!(
            store
                .conversation_input_claim_queue_start(100, &id)
                .unwrap()
        );
    }
    let waited = before.elapsed();
    assert!(
        waited >= ORDER_WAIT && waited < ORDER_WAIT * 2,
        "{waited:?}"
    );
}

/// The queue is put in order without moving what has no place in it.
#[test]
fn only_the_originals_change_places() {
    let mut pending = std::collections::VecDeque::from(["r1", "5", "r2", "9", "3", "r3", "4"]);
    in_received_order(&mut pending, |turn| turn.parse().ok());
    assert_eq!(pending, ["r1", "3", "r2", "4", "5", "r3", "9"]);
}
