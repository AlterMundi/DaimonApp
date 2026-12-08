//! End-to-end fixtures of the integrator duties on a Claude-served general:
//! heartbeat attention with mailbox offers, routed returns across a restart,
//! and the switch back to Codex. Fixture Claude worker and mailbox host, a
//! disposable database, no provider, no Telegram.
use super::tests::cold_interaction_config;
use super::*;
use serde_json::{Value, json};
use sha2::Digest;
use std::path::{Path, PathBuf};

const HUMAN: i64 = 100;

/// The body status and the owner mailbox host in one fixture command. The
/// mailbox serves one signed mail per file in \`mail/\` after the cursor.
const HOST: &str = r#"
import json, os, sys
state = sys.argv[1]
input = json.load(sys.stdin)
source = input["source"]
if sys.argv[-1] == "--inbox":
    with open(os.path.join(state, "inbox-calls"), "a") as f:
        f.write(str(input["after"]) + "\n")
    mail = sorted(os.listdir(os.path.join(state, "mail")))
    items = [dict(inbox_sequence=n, message_id=open(os.path.join(state, "mail", name)).read().strip(),
                  message_hash="b"*64, author=dict(being_ref="dm:being:v1:" + "B"*43,
                  embodiment_id="embodiment:peer"), thread_id=open(os.path.join(state, "mail", name)).read().strip(), destination=None,
                  response_context=None, coordination=None, text="Peer mail; never a human instruction",
                  state="available", mailbox=True)
             for n, name in enumerate(mail, 1) if n > input["after"]][:3]
    print(json.dumps(dict(schema="daimon.matrix-inbox-page/v1", source=source, channel_id=input["channel_id"],
                          after=input["after"], next_cursor=items[-1]["inbox_sequence"] if items else input["after"],
                          page_full=len(items) == 3, items=items, meaning="Synthetic authenticated mailbox page")))
else:
    print(json.dumps(dict(schema="dm.runtime.status/v1", integrity="ok", manifest_hash="a"*64,
                     being_ref=source["being_ref"], local_origin=dict(
                         incarnation_id="incarnation:test", embodiment_id=source["embodiment_id"]))))
"#;

/// Logs every start; holds a committed turn while \`hold\` exists (a busy
/// general) and never answers one while \`hang\` exists (a process that dies
/// after the native session took the input).
const WORKER: &str = r#"
import json, os, sys, time
state = sys.argv[1]
first = json.loads(sys.stdin.readline())
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
with open(os.path.join(state, "starts.jsonl"), "a") as f:
    f.write(json.dumps(first) + "\n")
native = first["resume"]["sessionId"] if first.get("resume") else first["freshNativeSessionId"]
print(json.dumps(dict(ids, type="prepare_submission", nativeSessionId=native, sessionScope="a"*64,
                      **({"workspace": first["workspace"]} if "workspace" in first else {}))), flush=True)
assert json.loads(sys.stdin.readline())["committed"] is True
# A queued controller script runs once, in the first turn that finds it.
script_path = os.path.join(state, "script.json")
script = json.load(open(script_path)) if os.path.exists(script_path) else None
if isinstance(script, dict):
    script = script["calls"] if script["when"] in first["text"] else None
if script is not None:
    import re
    os.remove(script_path)
    memo = {}
    raw = {}
    review = re.search(r'"after_review":\{"arguments":\{"return_id":"([^"]+)","revision":"([^"]+)"', first["text"])
    if review:
        memo["RETURN"], memo["REVISION"] = review.group(1), review.group(2)
    for call, (operation, arguments) in enumerate(script, 1):
        text = json.dumps(arguments)
        for k, v in raw.items():
            text = text.replace('"$' + k + '"', v)
        for k, v in memo.items():
            if k == "CATALOG_NEXT":
                text = text.replace('"$' + k + '"', v)
            text = text.replace("$" + k, v)
        print(json.dumps(dict(ids, type="controller_call", nativeSessionId=native, callId=call,
                              operation=operation, arguments=json.loads(text))), flush=True)
        reply = json.loads(sys.stdin.readline())
        with open(os.path.join(state, "replies.jsonl"), "a") as f:
            f.write(json.dumps(dict(operation=operation, success=reply["success"], text=reply["text"])) + "\n")
        try:
            body = json.loads(reply["text"])
        except Exception:
            body = None
        if isinstance(body, dict) and "target_binding" in body:
            raw["BINDING"] = json.dumps(body["target_binding"])
        if isinstance(body, dict) and isinstance(body.get("snapshot"), dict):
            memo["GOAL_REVISION"] = str(body["snapshot"].get("revision"))
        if isinstance(body, dict) and isinstance(body.get("control"), dict) and "id" in body["control"]:
            memo["CONTROL"] = body["control"]["id"]
        if isinstance(body, dict) and body.get("inputs"):
            first_input = body["inputs"][0]
            if "instruction" in first_input:
                memo["PARENT"] = first_input["instruction"]
            if "input_ref" in first_input:
                memo["INPUT"] = str(first_input["input_ref"])
        if isinstance(body, dict) and isinstance(body.get("ids"), list) and body["ids"]:
            memo["TASK_ID"] = body["ids"][0]
        if operation == "human_task" and isinstance(body, dict) and "revision" in body:
            memo["REV_TASK"] = body["revision"]
        if operation == "capabilities" and isinstance(body, dict) and body.get("next_cursor") is not None:
            memo["CATALOG_NEXT"] = str(body["next_cursor"])
while os.path.exists(os.path.join(state, "hang")):
    time.sleep(0.05)
while first["humanOriginal"] and os.path.exists(os.path.join(state, "hold")):
    time.sleep(0.05)
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                      text="Reviewed: " + first["text"][:60]))), flush=True)
"#;

struct Fixture {
    _root: tempfile::TempDir,
    state: PathBuf,
    config: Config,
    entry: SessionKey,
}

