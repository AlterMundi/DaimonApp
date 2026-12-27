//! Fixtures of steering, live progress and native acceptance in the turns of a
//! Claude-served general: a fixture Claude worker, a disposable database, no
//! provider.
use super::tests::cold_interaction_config;
use super::*;

/// A Claude-served general whose worker can hold its turn open: `steer`
/// offers steering and waits for one correction, `reject` reads one
/// correction and, at a release file, proves it unsent, `serial` offers none and
/// waits for a release file, `interrupt` offers steering with the native
/// interrupt, input acceptance and progress, reports the input receipt and
/// waits for an interrupt, `uncertain` takes one correction without a receipt.
/// Other texts complete at once.
#[cfg(unix)]
async fn claude_general_steer_fixture(
    mode: &str,
) -> (
    App,
    tempfile::TempDir,
    std::path::PathBuf,
    String,
    SessionKey,
) {
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("steer.sqlite");
    let log = root.path().join("frames.jsonl");
    let transport = root.path().join("transport.py");
    let worker = root.path().join("worker.py");
    std::fs::write(
        &transport,
        r#"
import json, sys
input = json.load(sys.stdin)
source = input["source"]
print(json.dumps(dict(schema="dm.runtime.status/v1", integrity="ok", manifest_hash="a"*64,
                 being_ref=source["being_ref"], local_origin=dict(
                     incarnation_id="incarnation:test", embodiment_id=source["embodiment_id"]))))
"#,
    )
    .unwrap();
    std::fs::write(&worker, r#"
import json, os, sys, time, traceback
log, mode = sys.argv[1], sys.argv[2]
def fail(kind, value, tb):
    with open(log + ".err", "a") as f:
        f.write("".join(traceback.format_exception(kind, value, tb)))
sys.excepthook = fail
def record(frame):
    with open(log, "a") as f:
        f.write(json.dumps(frame) + "\n")
first = json.loads(sys.stdin.readline())
record(first)
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
native = first["resume"]["sessionId"] if first.get("resume") else first["freshNativeSessionId"]
extra = {"workspace": first["workspace"]} if "workspace" in first else {}
if mode in ("steer", "interrupt", "uncertain", "reject"):
    extra["steering"] = True
if mode == "interrupt":
    extra.update(targetedInterrupt=True, inputAcceptance=True, workAcceptance=True, progressStream=True)
print(json.dumps(dict(ids, type="prepare_submission", nativeSessionId=native, sessionScope="a"*64, **extra)), flush=True)
ack = json.loads(sys.stdin.readline())
assert ack["committed"] is True
hold = "Hold" in first["text"]
if mode in ("steer", "interrupt", "uncertain", "reject"):
    assert ack.get("steering") is True
if mode == "interrupt":
    record(dict(ack, type="decision"))
if hold and mode == "interrupt":
    if ack.get("observeAcceptance"):
        print(json.dumps(dict(ids, type="input_accepted", nativeSessionId=native)), flush=True)
    print(json.dumps(dict(ids, type="steer_ready")), flush=True)
    stop = json.loads(sys.stdin.readline())
    record(stop)
    assert stop["type"] == "interrupt"
    print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="interrupted", sessionId=native,
                          cancelled=[], steerSubmitted=[]))), flush=True)
elif hold and mode == "uncertain":
    # The correction was written, but no receipt says it entered the turn.
    print(json.dumps(dict(ids, type="steer_ready")), flush=True)
    steer = json.loads(sys.stdin.readline())
    record(steer)
    print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                          steerSubmitted=[steer["id"]], text="Answered the first"))), flush=True)
elif hold and mode == "reject":
    # The correction is read but never written to the session: the outcome
    # proves it unsent once the release file appears.
    print(json.dumps(dict(ids, type="steer_ready")), flush=True)
    steer = json.loads(sys.stdin.readline())
    record(steer)
    while not os.path.exists(log + ".release"):
        time.sleep(0.02)
    print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                          steerSubmitted=[], text="Answered the first"))), flush=True)
elif hold and mode == "steer":
    print(json.dumps(dict(ids, type="steer_ready")), flush=True)
    steer = json.loads(sys.stdin.readline())
    assert steer["type"] == "steer"
    record(steer)
    print(json.dumps(dict(ids, type="steer_accepted", ids=[steer["id"]])), flush=True)
    print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                          steerSubmitted=[steer["id"]], text="Answered both"))), flush=True)
else:
    if hold:
        while not os.path.exists(log + ".release"):
            time.sleep(0.02)
    out = dict(phase="completed", sessionId=native, text="Reviewed: " + first["text"][:40])
    if mode in ("steer", "interrupt", "uncertain", "reject"):
        out["steerSubmitted"] = []
    print(json.dumps(dict(ids, type="outcome", outcome=out)), flush=True)
