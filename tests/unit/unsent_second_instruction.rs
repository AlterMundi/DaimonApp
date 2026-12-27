//! A Codex turn that fails before `turn/start` sent nothing. What was offered
//! to it while it opened its session goes back to the queue and runs once, in
//! order; what a turn may have sent stays uncertain. Included from
//! `src/app/unsent.rs`: a fixture App Server, no provider.
use super::*;
use crate::app::tests::sample_app;
use crate::interaction::{Instruction, RequestRelation, ReturnRoute, SourceInput, TransportPhase};
use serde_json::json;
use std::path::{Path, PathBuf};

const GENERAL: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 1,
};
const TOPIC: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 9,
};

/// The first `thread/resume` waits for the file `go`: "refuse" answers it with
/// an error; "lose" opens the session and dies on `turn/start` without an
/// answer. Later turns complete.
const APP_SERVER: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
held, go = root / 'held', root / 'go'
first = False
def send(value):
    print(json.dumps(value), flush=True)
for line in sys.stdin:
    request = json.loads(line)
    method, params = request.get('method'), request.get('params') or {}
    if 'id' not in request:
        continue
    result = {}
    if method in ('thread/resume', 'thread/start'):
        if not held.exists():
            first = True
            held.touch()
            while not go.exists():
                time.sleep(.01)
            if go.read_text() == 'refuse':
                send({'id': request['id'], 'error': {'code': -32000, 'message': 'fixture refuses the session'}})
                continue
        result = {'thread': {'id': params.get('threadId', 'fresh')}, 'model': 'fixture-model'}
    elif method == 'thread/goal/get':
        result = {'goal': None}
    elif method in ('turn/start', 'turn/steer'):
        with open(root / 'sent', 'a') as sent:
            for part in params['input']:
                sent.write(json.dumps(part.get('text', '')) + '\n')
        if first:
            sys.exit(1)
        result = {'turn': {'id': 'turn-1'}} if method == 'turn/start' else {'turnId': 'turn-1'}
    send({'id': request['id'], 'result': result})
    if method == 'turn/start':
        thread = params['threadId']
        send({'method': 'turn/started', 'params': {'threadId': thread, 'turn': {'id': 'turn-1', 'status': 'inProgress'}}})
        time.sleep(.3)
        send({'method': 'item/completed', 'params': {'threadId': thread, 'turnId': 'turn-1', 'item': {
            'id': 'answer', 'type': 'agentMessage', 'phase': 'final_answer', 'text': 'Done.'}}})
        send({'method': 'turn/completed', 'params': {'threadId': thread, 'turn': {'id': 'turn-1', 'status': 'completed'}}})
"#;

struct Fixture {
    app: App,
    _db: tempfile::NamedTempFile,
    root: tempfile::TempDir,
}

fn fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let binary: PathBuf = root.path().join("codex");
    std::fs::write(&binary, APP_SERVER).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (mut app, db) = sample_app();
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.codex = CodexRunner::new(binary);
    shared.config.codex.auto_attach_latest_history = false;
    shared.config.telegram.enabled = false;
    shared.telegram =
        crate::telegram::TelegramClient::new("synthetic".into(), "http://127.0.0.1:9".into());
    shared.config.interaction = Some(
        serde_json::from_value(
            json!({"human_id": 100, "chat_id": 100, "topic_id": GENERAL.thread_id,
            "targets": [{"topic_id": TOPIC.thread_id, "name": "Target"}]}),
        )
        .unwrap(),
    );
    for (key, native) in [(GENERAL, "native-general"), (TOPIC, "native-topic")] {
        shared
            .store
            .ensure_session(key, 100, &shared.session_defaults)
            .unwrap();
        shared.store.set_session_codex_thread(key, native).unwrap();
        // The turns run in it.
        std::fs::create_dir_all(&shared.store.get_session(key).unwrap().unwrap().cwd).unwrap();
    }
    Fixture { app, _db: db, root }
}