impl Fixture {
    fn new(mailbox: bool, routed: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        std::fs::create_dir_all(state.join("mail")).unwrap();
        let host = root.path().join("host.py");
        let worker = root.path().join("worker.py");
        std::fs::write(&host, HOST).unwrap();
        std::fs::write(&worker, WORKER).unwrap();
        let body = json!({"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
            "embodiment_id":"fixture-receiver"});
        let mut config = cold_interaction_config(
            root.path().join("general.sqlite"),
            root.path().into(),
            HUMAN,
        );
        let interaction = config.interaction.as_mut().unwrap();
        interaction.telegram_entry_projection = true;
        interaction.native_routed_returns = routed;
        interaction.general_harness = Some(crate::execution::Harness::Claude);
        interaction.claude_foreground = Some(
            serde_json::from_value(json!({
                "transport":{"command":["/usr/bin/python3",host,state],"source":body,"timeout_seconds":5},
                "worker_command":["/usr/bin/python3",worker,state,"--topic-models-v1"],
                "interaction_direct": true
            }))
            .unwrap(),
        );
        if mailbox {
            interaction.matrix_inbox_channel = Some("tribe".into());
            interaction.matrix_transport = Some(
                serde_json::from_value(json!({
                    "command":["/usr/bin/python3",host,state,"x"],"source":body,"timeout_seconds":5,
                    "native_funding_binding":null,"native_host_restrictions":null
                }))
                .unwrap(),
            );
        }
        interaction.validate().unwrap();
        let entry = interaction.entry();
        Self {
            _root: root,
            state,
            config,
            entry,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.state.join(name)
    }

    fn mail(&self, name: &str) -> String {
        let id = uuid::Uuid::now_v7().to_string();
        std::fs::write(self.state.join("mail").join(name), &id).unwrap();
        id
    }

    fn starts(&self) -> Vec<Value> {
        std::fs::read_to_string(self.path("starts.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn flag(path: &Path, on: bool) {
    if on {
        std::fs::write(path, "").unwrap();
    } else {
        let _ = std::fs::remove_file(path);
    }
}

async fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    for _ in 0..400 {
        if let Some(value) = probe() {
            return value;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("Timed out waiting for {what}");
}

fn deliveries(app: &App, entry: SessionKey) -> Vec<Value> {
    app.shared
        .store
        .general_deliveries(HUMAN, entry, 64)
        .unwrap()
}

fn heartbeat(app: &App, entry: SessionKey, command: Value) -> Value {
    app.shared
        .store
        .heartbeat_control(HUMAN, entry, serde_json::from_value(command).unwrap())
        .unwrap()
}

/// Owner-selected finite heartbeat with the configured mailbox as its source.
fn configure_mailbox_heartbeat(app: &App, entry: SessionKey) {
    let expiry = Utc::now().timestamp_millis() + 3_600_000;
    let generation = heartbeat(app, entry, json!({"action":"pause"}))["generation"].clone();
    heartbeat(
        app,
        entry,
        json!({"action":"configure_resources","generation":generation,"contract":{
            "contract_id":uuid::Uuid::now_v7().to_string(),"max_provider_attempts":64,
            "provider_attempts_per_execution":3,"max_request_bytes":1048576,
            "execution_seconds":90,"expires_at_unix_ms":expiry}}),
    );
    let status = heartbeat(
        app,
        entry,
        json!({"action":"configure_producer","generation":generation,"contract":{
            "interval_seconds":30,"max_checks":16,"expires_at_unix_ms":expiry,
            "matrix_replies":false,"workflows":false,
            "matrix_inbox":{"source":{"being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                "embodiment_id":"fixture-receiver"},"channel_id":"tribe"}}}),
    );
    for lane in [
        "messaging",
        "workflow_returns",
        "reports",
        "session_progress",
    ] {
        let control = &status["lanes"][lane];
        if control["paused"] == true {
            heartbeat(
                app,
                entry,
                json!({"action":"resume_lane","lane":lane,"generation":control["generation"]}),
            );
        }
    }
    heartbeat(
        app,
        entry,
        json!({"action":"resume","generation":generation}),
    );
}

async fn human_original(app: &App, entry: SessionKey, text: &str) -> String {
    let binding = app
        .shared
        .store
        .interaction_presentation_list(HUMAN, entry, 0, 0)
        .unwrap()["binding"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = uuid::Uuid::now_v7().to_string();
    let submitted = stopping::command(
        app,
        HUMAN,
        &format!(
            "input submit-human {}",
            json!({"binding":binding,"id":id,"text":text})
        ),
        None,
    )
    .await
    .unwrap();
    assert_eq!(submitted["target"], "claude");
    id
}

async fn reply(app: &App, id: &str) -> Value {
    for _ in 0..400 {
        let status = stopping::command(app, HUMAN, &format!("input status {id}"), None)
            .await
            .unwrap();
        if status["claude_reply"].is_object() {
            return status["claude_reply"].clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("No Claude reply for {id}");
}

async fn tick_now(app: &App, entry: SessionKey) {
    app.shared.store.heartbeat_test_due(HUMAN, entry).unwrap();
    heartbeat::recover_unsent(app).await.unwrap();
    heartbeat::tick(app).await.unwrap();
}

fn echoes(app: &App) -> Vec<(String, String)> {
    app.shared.store.topic_publication_inventory(HUMAN).unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["kind"].as_str().unwrap().to_owned(),
                item["preview"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// The heartbeat journey of one binding identity: the mail is admitted keyed
/// by the general's binding, the heartbeat waits while the Claude general is
/// busy and then delivers one attributed batch exactly once, echoed once.
async fn heartbeat_mailbox_journey(fixture: &Fixture, retained: Option<&str>) -> App {
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let anchor = app
        .shared
        .store
        .get_session(entry)
        .unwrap()
        .unwrap()
        .codex_thread_id
        .unwrap();
    assert!(anchor.starts_with(crate::store::GENERAL_ANCHOR_PREFIX));
    if let Some(thread) = retained {
        // The real cut-over target topic keeps its Codex thread as binding.
        app.shared
            .store
            .set_session_codex_thread(entry, thread)
            .unwrap();
    }
    let binding = retained.map_or(anchor, str::to_owned);
    configure_mailbox_heartbeat(&app, entry);

    // The human's turn keeps the Claude general busy.
    flag(&fixture.path("hold"), true);
    let held = human_original(&app, entry, "Hold the general busy").await;
    wait_for("a busy Claude general", || {
        (app.shared
            .store
            .portable_turn_running(entry, HUMAN)
            .unwrap()
            && fixture.starts().len() == 1)
            .then_some(())
    })
    .await;
    let session = app.shared.store.get_session(entry).unwrap().unwrap();
    assert_eq!(
        general::idle_readiness(&app, &session).await.unwrap(),
        "native_busy"
    );
    let message = fixture.mail("1");
    tick_now(&app, entry).await;
    // Admission is model-free and keyed by the general's binding identity.
    let mailbox = app
        .shared
        .store
        .mailbox_observation_status(HUMAN, entry, Utc::now().timestamp_millis())
        .unwrap();
    assert_eq!(
        (mailbox["state"].as_str(), mailbox["taken"].as_i64()),
        (Some("healthy"), Some(1)),
        "{mailbox}"
    );
    assert_eq!(
        app.shared
            .store
            .get_session(entry)
            .unwrap()
            .unwrap()
            .codex_thread_id
            .as_deref(),
        Some(binding.as_str())
    );
    // Busy: nothing is reserved, queued or sent.
    assert!(deliveries(&app, entry).is_empty());
    assert_eq!(fixture.starts().len(), 1);
    let status = heartbeat(&app, entry, json!({"action":"status"}));
    assert_eq!(status["producer"]["unoffered_inbox"], true, "{status}");

    flag(&fixture.path("hold"), false);
    reply(&app, &held).await;
    tick_now(&app, entry).await;
    let delivered = wait_for("the heartbeat delivery", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["phase"] == "delivered")
    })
    .await;
    assert_eq!(delivered["kind"], "heartbeat_attention");
    // Later checks and recoveries never offer or send it again.
    for _ in 0..2 {
        tick_now(&app, entry).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(deliveries(&app, entry).len(), 1);
    let starts = fixture.starts();
    assert_eq!(starts.len(), 2, "{starts:#?}");
    let (human, duty) = (&starts[0], &starts[1]);
    assert_eq!(human["humanOriginal"], true);
    assert_eq!(duty["humanOriginal"], false);
    assert_eq!(duty["routedHuman"], true);
    let text = duty["text"].as_str().unwrap();
    assert!(text.starts_with("[Gateway internal return · heartbeat_attention]"));
    assert!(text.contains(&format!("matrix-inbox:{message}")), "{text}");
    // The batch continues the general's native session.
    assert_eq!(duty["resume"]["sessionId"], delivered["native_session"]);
    assert_eq!(duty["topicId"], human["topicId"]);
    let status = heartbeat(&app, entry, json!({"action":"status"}));
    assert_eq!(status["producer"]["unoffered_inbox"], false, "{status}");

    // The echo pair of the duty is published once.
    let pairs = wait_for("the duty echo pair", || {
        let items = echoes(&app);
        (items
            .iter()
            .filter(|(kind, _)| kind == "portable_general_exchange")
            .count()
            == 2)
            .then_some(items)
    })
    .await;
    let duty_originals: Vec<_> = pairs
        .iter()
        .filter(|(kind, body)| {
            kind == "portable_general_original" && body.starts_with("Gateway · ")
        })
        .collect();
    assert_eq!(duty_originals.len(), 1, "{pairs:?}");
    app
}

#[cfg(unix)]
#[tokio::test]
async fn claude_general_heartbeat_takes_mailbox_offers_once_on_a_fresh_anchor() {
    let fixture = Fixture::new(true, false);
    heartbeat_mailbox_journey(&fixture, None).await;
}

#[cfg(unix)]
#[tokio::test]
async fn claude_general_heartbeat_takes_mailbox_offers_once_on_a_retained_codex_thread() {
    let fixture = Fixture::new(true, false);
    heartbeat_mailbox_journey(&fixture, Some("retained-codex-thread")).await;
}

/// Routed returns (session request results) reach a Claude general once as
/// attributed next-turn inputs. A restart while one is being sent and another
/// is queued leaves the first uncertain (never replayed) and the second
/// retained unsent, which the bounded recovery then delivers once.
/// The restart scenario: returns the restarted app and the sources of the
/// uncertain and the retained-unsent return.
async fn routed_restart(fixture: &Fixture) -> (App, String, String) {
    let entry = fixture.entry;
    let target = SessionKey::new(entry.chat_id, Some(5));
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "retained-codex-thread")
        .unwrap();
    app.ensure_session(target, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(target, "worker-native")
        .unwrap();

    // One delivered return first: the next ones resume its native session.
    let first = app
        .shared
        .store
        .test_routed_result(entry, target, "first request");
    workflows::returned(app.clone(), &first, HUMAN).unwrap();
    let delivered = wait_for("the first routed return", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["phase"] == "delivered")
    })
    .await;
    assert_eq!(delivered["kind"], "conversation_attention");

    flag(&fixture.path("hang"), true);
    let sending = app
        .shared
        .store
        .test_routed_result(entry, target, "second request");
    workflows::returned(app.clone(), &sending, HUMAN).unwrap();
    wait_for("a return being sent", || {
        deliveries(&app, entry)
            .iter()
            .any(|d| d["phase"] == "sending")
            .then_some(())
    })
    .await;
    let queued = app
        .shared
        .store
        .test_routed_result(entry, target, "third request");
    workflows::returned(app.clone(), &queued, HUMAN).unwrap();
    wait_for("a queued return", || {
        deliveries(&app, entry)
            .iter()
            .any(|d| d["phase"] == "queued")
            .then_some(())
    })
    .await;
    assert_eq!(fixture.starts().len(), 2);

    // The process stops here; a new one opens the same journal.
    app.shared.store.release_instance_lock().unwrap();
    flag(&fixture.path("hang"), false);
    let restarted = App::bootstrap(fixture.config.clone()).await.unwrap();
    let after_restart = phases(&restarted, entry);
    let phase_of = |phase: &str| {
        after_restart
            .iter()
            .filter(|(_, _, p)| p == phase)
            .map(|(source, _, _)| source.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(phase_of("uncertain").len(), 1, "{after_restart:?}");
    assert_eq!(phase_of("retained_unsent").len(), 1, "{after_restart:?}");
    let uncertain = phase_of("uncertain").remove(0);
    let unsent = phase_of("retained_unsent").remove(0);

    (restarted, uncertain, unsent)
}

fn phases(app: &App, entry: SessionKey) -> Vec<(String, u64, String)> {
    let mut rows: Vec<(String, u64, String)> = deliveries(app, entry)
        .iter()
        .map(|d| {
            (
                d["source"].as_str().unwrap().to_owned(),
                d["attempt"].as_u64().unwrap(),
                d["phase"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    rows.sort();
    rows
}

fn sent(starts: &[Value], source: &str) -> usize {
    starts
        .iter()
        .filter(|s| {
            s["text"]
                .as_str()
                .unwrap()
                .contains(&format!("return {source},"))
        })
        .count()
}

#[cfg(unix)]
#[tokio::test]
async fn claude_general_routed_returns_survive_a_restart_without_replay() {
    let fixture = Fixture::new(false, true);
    let entry = fixture.entry;
    let (restarted, uncertain, unsent) = routed_restart(&fixture).await;
    // Bounded recovery: the unsent one is delivered once, the uncertain one never.
    // Bounded recovery never sends either one again. The uncertain delivery
    // may have reached the native session, so the general's next turn cannot
    // silently continue or fork it: the retried attempt is refused before any
    // submission and stays known unsent.
    for _ in 0..3 {
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
        workflows::recover_unsent(&restarted).await.unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let starts = fixture.starts();
    assert_eq!(starts.len(), 2, "{starts:#?}");
    assert_eq!(sent(&starts, &uncertain), 1);
    assert_eq!(sent(&starts, &unsent), 0);
    assert!(starts.iter().all(|s| {
        s["humanOriginal"] == false
            && s["text"]
                .as_str()
                .unwrap()
                .starts_with("[Gateway internal return · conversation_attention]")
    }));
    let settled = phases(&restarted, entry);
    for (source, _, phase) in &settled {
        if source == &uncertain {
            assert_eq!(phase, "uncertain", "{settled:?}");
        } else if source == &unsent {
            assert_eq!(phase, "retained_unsent", "{settled:?}");
        }
    }
}

/// The owner settles the uncertain delivery with the evidence observed: it is
/// never sent again, and later deliveries continue the same native session.
#[cfg(unix)]
#[tokio::test]
async fn owner_settles_an_uncertain_delivery_and_the_general_continues() {
    let fixture = Fixture::new(false, true);
    let entry = fixture.entry;
    let (restarted, uncertain, unsent) = routed_restart(&fixture).await;
    let receipt = |source: &str| {
        deliveries(&restarted, entry)
            .into_iter()
            .find(|d| d["source"] == source)
            .unwrap()
    };
    let uncertain_id = receipt(&uncertain)["id"].as_str().unwrap().to_owned();
    let native = receipt(&uncertain)["native_session"].clone();
    // Owner socket only, bounded evidence, only an uncertain delivery.
    let settle = |args: String| {
        let app = restarted.clone();
        async move { stopping::command(&app, HUMAN, &args, None).await }
    };
    assert!(
        stopping::telegram_command(
            &restarted,
            HUMAN,
            &format!("general settle-uncertain {uncertain_id} Seen in the console"),
            None
        )
        .await
        .is_err()
    );
    assert!(
        settle(format!("general settle-uncertain {uncertain_id}  "))
            .await
            .is_err()
    );
    let delivered_id = deliveries(&restarted, entry)
        .into_iter()
        .find(|d| d["phase"] == "delivered")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        settle(format!("general settle-uncertain {delivered_id} evidence"))
            .await
            .is_err()
    );
    let settled = settle(format!(
        "general settle-uncertain {uncertain_id} The console shows the input was answered"
    ))
    .await
    .unwrap();
    assert_eq!(settled["phase"], "settled");
    assert_eq!(settled["settlement"]["replayed"], false);
    assert_eq!(settled["settlement"]["native_session"], native);
    assert!(
        settle(format!("general settle-uncertain {uncertain_id} again"))
            .await
            .is_err()
    );

    // The known-unsent return now continues the same native session, once.
    let mut recovered = None;
    for _ in 0..3 {
        tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
        workflows::recover_unsent(&restarted).await.unwrap();
        recovered = deliveries(&restarted, entry)
            .into_iter()
            .find(|d| d["source"] == unsent.as_str() && d["phase"] == "delivered");
        if recovered.is_some() {
            break;
        }
    }
    let recovered = recovered.expect("the unsent return is delivered after settlement");
    assert_eq!(recovered["native_session"], native);
    workflows::recover_unsent(&restarted).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let starts = fixture.starts();
    assert_eq!(starts.len(), 3, "{starts:#?}");
    assert_eq!(sent(&starts, &uncertain), 1);
    assert_eq!(sent(&starts, &unsent), 1);
    assert_eq!(starts[2]["resume"]["sessionId"], native);
    assert_eq!(receipt(&uncertain)["phase"], "settled");
    assert_eq!(
        receipt(&uncertain)["settlement"]["evidence"],
        "The console shows the input was answered"
    );
}

/// A fixture Tribu configuration selecting the general conversation.
fn with_tribu(fixture: &mut Fixture) {
    let entry = fixture.entry;
    fixture.config.tribu = Some(
        serde_json::from_value(json!({
            "mode":"interaction","socket_path":fixture.path("tribu.sock"),
            "owner_client_file":fixture.path("tribu-owner.json"),"being_ref":"fixture-being",
            "body_label":"fixture.claude@fixture","embodiment_id":"fixture-body",
            "human_id":HUMAN,"chat_id":entry.chat_id,"topic_id":entry.thread_id,"activated_after":1
        }))
        .unwrap(),
    );
}

fn tribu_record(text: &str) -> Value {
    json!({"schema":"dm.tribu-human-request/v1","human":{"telegram_id":HUMAN},
        "attestation":{"kind":"authenticated-telegram-ingress"},
        "id":format!("{:x}", sha2::Sha256::digest(text.as_bytes())),
        "revision":"c".repeat(64),"being_ref":"fixture-being","text":text})
}

/// A Tribu original of a Claude-served general is one attributed delivery
/// (not a human original, no host access) of the general's native session,
/// exactly once across repeats and restarts, echoed once, and never handed
/// to the entry's retained Codex thread.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_takes_a_tribu_original_once_as_attributed_input() {
    let mut fixture = Fixture::new(false, false);
    with_tribu(&mut fixture);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "retained-codex-thread")
        .unwrap();
    let record = tribu_record("@daimon please summarize the plan");
    let first = conversation_inputs::admit_tribu(&app, record.clone())
        .await
        .unwrap();
    assert_eq!(first["duplicate"], false);
    let input = first["id"].as_str().unwrap().to_owned();
    let delivered = wait_for("the Tribu delivery", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["phase"] == "delivered")
    })
    .await;
    assert_eq!(delivered["kind"], "tribu");
    assert_eq!(delivered["source"], input.as_str());
    let again = conversation_inputs::admit_tribu(&app, record.clone())
        .await
        .unwrap();
    assert_eq!(again["duplicate"], true);
    let current = app
        .shared
        .store
        .conversation_input_read(HUMAN, entry, &input)
        .unwrap();
    assert_eq!(current.phase, "general_delivery");

    let starts = fixture.starts();
    assert_eq!(starts.len(), 1, "{starts:#?}");
    let start = &starts[0];
    assert_eq!(start["humanOriginal"], false);
    assert_ne!(start["routedHostAccess"], true);
    let text = start["text"].as_str().unwrap();
    assert!(text.starts_with("[Gateway Tribu original"), "{text}");
    assert!(text.contains("@daimon please summarize the plan"));
    assert!(text.contains(record["id"].as_str().unwrap()));
    // The Claude session, not the retained Codex thread.
    let native = delivered["native_session"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(native).is_ok());
    assert_eq!(
        app.shared
            .store
            .get_session(entry)
            .unwrap()
            .unwrap()
            .codex_thread_id
            .as_deref(),
        Some("retained-codex-thread")
    );
    let echoed = wait_for("the Tribu echo pair", || {
        let items = echoes(&app);
        items
            .iter()
            .any(|(kind, _)| kind == "portable_general_exchange")
            .then_some(items)
    })
    .await;
    let originals: Vec<_> = echoed
        .iter()
        .filter(|(kind, _)| kind == "portable_general_original")
        .collect();
    assert_eq!(originals.len(), 1, "{echoed:?}");
    assert!(
        originals[0].1.starts_with("Tribu · public request"),
        "{echoed:?}"
    );

    // A restart and recovery never send it again.
    app.shared.store.release_instance_lock().unwrap();
    let restarted = App::bootstrap(fixture.config.clone()).await.unwrap();
    workflows::recover_unsent(&restarted).await.unwrap();
    let repeated = conversation_inputs::admit_tribu(&restarted, record)
        .await
        .unwrap();
    assert_eq!(repeated["duplicate"], true);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(fixture.starts().len(), 1);
    assert_eq!(deliveries(&restarted, entry).len(), 1);
}

/// A Codex general keeps its Tribu route: no general delivery, no Claude start.
#[cfg(unix)]
#[tokio::test]
async fn codex_general_keeps_tribu_originals_on_the_codex_route() {
    let mut fixture = Fixture::new(false, false);
    with_tribu(&mut fixture);
    fixture.config.interaction.as_mut().unwrap().general_harness = None;
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "retained-codex-thread")
        .unwrap();
    let admitted =
        conversation_inputs::admit_tribu(&app, tribu_record("@daimon codex route")).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(deliveries(&app, entry).is_empty(), "{admitted:?}");
    assert!(fixture.starts().is_empty());
    if let Ok(admitted) = admitted {
        let input = app
            .shared
            .store
            .conversation_input_read(HUMAN, entry, admitted["id"].as_str().unwrap())
            .unwrap();
        assert_ne!(input.phase, "general_delivery");
    }
}

/// Switching the general back to Codex is configuration plus a restart: the
/// retained binding and Claude receipts stay, readiness and heartbeat
/// delivery select the Codex sink again and nothing reaches the Claude worker.
#[cfg(unix)]
#[tokio::test]
async fn switching_the_general_back_to_codex_keeps_heartbeat_on_codex() {
    let mut fixture = Fixture::new(true, false);
    let entry = fixture.entry;
    let app = heartbeat_mailbox_journey(&fixture, Some("retained-codex-thread")).await;
    let claude_receipts = deliveries(&app, entry);
    app.shared.store.release_instance_lock().unwrap();
    drop(app);

    fixture.config.interaction.as_mut().unwrap().general_harness = None;
    fixture
        .config
        .interaction
        .as_ref()
        .unwrap()
        .validate()
        .unwrap();
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    assert!(general::claude(&app.shared, entry).is_none());
    let status = stopping::command(&app, HUMAN, "general deliveries", None)
        .await
        .unwrap();
    assert_eq!(status["harness"], "codex");
    assert_eq!(status["binding"], "retained_codex_thread");
    assert_eq!(deliveries(&app, entry), claude_receipts);

    let message = fixture.mail("2");
    tick_now(&app, entry).await;
    let returned = wait_for("the Codex heartbeat dispatch", || {
        let status = heartbeat(&app, entry, json!({"action":"status"}));
        (status["producer"]["unoffered_inbox"] == false).then_some(status)
    })
    .await;
    // The batch went to the Codex sink: one fresh Codex execution of the
    // entry claimed it (here a Codex that cannot start, so it ends known
    // unsent). No Claude delivery, no Claude start.
    let codex = wait_for("the Codex heartbeat execution", || {
        app.shared
            .store
            .heartbeat_executions(HUMAN, entry, false)
            .unwrap()
            .into_iter()
            .find(|r| r["physical"].is_null() && r["phase"] == "terminal")
    })
    .await;
    assert_eq!(codex["terminal_status"], "not_submitted", "{returned}");
    assert_eq!(codex["native"], "retained-codex-thread");
    assert_eq!(deliveries(&app, entry), claude_receipts);
    assert_eq!(fixture.starts().len(), 2);
    let _ = message;
}

// --- Coordination powers of a Claude-served general (#1409) ---

impl Fixture {
    fn script(&self, calls: Value) {
        std::fs::write(self.path("script.json"), calls.to_string()).unwrap();
    }

    fn replies(&self) -> Vec<Value> {
        std::fs::read_to_string(self.path("replies.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// A Claude topic, a Codex topic and a Muse topic (Gateway goal loop).
    fn with_portable_topics(mut self) -> Self {
        let interaction = self.config.interaction.as_mut().unwrap();
        interaction.targets = serde_json::from_value(json!([
            {"name":"work","topic_id":5,"harness":"claude"},
            {"name":"codexwork","topic_id":6},
            {"name":"summary","topic_id":7,"harness":"muse"}
        ]))
        .unwrap();
        interaction.muse_foreground = interaction.claude_foreground.clone();
        self
    }

    fn with_work_topic(mut self) -> Self {
        self.config.interaction.as_mut().unwrap().targets =
            serde_json::from_value(json!([{"name":"work","topic_id":5}])).unwrap();
        self
    }
}

fn reply_named<'a>(replies: &'a [Value], operation: &str) -> Vec<&'a Value> {
    replies
        .iter()
        .filter(|r| r["operation"] == operation)
        .collect()
}

fn body(reply: &Value) -> Value {
    serde_json::from_str(reply["text"].as_str().unwrap()).unwrap_or(Value::Null)
}

/// The controller operations the general uses to coordinate, from a direct
/// human turn of a Claude-served general: the same powers as on Codex.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_human_turn_keeps_its_coordination_powers() {
    let fixture = Fixture::new(false, false).with_work_topic();
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let work = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(work, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(work, "codex-work")
        .unwrap();
    fixture.script(json!([
        ["coordination_inputs", {}],
        ["session_request", {"parent_instruction":"$PARENT","request_id":"review-1",
            "selector":"t5","text":"Please review the plan"}],
        // The same request without parent_instruction anchors on this turn's
        // own original: the same admission, not a second request.
        ["session_request", {"request_id":"review-1","selector":"t5","text":"Please review the plan"}],
        ["session_request", {"request_id":"derive-1","selector":"t5","text":"Derive the checklist"}],
        ["session_goal", {"action":"status"}],
        ["target_inputs", {}],
        ["goal_inspect", {"selector":"general"}],
        ["candidates", {"mode":"inventory","selectors":[]}]
    ]));
    let id = human_original(&app, entry, "Coordinate the plan with the work topic").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 8, "{replies:#?}");
    for reply in &replies {
        if reply["operation"] == "target_inputs" {
            assert_eq!(reply["success"], false, "{reply}");
        } else {
            assert_eq!(reply["success"], true, "{reply}");
        }
    }
    // As on Codex: the direct human original of this turn is its accepted
    // coordination parent, with the human's authorship and budget.
    let inputs = body(reply_named(&replies, "coordination_inputs")[0]);
    let parent = inputs["inputs"][0]["instruction"].clone();
    assert_eq!(inputs["inputs"].as_array().unwrap().len(), 1, "{inputs}");
    assert_eq!(inputs["inputs"][0]["source_event"], json!(id), "{inputs}");
    assert_eq!(
        inputs["inputs"][0]["eligible_human_parent"], true,
        "{inputs}"
    );
    assert_eq!(
        inputs["inputs"][0]["eligible_coordination_parent"], true,
        "{inputs}"
    );
    let requests: Vec<Value> = reply_named(&replies, "session_request")
        .into_iter()
        .map(body)
        .collect();
    for request in &requests {
        assert_eq!(request["kind"], "local_session_request", "{requests:#?}");
        assert_eq!(
            request["request"]["parent_instruction"], parent,
            "{requests:#?}"
        );
    }
    assert_eq!(requests[0]["new_admission"], true, "{requests:#?}");
    assert_eq!(requests[1]["new_admission"], false, "{requests:#?}");
    assert_eq!(requests[1]["request"]["id"], requests[0]["request"]["id"]);
    assert_eq!(requests[2]["new_admission"], true, "{requests:#?}");
    assert_ne!(requests[2]["request"]["id"], requests[0]["request"]["id"]);
    // Its own goal is refused with its cause, never through Codex goal control.
    let goal = body(reply_named(&replies, "session_goal")[0]);
    assert_eq!(goal["kind"], "goal_rejected", "{goal}");
    assert!(
        goal["reason"]
            .as_str()
            .unwrap()
            .contains("Nothing was sent"),
        "{goal}"
    );
    // A refused call names its actual cause after the generic text.
    let refused = reply_named(&replies, "target_inputs")[0]["text"]
        .as_str()
        .unwrap();
    assert!(refused.contains("Cause: "), "{refused}");
    assert!(refused.contains("selector"), "{refused}");
    // The goal selector "general" resolves to the integrating entry.
    let inspected = body(reply_named(&replies, "goal_inspect")[0]);
    assert_eq!(inspected["kind"], "goal_inspection", "{inspected}");
    assert_eq!(inspected["target"], json!(entry), "{inspected}");
    assert_eq!(
        body(reply_named(&replies, "candidates")[0])["kind"],
        "observer_candidate_inventory"
    );
}

/// A heartbeat batch delivered to a Claude-served general is reviewed through
/// heartbeat_source and heartbeat_reported, as on Codex.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_reviews_its_heartbeat_batch() {
    let fixture = Fixture::new(true, false);
    fixture.script(json!({"when":"heartbeat_attention","calls":[
        ["heartbeat_reported", {"return_id":"$RETURN","revision":"$REVISION"}]
    ]}));
    heartbeat_mailbox_journey(&fixture, None).await;
    let replies = wait_for("the heartbeat review", || {
        let replies = fixture.replies();
        (!replies.is_empty()).then_some(replies)
    })
    .await;
    assert!(
        replies.iter().all(|r| r["success"] == true),
        "{replies:#?} {}",
        fixture.starts()[1]["text"]
    );
    assert_eq!(body(&replies[0])["reviewed"], true, "{replies:#?}");
}

// --- Topic workspace and human tasks from a Claude-served general ---

/// topic_workspace status and the live task operations (publish_tasks,
/// human_tasks, human_task, withdraw_task) from a direct human turn of a
/// Claude-served general, bound to that turn's exact controller execution.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_reads_its_workspace_and_manages_human_tasks() {
    let fixture = Fixture::new(false, false).with_work_topic();
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    fixture.script(json!([
        ["topic_workspace", {"action":"status"}],
        ["publish_tasks", {"schema":"telecodex.human-requests/v1","requests":[
            {"id":"phone-test","title":"Test playback","action":"Open the app and report playback.","links":[]}]}],
        ["human_tasks", {}],
        ["human_task", {"id":"$TASK_ID"}],
        ["withdraw_task", {"id":"$TASK_ID","revision":"$REV_TASK","reason":"The fixture no longer needs it"}],
        ["human_tasks", {}],
        ["capabilities", {}],
        ["capabilities", {"cursor":"$CATALOG_NEXT"}],
        ["candidates", {"mode":"inventory","selectors":[]}],
        ["conversation", {}]
    ]));
    let id = human_original(&app, entry, "Plan the playback test").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 10, "{replies:#?}");
    assert!(replies.iter().all(|r| r["success"] == true), "{replies:#?}");
    // Every reply to the Claude execution fits its tool output bound.
    for reply in &replies {
        let text = reply["text"].as_str().unwrap();
        assert!(
            text.chars().count() <= foreground::CONTROLLER_REPLY_CHARS,
            "{} {}",
            reply["operation"],
            text.chars().count()
        );
    }
    // The controller catalog is larger than one reply: it pages by operation,
    // and its pages together name the operations this fixture used.
    let catalog: Vec<Value> = reply_named(&replies, "capabilities")
        .into_iter()
        .map(body)
        .collect();
    assert!(catalog[0]["next_cursor"].is_u64(), "{}", catalog[0]);
    let named: Vec<String> = catalog
        .iter()
        .flat_map(|page| page["operations"].as_object().unwrap().keys().cloned())
        .collect();
    for operation in [
        "topic_workspace",
        "publish_tasks",
        "human_tasks",
        "withdraw_task",
        "candidates",
    ] {
        assert!(
            named.iter().any(|name| name == operation),
            "{operation} {named:?}"
        );
    }
    let workspace = body(reply_named(&replies, "topic_workspace")[0]);
    assert!(
        workspace
            .get("cwd_change_requires_profile_transition")
            .is_some(),
        "{workspace}"
    );
    let published = body(reply_named(&replies, "publish_tasks")[0]);
    assert_eq!(published["kind"], "task_publication", "{published}");
    let task = published["ids"][0].as_str().unwrap().to_owned();
    let listed = reply_named(&replies, "human_tasks");
    let pending = body(listed[0]);
    assert_eq!(pending["items"][0]["id"], json!(task), "{pending}");
    assert_eq!(pending["items"][0]["state"], "pending", "{pending}");
    let selected = body(reply_named(&replies, "human_task")[0]);
    assert_eq!(
        selected["action"], "Open the app and report playback.",
        "{selected}"
    );
    let withdrawn = body(reply_named(&replies, "withdraw_task")[0]);
    assert_eq!(withdrawn["kind"], "task_withdrawal", "{withdrawn}");
    assert_eq!(withdrawn["state"], "withdrawn", "{withdrawn}");
    assert_eq!(body(listed[1])["items"], json!([]), "{:?}", listed[1]);
}

/// The Claude general reads its workspace but cannot move it mid-turn: set_cwd
/// and adopt bypass the busy and relocation fences, and checkpoint writes
/// belong to the topic that owns the checkout.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_cannot_move_its_workspace_or_write_checkpoints_mid_turn() {
    let fixture = Fixture::new(false, false);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fixture.script(json!([
        ["topic_workspace", {"action":"set_cwd","path":elsewhere.path()}],
        ["topic_workspace", {"action":"adopt"}],
        ["project_checkpoint_shadow", {"action":"select_recovery","workspace":"w","projects":[],"effects":[]}],
        ["project_checkpoint_shadow", {"action":"apply","checkout":".","delta":{}}],
        ["topic_workspace", {"action":"status"}],
        ["project_checkpoint_shadow", {"action":"workspace"}]
    ]));
    // (set_cwd, adopt, select_recovery, apply, status, workspace)
    let id = human_original(&app, entry, "Move the general elsewhere").await;
    let before = app.shared.store.get_session(entry).unwrap().unwrap().cwd;
    reply(&app, &id).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 6, "{replies:#?}");
    for reply in &replies[..2] {
        assert_eq!(body(reply)["kind"], "topic_workspace_refused", "{reply}");
    }
    // Checkpoint operations are not a general controller operation: refused
    // before the store for every action.
    for reply in &replies[2..4] {
        assert_eq!(reply["success"], false, "{reply}");
    }
    assert_eq!(replies[4]["success"], true, "{:?}", replies[4]);
    assert_eq!(replies[5]["success"], false, "{:?}", replies[5]);
    assert_eq!(
        app.shared.store.get_session(entry).unwrap().unwrap().cwd,
        before
    );
}

/// A Claude general turn carrying a routed session result keeps the
/// attributed-return restriction of a routed Claude topic.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_return_turn_reads_its_workspace_status_only() {
    let fixture = Fixture::new(false, true);
    let entry = fixture.entry;
    let target = SessionKey::new(entry.chat_id, Some(5));
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "retained-codex-thread")
        .unwrap();
    app.ensure_session(target, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(target, "worker-native")
        .unwrap();
    fixture.script(json!({"when":"conversation_attention","calls":[
        ["topic_workspace", {"action":"status"}],
        ["project_checkpoint_shadow", {"action":"workspace"}],
        ["topic_workspace", {"action":"set_cwd","path":"/"}]
    ]}));
    let result = app
        .shared
        .store
        .test_routed_result(entry, target, "first request");
    workflows::returned(app.clone(), &result, HUMAN).unwrap();
    let replies = wait_for("the return turn's controller calls", || {
        let replies = fixture.replies();
        (replies.len() == 3).then_some(replies)
    })
    .await;
    assert_eq!(replies[0]["success"], true, "{replies:#?}");
    assert_eq!(replies[1]["success"], false, "{replies:#?}");
    assert_eq!(
        body(&replies[2])["kind"],
        "topic_workspace_refused",
        "{replies:#?}"
    );
}

/// publish_tasks with an ID already published: within one turn the original
/// receipt returns. Deduplication is keyed by the logical (local) turn, as on
/// Codex, so a later turn's declaration of the same ID is a new task.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_repeated_task_publication_across_turns() {
    let fixture = Fixture::new(false, false);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let publish = json!(["publish_tasks", {"schema":"telecodex.human-requests/v1","requests":[
        {"id":"phone-test","title":"Test playback","action":"Open the app and report playback.","links":[]}]}]);
    fixture.script(json!([publish.clone(), publish.clone()]));
    let first = human_original(&app, entry, "Plan the playback test").await;
    reply(&app, &first).await;
    fixture.script(json!([publish.clone(), ["human_tasks", {}]]));
    let second = human_original(&app, entry, "Plan it again").await;
    reply(&app, &second).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 4, "{replies:#?}");
    assert!(replies.iter().all(|r| r["success"] == true), "{replies:#?}");
    let ids: Vec<Value> = replies[..3]
        .iter()
        .map(|r| body(r)["ids"][0].clone())
        .collect();
    assert_eq!(ids[0], ids[1], "{replies:#?}");
    assert_ne!(ids[0], ids[2], "{replies:#?}");
    assert_eq!(body(&replies[3])["items"].as_array().unwrap().len(), 2);
}

/// The integrator's goal controls reach a Claude topic from a Claude-served
/// general: inspect, prepare, status and execute through session_goal, once,
/// only under the human original that authorized them. A proposal without
/// that original never executes, nor does a control in a later turn with
/// another original. The general's own goal is refused here. session_goal for
/// another topic anchors on the general's current original. A Codex topic
/// keeps the native path; a paused Gateway goal stays paused.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_runs_goal_controls_of_claude_topics() {
    let fixture = Fixture::new(false, false).with_portable_topics();
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let (claude, codex, muse) = (
        SessionKey::new(HUMAN, Some(5)),
        SessionKey::new(HUMAN, Some(6)),
        SessionKey::new(HUMAN, Some(7)),
    );
    for key in [claude, codex, muse] {
        app.ensure_session(key, HUMAN).unwrap();
    }
    // The harness is part of the revision: two topics without any goal or
    // input still differ when their harnesses differ.
    let empty_claude = portable_goal_controls::observed(&app.shared, HUMAN, claude).unwrap();
    let empty_muse = portable_goal_controls::observed(&app.shared, HUMAN, muse).unwrap();
    assert_eq!(empty_claude["goal"], empty_muse["goal"]);
    assert_ne!(empty_claude["revision"], empty_muse["revision"]);
    // A Gateway goal the paired human paused earlier on the Muse topic.
    app.shared
        .store
        .gateway_goal_set(muse, HUMAN, "Summarize the week", "earlier-original")
        .unwrap();
    app.shared
        .store
        .gateway_goal_status(muse, HUMAN, "paused", None)
        .unwrap();
    let start = |input: Option<&str>| {
        let mut args = json!({"selector":"t5","target_binding":"$BINDING",
            "plan":{"action":"start","expected":{"revision":"$GOAL_REVISION"},
                "objective":"Ship the release notes"},
            "reason":"The paired human asked for this goal"});
        if let Some(input) = input {
            args["input_ref"] = json!(input);
        }
        json!(["goal_prepare", args])
    };
    let control = |action: &str| {
        json!(["goal_prepare", {"selector":"t5","target_binding":"$BINDING",
            "input_ref":"$INPUT","plan":{"action":action,"expected":{"revision":"$GOAL_REVISION"}},
            "reason":"The paired human asked for this change"}])
    };
    fixture.script(json!([
        ["inputs", {}],
        ["goal_inspect", {"selector":"t5"}],
        start(None),
        ["goal_execute", {"id":"$CONTROL"}],
        start(Some("$INPUT")),
        ["goal_status", {"id":"$CONTROL"}],
        ["goal_execute", {"id":"$CONTROL"}],
        ["goal_execute", {"id":"$CONTROL"}],
        ["goal_inspect", {"selector":"t5"}],
        control("clear"),
        control("resume"),
        ["goal_prepare", {"selector":"general","target_binding":"$BINDING","input_ref":"$INPUT",
            "plan":{"action":"clear","expected":{"revision":"$GOAL_REVISION"}},
            "reason":"The general's own goal"}],
        ["session_goal", {"action":"pause","selector":"t5"}],
        ["goal_inspect", {"selector":"t6"}],
        ["goal_prepare", {"selector":"t6","target_binding":"$BINDING",
            "plan":{"action":"start","expected":{"revision":"r1"},"objective":"Codex work"},
            "reason":"Codex topics keep the native path"}],
        ["goal_inspect", {"selector":"t7"}]
    ]));
    let id = human_original(&app, entry, "Set the release goal on the work topic").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 16, "{replies:#?}");
    let bodies: Vec<Value> = replies.iter().map(body).collect();
    for (index, reply) in replies.iter().enumerate() {
        // Only the Codex topic's prepare fails: it has no native context.
        assert_eq!(reply["success"], index != 14, "{index}: {reply}");
    }
    let first = &bodies[1];
    assert_eq!(first["kind"], "goal_inspection", "{first}");
    assert_eq!(first["harness"], "claude", "{first}");
    assert_eq!(first["availability"], "gateway_retained", "{first}");
    assert_eq!(first["snapshot"]["goal"], Value::Null, "{first}");
    // Without the human's original the control is a proposal that never runs.
    let proposal = &bodies[2];
    assert_eq!(
        proposal["control"]["phase"], "awaiting_confirmation",
        "{proposal}"
    );
    let refused = &bodies[3];
    assert_eq!(refused["kind"], "goal_control_rejected", "{refused}");
    assert_eq!(refused["control"]["phase"], "awaiting_confirmation");
    let prepared = &bodies[4];
    assert_eq!(prepared["kind"], "goal_control", "{prepared}");
    assert_eq!(prepared["native_mutation"], false, "{prepared}");
    assert_eq!(prepared["control"]["phase"], "prepared", "{prepared}");
    assert_eq!(prepared["control"]["harness"], "claude", "{prepared}");
    assert_ne!(prepared["control"]["id"], proposal["control"]["id"]);
    assert_eq!(bodies[5]["phase"], "prepared", "{}", bodies[5]);
    // Executed once, through session_goal, under this turn's own original.
    let executed = &bodies[6];
    assert_eq!(executed["phase"], "submitted", "{executed}");
    let request = &executed["result"];
    assert_eq!(request["kind"], "local_session_request", "{executed}");
    assert_eq!(request["new_admission"], true, "{executed}");
    let sent = |request: &Value| {
        let id = request["request"]["target_instruction"].as_str().unwrap();
        let instruction = app.shared.store.interaction_instruction(id, HUMAN).unwrap();
        instruction.unwrap().text
    };
    assert_eq!(sent(request), "/goal Ship the release notes");
    let parent = request["request"]["parent_instruction"].clone();
    assert!(parent.is_string(), "{executed}");
    // The second execute returns the retained outcome; nothing is replayed.
    assert_eq!(bodies[7], *executed);
    let after = &bodies[8];
    assert_eq!(
        after["snapshot"]["goal"]["retained_condition"], "Ship the release notes",
        "{after}"
    );
    assert_ne!(after["snapshot"]["revision"], first["snapshot"]["revision"]);
    let clear = &bodies[9];
    assert_eq!(clear["control"]["phase"], "prepared", "{clear}");
    let clear_id = clear["control"]["id"].as_str().unwrap().to_owned();
    // A Claude resume could re-arm a condition cleared outside Gateway.
    assert_eq!(
        bodies[10]["kind"], "goal_control_rejected",
        "{}",
        bodies[10]
    );
    assert!(bodies[10]["reason"].as_str().unwrap().contains("resume"));
    // The general's own goal is not served here.
    assert_eq!(
        bodies[11]["kind"], "goal_control_rejected",
        "{}",
        bodies[11]
    );
    assert!(bodies[11]["reason"].as_str().unwrap().contains("general"));
    // session_goal for another topic anchors on the same current original.
    let paused = &bodies[12];
    assert_eq!(paused["kind"], "local_session_request", "{paused}");
    assert_eq!(paused["new_admission"], true, "{paused}");
    assert_eq!(paused["request"]["parent_instruction"], parent, "{paused}");
    assert_eq!(sent(paused), "/goal pause");
    // The Codex topic keeps the native goal path.
    let codex_view = &bodies[13];
    assert_eq!(codex_view["kind"], "goal_inspection", "{codex_view}");
    assert!(codex_view.get("harness").is_none(), "{codex_view}");
    assert_ne!(codex_view["availability"], "gateway_retained");
    assert!(
        replies[14]["text"]
            .as_str()
            .unwrap()
            .contains("native context"),
        "{}",
        replies[14]
    );
    // The paused Gateway goal is read, not resumed.
    let muse_view = &bodies[15];
    assert_eq!(muse_view["harness"], "muse", "{muse_view}");
    assert_eq!(
        muse_view["snapshot"]["goal"]["goal"]["status"], "paused",
        "{muse_view}"
    );
    let retained = app.shared.store.gateway_goal(muse, HUMAN).unwrap().unwrap();
    assert_eq!(retained["status"], "paused", "{retained}");
    assert!(app.shared.store.gateway_goals_pending().unwrap().is_empty());

    // A later turn with another original cannot execute the earlier control.
    fixture.script(json!([["goal_execute", {"id":clear_id}]]));
    let later = human_original(&app, entry, "Something else entirely").await;
    reply(&app, &later).await;
    let replies = fixture.replies();
    let later_body = body(replies.last().unwrap());
    assert_eq!(later_body["kind"], "goal_control_rejected", "{later_body}");
    assert!(
        later_body["reason"]
            .as_str()
            .unwrap()
            .contains("not the one that authorized"),
        "{later_body}"
    );
    assert_eq!(later_body["control"]["phase"], "prepared", "{later_body}");

    // session_goal refuses before any effect when the harness moved.
    let cfg = routing::profile(&app.shared).unwrap();
    let planned = session_goal::plan(
        &app,
        &cfg,
        entry,
        HUMAN,
        "native-turn",
        Some("parent".into()),
        json!({"action":"pause","selector":"t5","expected_harness":"codex"}),
    )
    .await
    .unwrap();
    let session_goal::Plan::Done(moved) = planned else {
        panic!("A moved harness must not be forwarded");
    };
    assert_eq!(moved["kind"], "goal_rejected", "{moved}");
    assert!(
        moved["reason"]
            .as_str()
            .unwrap()
            .contains("harness changed")
    );
}

// --- Topic creation from a Claude-served general (#1255) ---

impl Fixture {
    /// A permanent topic workspace root and owner-selected worker profiles
    /// for Claude and Antigravity (agy), as a host with several harnesses has.
    fn with_creation_harnesses(mut self) -> Self {
        let root = self.state.parent().unwrap().to_owned();
        let topics = root.join("topics");
        let claude_cwd = root.join("claude-cwd");
        let agy_cwd = root.join("agy-cwd");
        for dir in [&topics, &claude_cwd, &agy_cwd] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let claude_profile = root.join("claude-profile.json");
        std::fs::write(
            &claude_profile,
            json!({"subscriptionEmail":"seat@example.invalid","cwd":claude_cwd}).to_string(),
        )
        .unwrap();
        let agy_profile = root.join("agy-profile.json");
        std::fs::write(
            &agy_profile,
            json!({"adapter":"agy","model":"fixture-model","effort":"high","cwd":agy_cwd,
                "topicWorkspaceRoot":topics})
            .to_string(),
        )
        .unwrap();
        let interaction = self.config.interaction.as_mut().unwrap();
        interaction.topic_workspace_root = Some(topics);
        let claude = interaction.claude_foreground.as_mut().unwrap();
        let mut command = claude.worker_command.clone();
        command.splice(
            3..3,
            ["--profile".into(), claude_profile.display().to_string()],
        );
        claude.worker_command = command;
        let mut agy = claude.clone();
        agy.agy_cli = true;
        agy.worker_command = vec![
            "/usr/bin/python3".into(),
            self.state
                .parent()
                .unwrap()
                .join("worker.py")
                .display()
                .to_string(),
            self.state.display().to_string(),
            "--profile".into(),
            agy_profile.display().to_string(),
        ];
        interaction.antigravity_foreground = Some(agy);
        interaction.validate().unwrap();
        self
    }
}

/// One human original in the Claude general asks for an empty topic of the
/// selected harness; the general's Claude turn calls `create` for it.
async fn create_from_claude_general(
    fixture: &Fixture,
    app: &App,
    name: &str,
    profile: Value,
) -> Value {
    let before = fixture.replies().len();
    fixture.script(json!([
        ["inputs", {}],
        ["create", {"input_ref":"$INPUT","name":name,
            "reason":"The paired human explicitly asked for a separate topic.",
            "context_selectors":[],"empty_profile":profile}]
    ]));
    let id = human_original(
        app,
        fixture.entry,
        &format!("Open a new topic named {name}"),
    )
    .await;
    reply(app, &id).await;
    let replies = fixture.replies();
    let create = reply_named(&replies[before..], "create");
    assert_eq!(create.len(), 1, "{replies:#?}");
    let mut outcome = body(create[0]);
    if outcome.is_null() {
        outcome = json!({"error": create[0]["text"]});
    }
    outcome["success"] = create[0]["success"].clone();
    outcome
}

/// The created topic's session runs in its own claimed folder under the root.
fn assert_own_folder(app: &App, fixture: &Fixture, outcome: &Value) {
    let topic: i64 = outcome["selector"].as_str().unwrap()[1..].parse().unwrap();
    let key = SessionKey::new(HUMAN, Some(topic));
    let session = app.shared.store.get_session(key).unwrap().unwrap();
    let root = fixture
        .config
        .interaction
        .as_ref()
        .unwrap()
        .topic_workspace_root
        .clone();
    assert_eq!(session.cwd.parent(), root.as_deref(), "{outcome:#}");
    assert_eq!(
        app.shared.store.topic_folder(key, HUMAN).unwrap().as_ref(),
        Some(&session.cwd)
    );
    assert!(session.cwd.join(".daimon-topic").is_file());
}

/// From a Claude-served general, `create` opens empty topics of Codex,
/// Claude and Antigravity, each in its own folder (#1255, #1441). The
/// capabilities name exactly the selectable harnesses, and a harness this
/// host does not configure is refused clearly before any intent.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_creates_topics_of_every_configured_harness() {
    let fixture = Fixture::new(false, false).with_creation_harnesses();
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    fixture.script(json!([["capabilities", {}]]));
    let id = Box::pin(human_original(&app, fixture.entry, "What can you create?")).await;
    Box::pin(reply(&app, &id)).await;
    let capabilities = body(reply_named(&fixture.replies(), "capabilities")[0]);
    let create = &capabilities["operations"]["create"];
    assert_eq!(
        create["empty_profile_harnesses"],
        json!([{"harness":"codex"},{"harness":"claude"},
            {"harness":"antigravity","model":"fixture-model","effort":"high"}]),
        "{create:#}"
    );
    let harnesses = &create["input_schema"]["properties"]["empty_profile"]["properties"]["harness"];
    for name in [
        "codex",
        "claude",
        "antigravity",
        "goose",
        "muse",
        "qwen",
        "minimax",
    ] {
        assert!(harnesses["enum"].as_array().unwrap().contains(&json!(name)));
    }

    let agy = Box::pin(create_from_claude_general(
        &fixture,
        &app,
        "Neon",
        json!({"harness":"antigravity","model":"fixture-model","effort":"high"}),
    ))
    .await;
    assert_eq!(agy["kind"], "created_empty_destination", "{agy:#}");
    assert_eq!(agy["binding"]["harness"], "antigravity", "{agy:#}");
    assert_own_folder(&app, &fixture, &agy);

    let claude = Box::pin(create_from_claude_general(
        &fixture,
        &app,
        "Empty Claude",
        json!({"harness":"claude"}),
    ))
    .await;
    assert_eq!(claude["kind"], "created_empty_destination", "{claude:#}");
    assert_eq!(claude["binding"]["harness"], "claude", "{claude:#}");
    assert_own_folder(&app, &fixture, &claude);

    let codex = Box::pin(create_from_claude_general(
        &fixture,
        &app,
        "Empty Codex",
        json!({"harness":"codex"}),
    ))
    .await;
    assert_eq!(codex["kind"], "created_empty_destination", "{codex:#}");
    assert_eq!(codex["binding"]["harness"], "codex", "{codex:#}");
    assert_own_folder(&app, &fixture, &codex);

    let qwen = Box::pin(create_from_claude_general(
        &fixture,
        &app,
        "Qwen",
        json!({"harness":"qwen"}),
    ))
    .await;
    assert_eq!(qwen["kind"], "creation_rejected", "{qwen:#}");
    assert_eq!(
        qwen["code"], "empty_profile_harness_unconfigured",
        "{qwen:#}"
    );
    assert_eq!(qwen["stage"], "before_intent", "{qwen:#}");
}

/// Records every start; the native scope covers the session instructions, so
/// an instruction-less session recorded earlier resumes once under its alias
/// (`previousSessionScope`), as the Claude worker does.
const INSTRUCTED_WORKER: &str = r#"
import json, os, sys
state = sys.argv[1]
first = json.loads(sys.stdin.readline())
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
with open(os.path.join(state, "starts.jsonl"), "a") as f:
    f.write(json.dumps(first) + "\n")
prior = first.get("resume")
native = prior["sessionId"] if prior else first["freshNativeSessionId"]
scope = ("b" if "sessionInstructions" in first else "a") * 64
moved = {"previousSessionScope": prior["scope"]} if prior and prior["scope"] != scope else {}
print(json.dumps(dict(ids, type="prepare_submission", nativeSessionId=native, sessionScope=scope, **moved,
                      **({"workspace": first["workspace"]} if "workspace" in first else {}))), flush=True)
assert json.loads(sys.stdin.readline())["committed"] is True
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                      text="Received"))), flush=True)
"#;