"#).unwrap();
    let mut config = cold_interaction_config(database, root.path().into(), 100);
    let interaction = config.interaction.as_mut().unwrap();
    interaction.telegram_entry_projection = true;
    interaction.claude_foreground = Some(
        serde_json::from_value(json!({
            "transport":{"command":["/usr/bin/python3",transport],
                "source":{"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                    "embodiment_id":"fixture-receiver"},"timeout_seconds":5},
            "worker_command":["/usr/bin/python3",worker,&log,mode,"--topic-models-v1"],
            "interaction_direct": true
        }))
        .unwrap(),
    );
    interaction.general_harness = Some(crate::execution::Harness::Claude);
    interaction.validate().unwrap();
    let entry = interaction.entry();
    let app = App::bootstrap(config).await.unwrap();
    app.ensure_session(entry, 100).unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "retained-codex-thread")
        .unwrap();
    let binding = app
        .shared
        .store
        .interaction_presentation_list(100, entry, 0, 0)
        .unwrap()["binding"]
        .as_str()
        .unwrap()
        .to_owned();
    (app, root, log, binding, entry)
}

#[cfg(unix)]
async fn submit_general_text(app: &App, binding: &str, text: &str) -> String {
    let id = uuid::Uuid::now_v7().to_string();
    let submitted = stopping::command(
        app,
        100,
        &format!(
            "input submit-human {}",
            serde_json::json!({"binding":binding,"id":id,"text":text})
        ),
        None,
    )
    .await
    .unwrap();
    assert_eq!(submitted["target"], "claude");
    id
}