impl Fixture {
    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// Every text the harness received, in order.
    fn sent(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("sent"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// How often `text` arrived as an input, not as context of another one.
    fn times(&self, text: &str) -> usize {
        self.arrived(&[text]).0[0]
    }

    /// The same for each of `texts`, and whether they came in this order.
    fn arrived(&self, texts: &[&str]) -> (Vec<usize>, bool) {
        let sent = self.sent().join("\n");
        let lines: Vec<_> = sent.lines().collect();
        let places = |text: &&str| -> Vec<usize> {
            let input = |n: &usize| lines[*n].ends_with(text);
            (0..lines.len()).filter(input).collect()
        };
        let places: Vec<_> = texts.iter().map(places).collect();
        (
            places.iter().map(Vec::len).collect(),
            places.concat().is_sorted(),
        )
    }

    /// The person's words in the app for the Topic.
    async fn instruct(&self, text: &str) -> String {
        let store = &self.app.shared.store;
        let event = uuid::Uuid::now_v7().to_string();
        let session = store.get_session(TOPIC).unwrap().unwrap();
        let binding = store
            .interaction_presentation_list(100, TOPIC, 0, 0)
            .unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned();
        store
            .conversation_input_capture_files(
                100,
                TOPIC,
                &binding,
                &event,
                text,
                None,
                None,
                None,
                vec![],
                true,
            )
            .unwrap();
        let (instruction, _) = store
            .interaction_admit(
                &SourceInput {
                    telegram_files: vec![],
                    telegram_album_members: Vec::new(),
                    tribu_source: None,
                    transcription: None,
                    channel: "conversation".into(),
                    event_id: event,
                    update_id: None,
                    human_id: 100,
                    target_sessions: vec![session.id],
                    origin: ReturnRoute {
                        chat_id: 100,
                        thread_id: TOPIC.thread_id,
                        message_id: None,
                    },
                    text: text.into(),
                },
                TOPIC,
                RequestRelation::New,
            )
            .unwrap();
        routing::dispatch(&self.app, &instruction.id, 100)
            .await
            .unwrap();
        instruction.id
    }

    fn instruction(&self, id: &str) -> Instruction {
        self.app
            .shared
            .store
            .interaction_instruction(id, 100)
            .unwrap()
            .unwrap()
    }

    /// The person's words in the app for the general.
    async fn write(&self, text: &str) -> String {
        let id = uuid::Uuid::now_v7().to_string();
        let binding = self
            .app
            .shared
            .store
            .conversation_request_binding(100, GENERAL)
            .unwrap()["binding"]
            .clone();
        let request = json!({"binding": binding, "id": id, "text": text});
        conversation_inputs::command_input(&self.app, 100, &format!("submit {request}"))
            .await
            .unwrap();
        id
    }

    fn written(&self, id: &str) -> String {
        self.app
            .shared
            .store
            .conversation_input_read(100, GENERAL, id)
            .unwrap()
            .phase
    }

    /// The person's Telegram text in the general, as `process_update` takes it.
    fn telegram(&self, update: i64, text: &'static str) -> tokio::task::JoinHandle<()> {
        let store = &self.app.shared.store;
        let received: crate::telegram::Update =
            serde_json::from_value(json!({"update_id": update, "message": {
            "message_id": update, "message_thread_id": GENERAL.thread_id,
            "chat": {"id": 100, "type": "private"},
            "from": {"id": 100, "is_bot": false, "first_name": "Human"}, "text": text}}))
            .unwrap();
        assert!(store.admit_update(&received).unwrap());
        store.begin_update(update).unwrap();
        let app = self.app.clone();
        tokio::spawn(HUMAN_UPDATE_ID.scope(update, async move {
            // An error is that of its notice: there is no Telegram here.
            if let Ok(false) = app.try_steer_active_turn(GENERAL, 100, text).await {
                let request = TurnRequest {
                    session_key: GENERAL,
                    from_user_id: 100,
                    prompt: text.into(),
                    runtime_instructions: None,
                    attachments: vec![],
                    review_mode: None,
                    override_search_mode: None,
                };
                app.enqueue_turn(request, "private").await.unwrap();
            }
        }))
    }

    async fn opening(&self) {
        until("the first turn opens its session", || {
            self.path("held").exists()
        })
        .await;
    }

    fn go(&self, how: &str) {
        let written: &Path = &self.path("go.new");
        std::fs::write(written, how).unwrap();
        std::fs::rename(written, self.path("go")).unwrap();
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..1500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not reached: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn instructions_offered_to_a_turn_that_sent_nothing_run_once_in_order() {
    let x = fixture();
    let first = x.instruct("FIRST-WORDS").await;
    x.opening().await;
    let mut offered = vec![];
    for text in ["SECOND-WORDS", "THIRD-WORDS", "FOURTH-WORDS"] {
        let id = x.instruct(text).await;
        until("it is offered to the opening turn", || {
            x.instruction(&id).phase == TransportPhase::Steering
        })
        .await;
        offered.push(id);
    }
    x.go("refuse");
    until("all are accepted", || {
        offered
            .iter()
            .all(|id| x.instruction(id).phase == TransportPhase::Accepted)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        x.arrived(&["SECOND-WORDS", "THIRD-WORDS", "FOURTH-WORDS"]),
        (vec![1, 1, 1], true),
        "{:#?}",
        x.sent()
    );
    assert_eq!(x.times("FIRST-WORDS"), 0);
    assert_eq!(x.instruction(&first).phase, TransportPhase::RetainedUnsent);
}

/// The receipt of a steer is awaited 10 s; a session can take longer to fail.
#[tokio::test(flavor = "multi_thread")]
async fn an_instruction_whose_receipt_timed_out_before_the_failure_runs_once() {
    let x = fixture();
    x.instruct("FIRST-WORDS").await;
    x.opening().await;
    let second = x.instruct("SECOND-WORDS").await;
    until("its receipt times out", || {
        x.instruction(&second).phase == TransportPhase::Uncertain
    })
    .await;
    x.go("refuse");
    until("it is accepted", || {
        x.instruction(&second).phase == TransportPhase::Accepted
    })
    .await;
    assert_eq!(x.times("SECOND-WORDS"), 1);
}

/// Also when the receipts, awaited 10 s, timed out before the failure.
#[tokio::test(flavor = "multi_thread")]
async fn app_and_telegram_originals_of_the_general_run_once_in_order() {
    for timed_out in [false, true] {
        let x = fixture();
        x.write("FIRST-WORDS").await;
        x.opening().await;
        let second = x.write("SECOND-APP").await;
        let third = x.telegram(3, "THIRD-TELEGRAM");
        let store = &x.app.shared.store;
        let offered = || store.originals_waiting(GENERAL, 100, i64::MAX).unwrap();
        until("both are offered to the opening turn", || {
            offered().len() == 2
                && offered()
                    .iter()
                    .all(|(_, _, state)| matches!(state, crate::store::OriginalState::Offered(_)))
        })
        .await;
        let mut texts = vec!["SECOND-APP", "THIRD-TELEGRAM"];
        if timed_out {
            until("their receipts time out", || offered().is_empty()).await;
            assert_eq!(x.written(&second), "uncertain");
        } else {
            let fourth = x.write("FOURTH-APP").await;
            assert_eq!(x.written(&fourth), "steering");
            texts.push("FOURTH-APP");
        }
        x.go("refuse");
        until("all arrive", || texts.iter().all(|text| x.times(text) > 0)).await;
        third.await.unwrap();
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(
            x.arrived(&texts),
            (vec![1; texts.len()], true),
            "{:#?}",
            x.sent()
        );
        assert_eq!(x.times("FIRST-WORDS"), 0);
    }
}

/// `turn/start` was written and never answered: nobody knows whether the
/// session took it, with what had joined it.
#[tokio::test(flavor = "multi_thread")]
async fn an_instruction_a_turn_may_have_sent_stays_uncertain() {
    let x = fixture();
    x.instruct("FIRST-WORDS").await;
    x.opening().await;
    let second = x.instruct("SECOND-WORDS").await;
    x.go("lose");
    until("it is uncertain", || {
        x.instruction(&second).phase == TransportPhase::Uncertain
    })
    .await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(x.instruction(&second).phase, TransportPhase::Uncertain);
    assert_eq!(x.times("SECOND-WORDS"), 1, "it was sent again");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_original_a_turn_may_have_sent_stays_uncertain() {
    let x = fixture();
    x.write("FIRST-WORDS").await;
    x.opening().await;
    let second = x.write("SECOND-WORDS").await;
    x.go("lose");
    until("it is uncertain", || x.written(&second) == "uncertain").await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(x.written(&second), "uncertain");
    assert_eq!(x.times("SECOND-WORDS"), 1, "it was sent again");
}