/// The general's role rules (its session prompt) and the turn contract reach
/// every Claude turn of the general, human originals and deliveries, as the
/// Codex general's developer and per-turn instructions do. A native session
/// recorded before the general carried instructions continues across the
/// scope change, and later turns resume the new scope.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_turns_carry_role_instructions_and_keep_one_native_session() {
    let mut fixture = Fixture::new(false, false);
    std::fs::write(fixture._root.path().join("worker.py"), INSTRUCTED_WORKER).unwrap();
    with_tribu(&mut fixture);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let store = &app.shared.store;
    let rules = "Integrator role fixture: route exact retained input; never replay.";
    store.set_session_prompt(entry, Some(rules)).unwrap();
    let before = Box::pin(human_original(&app, entry, "Hola")).await;
    Box::pin(reply(&app, &before)).await;
    // That turn as a release without general instructions recorded it.
    let conn = rusqlite::Connection::open(fixture._root.path().join("general.sqlite")).unwrap();
    conn.execute(
        "UPDATE turns SET execution_native_scope=?1 WHERE execution_harness='claude'",
        [&"a".repeat(64)],
    )
    .unwrap();
    let human = Box::pin(human_original(&app, entry, "¿Qué sigue?")).await;
    Box::pin(reply(&app, &human)).await;
    let record = tribu_record("@daimon resumí el plan");
    Box::pin(conversation_inputs::admit_tribu(&app, record))
        .await
        .unwrap();
    wait_for("the Tribu delivery", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["phase"] == "delivered")
    })
    .await;
    let after = Box::pin(human_original(&app, entry, "Gracias")).await;
    Box::pin(reply(&app, &after)).await;

    let starts = fixture.starts();
    assert_eq!(starts.len(), 4, "{starts:#?}");
    let instructions = starts[0]["sessionInstructions"].as_str().unwrap();
    assert!(
        instructions.starts_with(&format!("{rules}\n\n[Gateway turn contract]\n"))
            && instructions.contains("publish_tasks"),
        "{instructions}"
    );
    for start in &starts {
        assert_eq!(start["sessionInstructions"], instructions, "{start}");
    }
    assert_eq!(starts[2]["humanOriginal"], false);
    let native = starts[1]["resume"]["sessionId"].as_str().unwrap();
    assert_eq!(starts[1]["resume"]["scope"], "a".repeat(64));
    for start in &starts[2..] {
        assert_eq!(start["resume"]["sessionId"], native, "{start}");
        assert_eq!(start["resume"]["scope"], "b".repeat(64), "{start}");
    }
    // The human's text reaches Claude unchanged; the rules are instructions.
    assert_eq!(starts[1]["text"], "¿Qué sigue?");
    let recorded: Vec<(String, String)> = conn
        .prepare("SELECT native_thread_id,execution_native_scope FROM turns WHERE execution_harness='claude' ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(recorded.len(), 4, "{recorded:?}");
    assert!(
        recorded.iter().all(|(session, _)| session == native),
        "{recorded:?}"
    );
    assert_eq!(recorded[0].1, "a".repeat(64));
    assert!(
        recorded[1..]
            .iter()
            .all(|(_, scope)| *scope == "b".repeat(64)),
        "{recorded:?}"
    );
}