#[cfg(unix)]
async fn general_reply(app: &App, id: &str) -> serde_json::Value {
    for _ in 0..400 {
        let status = stopping::command(app, 100, &format!("input status {id}"), None)
            .await
            .unwrap();
        if status["claude_reply"].is_object() {
            return status;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("general input {id} has no reply");
}

#[cfg(unix)]
async fn wait_for_general_steer(app: &App, log: &std::path::Path) -> i64 {
    for _ in 0..400 {
        if let Some(active) = app.shared.general_steer.lock().unwrap().as_ref() {
            return active.turn_id;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!(
        "the general turn never offered steering: {:?} {:?}",
        std::fs::read_to_string(log.with_extension("jsonl.err")),
        std::fs::read_to_string(log)
    );
}

#[cfg(unix)]
fn worker_frames(log: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Reserve one Live context return of the general (not heartbeat attention).
#[cfg(unix)]
fn reserve_general_return(
    app: &App,
    entry: SessionKey,
    binding: &str,
) -> crate::store::ReturnDispatch {
    use serde_json::json;
    let dialogue = uuid::Uuid::now_v7().to_string();
    let generation = uuid::Uuid::now_v7().to_string();
    let live = |value: serde_json::Value| {
        app.shared
            .store
            .live_context(100, entry, serde_json::from_value(value).unwrap())
            .unwrap()
    };
    live(json!({"action":"open","dialogue":dialogue,"generation":generation,"binding":binding}));
    live(
        json!({"action":"append","dialogue":dialogue,"generation":generation,
        "source":uuid::Uuid::now_v7().to_string(),"role":"assistant","text":"Spoken context","interrupted":true}),
    );
    live(
        json!({"action":"checkpoint_needed","dialogue":dialogue,"generation":generation,
        "reason":"tokens","tokens":105000,"usage_kind":"observed"}),
    );
    let selected = app
        .shared
        .store
        .native_foreground_reserve(100, entry, &dialogue)
        .unwrap()
        .unwrap();
    assert!(selected.attention_generation.is_none());
    selected
}

/// A paired human's message to a busy Claude general enters the running turn
/// through the steer admission and receipt journal, as Codex does, instead of
/// waiting for the next turn. Both originals are answered by that one turn.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_takes_a_human_message_into_its_running_turn() {
    let (app, _root, log, binding, entry) = claude_general_steer_fixture("steer").await;
    let first = submit_general_text(&app, &binding, "Hold: plan the release").await;
    let local = wait_for_general_steer(&app, &log).await;
    let second = submit_general_text(&app, &binding, "Also check the tests").await;
    let first_reply = general_reply(&app, &first).await;
    let second_reply = general_reply(&app, &second).await;
    assert_eq!(first_reply["claude_reply"]["text"], "Answered both");
    assert_eq!(second_reply["claude_reply"]["text"], "Answered both");

    let frames = worker_frames(&log);
    assert_eq!(frames.len(), 2, "{frames:#?}");
    assert_eq!(frames[0]["humanOriginal"], true);
    assert_eq!(frames[1]["type"], "steer");
    assert_eq!(frames[1]["id"], second.as_str());
    assert_eq!(frames[1]["text"], "Also check the tests");
    let store = &app.shared.store;
    for id in [&first, &second] {
        let input = store.conversation_input_read(100, entry, id).unwrap();
        assert_eq!(input.phase, "claude_replied");
        assert_eq!(input.local_turn, Some(local));
    }
    // The steer is withdrawn with its turn; the general is idle again.
    assert!(app.shared.general_steer.lock().unwrap().is_none());
    let items = store.topic_publication_inventory(100).unwrap()["items"].clone();
    // The inventory lists newest first; the echo order is original(s), reply.
    let kinds: Vec<_> = items
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .map(|item| item["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        kinds,
        [
            "portable_general_original",
            "portable_general_original",
            "portable_general_exchange"
        ],
        "{items:#?}"
    );
}

/// An attributed return (here a Live context return) reaching a busy Claude
/// general enters its running turn when the worker negotiated steering; its
/// reservation is accepted once and the delivery is settled with the turn.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_takes_an_attributed_return_into_its_running_turn() {
    let (app, _root, log, binding, entry) = claude_general_steer_fixture("steer").await;
    let first = submit_general_text(&app, &binding, "Hold: summarize the day").await;
    let local = wait_for_general_steer(&app, &log).await;
    let selected = reserve_general_return(&app, entry, &binding);
    let (return_id, attempt, name) = (selected.id.clone(), selected.attempts, selected.name);
    workflows::deliver(&app, selected).await.unwrap();
    assert_eq!(
        general_reply(&app, &first).await["claude_reply"]["text"],
        "Answered both"
    );
    let delivery = crate::store::general_delivery_id(name, &return_id, attempt);
    let mut record = None;
    for _ in 0..200 {
        record = app.shared.store.general_delivery(&delivery).unwrap();
        if record.as_ref().is_some_and(|r| r.phase == "delivered") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let record = record.unwrap();
    assert_eq!(record.phase, "delivered");
    assert_eq!(record.local_turn, Some(local));
    let frames = worker_frames(&log);
    assert_eq!(frames.len(), 2, "{frames:#?}");
    assert_eq!(frames[1]["type"], "steer");
    assert_eq!(frames[1]["id"], record.input_id.as_str());
    assert!(
        frames[1]["text"]
            .as_str()
            .unwrap()
            .starts_with("[Gateway internal return")
    );
    // Accepted once: the reservation is no longer known-unsent context.
    assert!(
        app.shared
            .store
            .workflow_native_dispatch(&return_id)
            .is_err()
    );
}

/// Without a steering offer from the worker the general keeps its queued
/// behavior: the human's message and an attributed return each take their own
/// next turn after the running one.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_queues_follow_ups_when_the_worker_offers_no_steering() {
    let (app, _root, log, binding, entry) = claude_general_steer_fixture("serial").await;
    let first = submit_general_text(&app, &binding, "Hold: draft the note").await;
    for _ in 0..400 {
        if !worker_frames(&log).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(app.shared.general_steer.lock().unwrap().is_none());
    let second = submit_general_text(&app, &binding, "Then send it").await;
    let selected = reserve_general_return(&app, entry, &binding);
    let delivery =
        crate::store::general_delivery_id(selected.name, &selected.id, selected.attempts);
    workflows::deliver(&app, selected).await.unwrap();
    assert_eq!(
        app.shared
            .store
            .conversation_input_read(100, entry, &second)
            .unwrap()
            .phase,
        "queued"
    );
    std::fs::write(log.with_extension("jsonl.release"), "").unwrap();
    assert_eq!(
        general_reply(&app, &first).await["claude_reply"]["text"],
        "Reviewed: Hold: draft the note"
    );
    assert_eq!(
        general_reply(&app, &second).await["claude_reply"]["text"],
        "Reviewed: Then send it"
    );
    for _ in 0..200 {
        if app
            .shared
            .store
            .general_delivery(&delivery)
            .unwrap()
            .is_some_and(|r| r.phase == "delivered")
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let frames = worker_frames(&log);
    assert_eq!(frames.len(), 3, "{frames:#?}");
    assert!(frames.iter().all(|frame| frame["type"] != "steer"));
    assert_eq!(frames[1]["text"], "Then send it");
    assert_eq!(frames[2]["humanOriginal"], false);
}

/// With the Codex general (the default) the Claude general steer route is
/// never used, even with a Claude worker configured: a return to a running
/// Codex turn is still a native tool output on the session worker's handle.
#[cfg(unix)]
#[tokio::test]
async fn codex_general_keeps_its_own_steer_path_when_claude_is_configured() {
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let mut config =
        cold_interaction_config(root.path().join("codex.sqlite"), root.path().into(), 100);
    let interaction = config.interaction.as_mut().unwrap();
    interaction.claude_foreground = Some(
        serde_json::from_value(json!({
            "transport":{"command":["/usr/bin/false"],
                "source":{"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                    "embodiment_id":"fixture-receiver"},"timeout_seconds":5},
            "worker_command":["/usr/bin/false"],
            "interaction_direct": true
        }))
        .unwrap(),
    );
    interaction.validate().unwrap();
    let entry = interaction.entry();
    let app = App::bootstrap(config).await.unwrap();
    app.ensure_session(entry, 100).unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "entry-native")
        .unwrap();
    assert!(general::claude(&app.shared, entry).is_none());
    let session = app.shared.store.get_session(entry).unwrap().unwrap();
    let local = app
        .shared
        .store
        .record_turn_started(
            session.id,
            &TurnRequest {
                session_key: entry,
                from_user_id: 100,
                prompt: "running".into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            },
        )
        .unwrap();
    let handle = |sender| ActiveTurnSteerHandle {
        harness: crate::execution::Harness::Codex,
        turn_id: local,
        attributed_root: false,
        claude_goal_clear: Default::default(),
        physical_turn: Arc::new(StdMutex::new(None)),
        sender,
        attachments: Arc::new(SteeredFiles::default()),
        controller_hint: None,
        steer_gate: Default::default(),
        steer_modes: Default::default(),
    };
    let (codex_tx, mut codex_rx) = mpsc::unbounded_channel();
    let (claude_tx, mut claude_rx) = mpsc::unbounded_channel();
    let (turn_tx, _turn_rx) = mpsc::unbounded_channel();
    app.workers.lock().await.insert(
        entry,
        SessionWorkerHandle {
            sender: turn_tx,
            cancel: Arc::new(StdMutex::new(None)),
            steer: Arc::new(StdMutex::new(Some(handle(codex_tx)))),
        },
    );
    // Even a stale Claude general handle is ignored by the Codex general.
    *app.shared.general_steer.lock().unwrap() = Some(handle(claude_tx));
    let binding = app
        .shared
        .store
        .interaction_presentation_list(100, entry, 0, 0)
        .unwrap()["binding"]
        .as_str()
        .unwrap()
        .to_owned();
    let selected = reserve_general_return(&app, entry, &binding);
    workflows::deliver(&app, selected).await.unwrap();
    let steer = codex_rx.recv().await.unwrap();
    assert!(steer.tool_output.is_some());
    assert!(steer.text.is_empty());
    assert!(
        steer
            .client_message_id
            .as_deref()
            .unwrap()
            .starts_with("workflow-return:")
    );
    assert!(claude_rx.try_recv().is_err());
    let _ = steer.response.send(Ok(Some("codex-turn".into())));
}

/// Wait until a general original leaves its running phase.
#[cfg(unix)]
async fn settled_general_input(
    app: &App,
    entry: SessionKey,
    id: &str,
) -> crate::store::ConversationInput {
    for _ in 0..400 {
        let input = app
            .shared
            .store
            .conversation_input_read(100, entry, id)
            .unwrap();
        if !matches!(input.phase.as_str(), "queued" | "sending") {
            return input;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("general input {id} never settled");
}

/// Once a general turn negotiated steering (and with it the worker's native
/// interrupt), a typed `/interrupt` or stop order in the general stops that
/// turn natively, as in Telegram: the worker receives its interrupt, the stop
/// is confirmed only from the native receipt, and the order is consumed as a
/// control: never a steer, never a turn of its own, never replayed.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_stop_order_interrupts_its_steering_turn_natively() {
    for order in ["/interrupt", "pará"] {
        let (app, _root, log, binding, entry) = claude_general_steer_fixture("interrupt").await;
        let first = submit_general_text(&app, &binding, "Hold: long work").await;
        let local = wait_for_general_steer(&app, &log).await;
        assert!(!app.shared.store.stop_order_native_confirmed(local).unwrap());
        let stop = submit_general_text(&app, &binding, order).await;
        let interrupted = settled_general_input(&app, entry, &first).await;
        assert_eq!(interrupted.phase, "claude_unconfirmed", "{order}");
        // The failure guard reads this order: the turn is no failure.
        let ordered = format!("person_stopped_turn:{local}");
        assert!(
            app.shared
                .store
                .bot_state_value(&ordered)
                .unwrap()
                .is_some()
        );
        assert_eq!(interrupted.local_turn, Some(local));
        assert!(
            app.shared.store.stop_order_native_confirmed(local).unwrap(),
            "{order}"
        );
        let consumed = app
            .shared
            .store
            .conversation_input_read(100, entry, &stop)
            .unwrap();
        assert_eq!(consumed.phase, "interruption", "{order}");
        assert_eq!(consumed.local_turn, None);
        let frames = worker_frames(&log);
        assert_eq!(
            frames
                .iter()
                .map(|f| f["type"].as_str().unwrap_or("start"))
                .collect::<Vec<_>>(),
            ["start", "decision", "interrupt"],
            "{order}: {frames:#?}"
        );
        assert_eq!(frames[1]["targetedInterrupt"], true);
        assert!(app.shared.general_steer.lock().unwrap().is_none());
    }
}

/// Without a running turn a stop phrase is an ordinary original of the
/// general: it takes its own turn and is answered.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_stop_phrase_without_a_running_turn_is_an_ordinary_message() {
    let (app, _root, log, binding, _entry) = claude_general_steer_fixture("interrupt").await;
    let id = submit_general_text(&app, &binding, "pará").await;
    assert_eq!(
        general_reply(&app, &id).await["claude_reply"]["text"],
        "Reviewed: pará"
    );
    assert_eq!(worker_frames(&log)[0]["text"], "pará");
}

/// The paired human's original of a Claude-served general records the
/// worker's native input receipt, shown as observed acceptance in its status,
/// as a routed Claude topic does. With Telegram disabled no live progress is
/// negotiated: an app-only general shows no preview.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_records_native_acceptance_of_a_human_original() {
    let (app, _root, log, binding, _entry) = claude_general_steer_fixture("interrupt").await;
    let first = submit_general_text(&app, &binding, "Hold: inspect the queue").await;
    wait_for_general_steer(&app, &log).await;
    let status = stopping::command(&app, 100, &format!("input status {first}"), None)
        .await
        .unwrap();
    assert_eq!(status["phase"], "sending");
    assert_eq!(status["native_acceptance"], "observed");
    let decision = &worker_frames(&log)[1];
    assert_eq!(decision["observeAcceptance"], true);
    assert_eq!(decision["requireWork"], true);
    assert!(!app.shared.config.telegram.enabled);
    assert!(decision.get("progressStream").is_none(), "{decision:#?}");
    assert!(
        app.stop_order_interrupt(
            app.shared.config.interaction.as_ref().unwrap().entry(),
            None
        )
        .await
    );
}

/// A paired human's Telegram original of a Claude-served general gets the
/// same second-stage receipt (the accepted reaction) as a routed Claude topic
/// once the worker reports its native input receipt, and only then.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_telegram_original_records_the_accepted_reaction() {
    let (app, _root, log, _binding, entry) = claude_general_steer_fixture("interrupt").await;
    let update: crate::telegram::Update = serde_json::from_value(serde_json::json!({
        "update_id":7301,"message":{"message_id":7301,"message_thread_id":entry.thread_id,
        "from":{"id":100,"is_bot":false,"first_name":"Fixture"},
        "chat":{"id":entry.chat_id,"type":"private"},"text":"Hold: inspect the queue"}}))
    .unwrap();
    assert!(app.shared.store.admit_update(&update).unwrap());
    let submitted =
        conversation_inputs::submit_general_telegram(&app, 100, 7301, "Hold: inspect the queue")
            .await
            .unwrap();
    assert_eq!(submitted["target"], "claude");
    wait_for_general_steer(&app, &log).await;
    let status = stopping::command(
        &app,
        100,
        &format!("input status {}", submitted["id"].as_str().unwrap()),
        None,
    )
    .await
    .unwrap();
    assert_eq!(status["native_acceptance"], "observed");
    // Telegram is disabled in the fixture, so the reaction is still unclaimed.
    assert_eq!(
        app.shared.store.claim_reaction_lifecycle().unwrap(),
        vec![(entry.chat_id, 7301, "accepted".to_owned())]
    );
    assert!(app.stop_order_interrupt(entry, None).await);
}

/// A Claude-served general's Telegram original and the Telegram steer its
/// running turn took in both finish with that turn's answer: the lifecycle
/// claims done for each once, and the earlier acceptance is not sent after.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_telegram_originals_finish_with_the_answering_turn() {
    let (app, root, log, _binding, entry) = claude_general_steer_fixture("steer").await;
    let mut ids = Vec::new();
    for (update_id, text) in [
        (7401, "Hold: plan the release"),
        (7402, "Also check the tests"),
    ] {
        let update: crate::telegram::Update = serde_json::from_value(serde_json::json!({
            "update_id":update_id,"message":{"message_id":update_id,"message_thread_id":entry.thread_id,
            "from":{"id":100,"is_bot":false,"first_name":"Fixture"},
            "chat":{"id":entry.chat_id,"type":"private"},"text":text}}))
        .unwrap();
        assert!(app.shared.store.admit_update(&update).unwrap());
        let submitted = conversation_inputs::submit_general_telegram(&app, 100, update_id, text)
            .await
            .unwrap();
        ids.push(submitted["id"].as_str().unwrap().to_owned());
        if update_id == 7401 {
            wait_for_general_steer(&app, &log).await;
        }
    }
    for id in &ids {
        assert_eq!(
            general_reply(&app, id).await["claude_reply"]["text"],
            "Answered both"
        );
    }
    // Telegram is disabled in the fixture: the reply's echo is not sent, so
    // the answered originals are not done yet.
    assert!(
        app.shared
            .store
            .claim_reaction_lifecycle()
            .unwrap()
            .iter()
            .all(|(_, _, stage)| stage != "done")
    );
    // Telegram's receipt for the echoed reply is the observed answer.
    let db = rusqlite::Connection::open(root.path().join("steer.sqlite")).unwrap();
    // The publisher reserves the echo's part, then Telegram returns its
    // message: simulated here, as the fixture has no Telegram.
    let reserved = db
        .execute(
            "INSERT INTO topic_publication_parts(publication,part,body,phase)
             SELECT id,1,body,'ready' FROM topic_publications WHERE kind='portable_general_exchange'",
            [],
        )
        .unwrap();
    assert_eq!(reserved, 1);
    db.execute(
        "UPDATE topic_publication_parts SET phase='sent',message_id=9001",
        [],
    )
    .unwrap();
    assert_eq!(
        app.shared.store.claim_reaction_lifecycle().unwrap(),
        vec![
            (entry.chat_id, 7401, "done".to_owned()),
            (entry.chat_id, 7402, "done".to_owned())
        ]
    );
    assert!(
        app.shared
            .store
            .claim_reaction_lifecycle()
            .unwrap()
            .is_empty()
    );
}

/// The live progress gate of a general original is the routed Claude gate
/// plus the general's Telegram projection: a preview is published only where
/// the reply it precedes is echoed.
#[test]
fn general_progress_follows_the_routed_gate_and_the_telegram_projection() {
    let root = tempfile::tempdir().unwrap();
    let mut config = cold_interaction_config(root.path().join("p.sqlite"), root.path().into(), 100);
    config.telegram.enabled = true;
    config.telegram.use_message_drafts = true;
    let interaction = config.interaction.as_mut().unwrap();
    interaction.telegram_entry_projection = true;
    let entry = interaction.entry();
    let cfg = config.interaction.clone().unwrap();
    let gate = |telegram: &crate::config::TelegramConfig,
                cfg: &crate::interaction::InteractionConfig,
                key: SessionKey,
                paired: bool| {
        super::foreground::general_live_progress(telegram, cfg, key, paired)
    };
    // The fixture general is a private chat topic, which takes drafts.
    assert!(entry.chat_id > 0);
    assert!(gate(&config.telegram, &cfg, entry, true));
    let group = SessionKey::new(-entry.chat_id, Some(entry.thread_id));
    let mut grouped = cfg.clone();
    grouped.chat_id = group.chat_id;
    assert!(!gate(&config.telegram, &grouped, group, true));
    assert!(!gate(&config.telegram, &cfg, entry, false));
    let mut app_only = cfg.clone();
    app_only.telegram_entry_projection = false;
    assert!(!gate(&config.telegram, &app_only, entry, true));
    let mut disabled = config.telegram.clone();
    disabled.enabled = false;
    assert!(!gate(&disabled, &cfg, entry, true));
    let mut no_drafts = config.telegram.clone();
    no_drafts.use_message_drafts = false;
    assert!(!gate(&no_drafts, &cfg, entry, true));
}

/// A correction written to the worker without its receipt may have reached
/// the native session: it settles unconfirmed and is never replayed, neither
/// as a steer nor as a turn of its own.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_never_replays_an_unconfirmed_steer() {
    let (app, _root, log, binding, entry) = claude_general_steer_fixture("uncertain").await;
    let first = submit_general_text(&app, &binding, "Hold: plan the release").await;
    let local = wait_for_general_steer(&app, &log).await;
    let second = submit_general_text(&app, &binding, "Also check the tests").await;
    assert_eq!(
        general_reply(&app, &first).await["claude_reply"]["text"],
        "Answered the first"
    );
    for _ in 0..200 {
        if app
            .shared
            .store
            .conversation_input_read(100, entry, &second)
            .unwrap()
            .phase
            != "steering"
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let unconfirmed = app
        .shared
        .store
        .conversation_input_read(100, entry, &second)
        .unwrap();
    assert_eq!(unconfirmed.phase, "claude_unconfirmed");
    assert_eq!(unconfirmed.local_turn, Some(local));
    // Give a wrongful replay time to start, then prove none did.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let frames = worker_frames(&log);
    assert_eq!(frames.len(), 2, "{frames:#?}");
    assert_eq!(frames[1]["type"], "steer");
    assert!(app.shared.general_steer.lock().unwrap().is_none());
}

/// A steer the worker proves unsent keeps the human's order: a later original
/// arriving while that steer is unresolved is held, never entered into the
/// running turn ahead of it, and both then take their own turns in ingress
/// order.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_keeps_ingress_order_when_a_steer_is_refused() {
    let (app, _root, log, binding, entry) = claude_general_steer_fixture("reject").await;
    let first = submit_general_text(&app, &binding, "Hold: plan the release").await;
    let local = wait_for_general_steer(&app, &log).await;
    let second = submit_general_text(&app, &binding, "Also check the tests").await;
    for _ in 0..400 {
        if worker_frames(&log).len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let third = submit_general_text(&app, &binding, "And the changelog").await;
    let store = &app.shared.store;
    assert_eq!(
        store
            .conversation_input_read(100, entry, &second)
            .unwrap()
            .phase,
        "steering"
    );
    // Held behind the unresolved steer, not entered into the running turn.
    let held = store.conversation_input_read(100, entry, &third).unwrap();
    assert_eq!(held.phase, "retained");
    assert_eq!(held.local_turn, None);
    std::fs::write(log.with_extension("jsonl.release"), "").unwrap();
    assert_eq!(
        general_reply(&app, &first).await["claude_reply"]["text"],
        "Answered the first"
    );
    let second_reply = general_reply(&app, &second).await;
    let third_reply = general_reply(&app, &third).await;
    assert!(
        second_reply["claude_reply"]["text"]
            .as_str()
            .unwrap()
            .contains("Also check the tests")
    );
    assert!(
        third_reply["claude_reply"]["text"]
            .as_str()
            .unwrap()
            .contains("And the changelog")
    );
    let frames = worker_frames(&log);
    assert_eq!(frames.len(), 4, "{frames:#?}");
    assert_eq!(frames[1]["type"], "steer");
    assert_eq!(frames[1]["id"], second.as_str());
    assert!(
        frames[2]["text"]
            .as_str()
            .unwrap()
            .contains("Also check the tests")
    );
    assert!(
        frames[3]["text"]
            .as_str()
            .unwrap()
            .contains("And the changelog")
    );
    for id in [&second, &third] {
        let input = store.conversation_input_read(100, entry, id).unwrap();
        assert_eq!(input.phase, "claude_replied");
        assert_ne!(input.local_turn, Some(local));
    }
}

/// A delivery steer refused because the turn requires a fresh execution was
/// proven unsent, like a rejection: it keeps the reservation's bounded retry
/// (`retained_unsent`), as a human steer is requeued, and is never uncertain.
#[test]
fn a_fresh_execution_refusal_proves_a_general_steer_unsent() {
    use crate::codex::CodexSteerError;
    for error in [
        CodexSteerError::FreshExecutionRequired,
        CodexSteerError::Rejected("refused".into()),
    ] {
        assert!(conversation_inputs::steer_proven_unsent(&error));
        assert_eq!(
            general::delivery_steer_phase(Ok(Err(error))),
            ("retained_unsent", None)
        );
    }
    let undetermined = CodexSteerError::Undetermined("unconfirmed".into());
    assert!(!conversation_inputs::steer_proven_unsent(&undetermined));
    assert_eq!(
        general::delivery_steer_phase(Ok(Err(undetermined))),
        ("uncertain", None)
    );
    assert_eq!(
        general::delivery_steer_phase(Ok(Ok(Some("native".into())))),
        ("accepted", Some("native".into()))
    );
}

/// An original requeued behind a refused steer carries a hold until it is
/// admitted. Admission clears it whether the queue takes the original or
/// declines it, so a later return to `retained` (a quota continuation) never
/// leaves a stale hold that would hold every later original of the session.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_admission_clears_a_requeued_steer_hold() {
    let (app, root, log, binding, entry) = claude_general_steer_fixture("serial").await;
    let first = submit_general_text(&app, &binding, "Hold: plan the release").await;
    let mut queued = Vec::new();
    for n in 0..5 {
        queued.push(submit_general_text(&app, &binding, &format!("Follow-up {n}")).await);
    }
    let store = &app.shared.store;
    let db = rusqlite::Connection::open(root.path().join("steer.sqlite")).unwrap();
    let held = |id: &str| -> bool {
        db.query_row(
            "SELECT json_extract(doc,'$.general_steer_held') IS NOT NULL FROM conversation_inputs WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    };
    let phases: Vec<String> = queued
        .iter()
        .map(|id| store.conversation_input_read(100, entry, id).unwrap().phase)
        .collect();
    let pending = phases.iter().filter(|phase| *phase == "queued").count();
    // The running original still counts as queued: four in all.
    assert_eq!(pending, 3, "{phases:?}");
    // Requeue one queued original as a refused steer leaves it: retained,
    // held behind the steer, then offered to admission.
    let requeued = &queued[0];
    db.execute(
        "UPDATE conversation_inputs SET phase='retained',
           doc=json_set(doc,'$.general_steer_held',json('true')) WHERE id=?1",
        [requeued],
    )
    .unwrap();
    // Three are queued: admission takes it.
    let input = store.conversation_input_read(100, entry, requeued).unwrap();
    assert!(store.queue_portable_turn(&input).unwrap());
    assert!(!held(requeued));
    // Four are queued: admission declines it, and the hold is gone too.
    let declined = queued
        .iter()
        .zip(&phases)
        .find(|(_, phase)| *phase != "queued")
        .map(|(id, _)| id.clone())
        .unwrap();
    db.execute(
        "UPDATE conversation_inputs SET phase='retained',
           doc=json_set(doc,'$.general_steer_held',json('true')) WHERE id=?1",
        [&declined],
    )
    .unwrap();
    let input = store
        .conversation_input_read(100, entry, &declined)
        .unwrap();
    assert!(!store.queue_portable_turn(&input).unwrap());
    assert_eq!(
        store
            .conversation_input_read(100, entry, &declined)
            .unwrap()
            .phase,
        "retained_unsent"
    );
    assert!(!held(&declined));
    std::fs::write(log.with_extension("jsonl.release"), "").unwrap();
    general_reply(&app, &first).await;
}

/// A paired human's Telegram photo sent while the Claude general's turn runs
/// enters that turn as a steer, as text does: the caption and a reference to
/// the retained original, no fresh turn, both answered by the running turn.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_takes_a_telegram_photo_into_its_running_turn() {
    let (app, root, log, binding, entry) = claude_general_steer_fixture("steer").await;
    let first = submit_general_text(&app, &binding, "Hold: review the dashboard").await;
    let local = wait_for_general_steer(&app, &log).await;
    let download = root.path().join("chart.png");
    std::fs::write(&download, b"synthetic chart bytes").unwrap();
    let files = crate::files::retain_downloads(
        &app.shared.config.db_path,
        &[crate::models::LocalAttachment {
            path: download,
            file_name: "chart.png".into(),
            mime_type: Some("image/png".into()),
            kind: crate::models::AttachmentKind::Image,
            transcript: None,
        }],
    )
    .unwrap();
    let update: crate::telegram::Update = serde_json::from_value(serde_json::json!({
        "update_id":7501,"direct_human_attachment":true,"message":{"message_id":7501,
        "message_thread_id":entry.thread_id,
        "from":{"id":100,"is_bot":false,"first_name":"Fixture"},
        "chat":{"id":entry.chat_id,"type":"private"},"caption":"See this chart",
        "photo":[{"file_id":"chart","file_unique_id":"chart","width":2,"height":2}]}}))
    .unwrap();
    assert!(app.shared.store.admit_update(&update).unwrap());
    let submitted = conversation_inputs::submit_general_telegram_original(
        &app,
        100,
        7501,
        "See this chart",
        files,
        None,
    )
    .await
    .unwrap();
    let photo = submitted["id"].as_str().unwrap().to_owned();
    assert_eq!(
        general_reply(&app, &first).await["claude_reply"]["text"],
        "Answered both"
    );
    assert_eq!(
        general_reply(&app, &photo).await["claude_reply"]["text"],
        "Answered both"
    );
    let frames = worker_frames(&log);
    assert_eq!(frames.len(), 2, "{frames:#?}");
    assert_eq!(frames[1]["type"], "steer");
    assert_eq!(frames[1]["id"], photo.as_str());
    let text = frames[1]["text"].as_str().unwrap();
    assert!(
        text.starts_with("From: Telegram\nSee this chart\n[Retained original file attachments]\n"),
        "{text}"
    );
    let references: serde_json::Value = serde_json::from_str(text.lines().nth(3).unwrap()).unwrap();
    let path = references[0]["local_path"].as_str().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"synthetic chart bytes");
    let input = app
        .shared
        .store
        .conversation_input_read(100, entry, &photo)
        .unwrap();
    assert_eq!(input.phase, "claude_replied");
    assert_eq!(input.local_turn, Some(local));
}

/// A paired human's Telegram voice clip sent while the Claude general's turn
/// runs enters that turn as a steer once its transcript is committed, as text
/// does: the transcript with its machine-transcription attribution, then the
/// reference to the retained original clip, no fresh turn, both answered by
/// the running turn.
/// A spoken slash is ordinary speech and steers too.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_takes_a_telegram_voice_transcript_into_its_running_turn() {
    let (app, root, log, binding, entry) = claude_general_steer_fixture("steer").await;
    let first = submit_general_text(&app, &binding, "Hold: review the dashboard").await;
    let local = wait_for_general_steer(&app, &log).await;
    let update: crate::telegram::Update = serde_json::from_value(serde_json::json!({
        "update_id":7601,"direct_human_attachment":true,"message":{"message_id":7601,
        "message_thread_id":entry.thread_id,
        "from":{"id":100,"is_bot":false,"first_name":"Fixture"},
        "chat":{"id":entry.chat_id,"type":"private"},
        "voice":{"file_id":"telegram-voice-file","mime_type":"audio/ogg"}}}))
    .unwrap();
    assert!(app.shared.store.admit_update(&update).unwrap());
    let bytes: &[u8] = b"OggS synthetic general voice";
    let digest = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes));
    let download = root.path().join("voice.ogg");
    std::fs::write(&download, bytes).unwrap();
    let clip = crate::voice::retain_telegram_clip(
        &app.shared.config.db_path,
        &crate::models::LocalAttachment {
            path: download,
            file_name: "voice.ogg".into(),
            mime_type: Some("audio/ogg".into()),
            kind: crate::models::AttachmentKind::Voice,
            transcript: None,
        },
        7601,
        &digest,
    )
    .unwrap();
    let voice = crate::store::ConversationVoice {
        transcription_profile: None,
        avatar_interrupt: None,
        preserve_original: None,
        audio_sha256: digest.clone(),
        mime: "audio/ogg".into(),
        capture_stop: None,
        transcription: Some(crate::voice::TranscriptSource {
            audio_sha256: digest.clone(),
            telegram_file_id: Some("telegram-voice-file".into()),
            capture_id: None,
            capture_stop: None,
            configured_transcriber: "fixture-asr".into(),
            actual_transcriber: None,
            committed_at: "2026-12-10T00:00:00Z".into(),
            audio_millis: 1200,
            preparation_millis: 1,
            transcription_millis: 1,
            interpretation: "Machine transcription of the original human voice clip".into(),
        }),
    };
    let submitted = conversation_inputs::submit_general_telegram_original(
        &app,
        100,
        7601,
        "/también mirá los tests",
        vec![clip.clone()],
        Some(voice),
    )
    .await
    .unwrap();
    let spoken = submitted["id"].as_str().unwrap().to_owned();
    assert_eq!(
        general_reply(&app, &first).await["claude_reply"]["text"],
        "Answered both"
    );
    assert_eq!(
        general_reply(&app, &spoken).await["claude_reply"]["text"],
        "Answered both"
    );
    let frames = worker_frames(&log);
    assert_eq!(frames.len(), 2, "{frames:#?}");
    assert_eq!(frames[1]["type"], "steer");
    assert_eq!(frames[1]["id"], spoken.as_str());
    let text = frames[1]["text"].as_str().unwrap();
    let (packet, references) = text
        .split_once("\n[Retained original file attachments]\n")
        .expect(text);
    assert!(
        packet.starts_with(
            "[Machine transcription of the human's clip]\nFrom: Telegram\nSource: Telegram voice clip\n"
        ) && packet.contains(&digest)
            && packet.ends_with("/también mirá los tests"),
        "{text}"
    );
    let references: Vec<serde_json::Value> =
        serde_json::from_str(references.split_once('\n').unwrap().0).unwrap();
    assert_eq!(references.len(), 1, "{references:?}");
    assert_eq!(references[0]["name"], "telegram-voice-7601.ogg");
    assert_eq!(
        std::fs::read(references[0]["local_path"].as_str().unwrap()).unwrap(),
        bytes
    );
    let input = app
        .shared
        .store
        .conversation_input_read(100, entry, &spoken)
        .unwrap();
    assert_eq!(input.phase, "claude_replied");
    assert_eq!(input.local_turn, Some(local));
}
