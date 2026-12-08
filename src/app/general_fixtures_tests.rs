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
    review = re.search(r'"after_review":\{"arguments":\{"return_id":"([^"]+)","revision":"([^"]+)"', first["text"])
    if review:
        memo["RETURN"], memo["REVISION"] = review.group(1), review.group(2)
    for call, (operation, arguments) in enumerate(script, 1):
        text = json.dumps(arguments)
        for k, v in memo.items():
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
        if isinstance(body, dict) and body.get("inputs"):
            first_input = body["inputs"][0]
            if "instruction" in first_input:
                memo["PARENT"] = first_input["instruction"]
            if "input_ref" in first_input:
                memo["INPUT"] = str(first_input["input_ref"])
while os.path.exists(os.path.join(state, "hang")):
    time.sleep(0.05)
while first["humanOriginal"] and os.path.exists(os.path.join(state, "hold")):
    time.sleep(0.05)
text = " ".join(["A long spoken answer."] * 120) if "at length" in first["text"] else "Reviewed: " + first["text"][:60]
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                      text=text))), flush=True)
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

/// Boxed: the owner command future is large for a default test stack.
async fn presentation(app: &App, args: &str) -> Value {
    presentation_result(app, args).await.unwrap()
}

async fn presentation_result(app: &App, args: &str) -> anyhow::Result<Value> {
    Box::pin(stopping::command(
        app,
        HUMAN,
        &format!("presentation {args}"),
        None,
    ))
    .await
}

/// The Live voice hears the Claude-served general: its completed answers to
/// an original and to an attributed delivery form one opt-in presentation
/// lane in completion order, each with an exact revision and a bounded part
/// reader. The default page and the echo publications are unchanged.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_answers_reach_the_live_voice_in_completion_order() {
    let mut fixture = Fixture::new(false, false);
    with_tribu(&mut fixture);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let empty = presentation(&app, "before 0 0 claude 0").await;
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["newest"]["claude"], 0);

    let id = human_original(&app, entry, "Tell me at length about the plan").await;
    reply(&app, &id).await;
    let full = ["A long spoken answer."; 120].join(" ");
    let page = presentation(&app, "list 0 0 claude 0").await;
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{page:#}");
    let answer = &items[0];
    let source = answer["id"].as_str().unwrap().to_owned();
    let local: i64 = source.strip_prefix("claude:").unwrap().parse().unwrap();
    assert_eq!(answer["kind"], "integrator_answer");
    assert_eq!(answer["label"], "Integrator");
    assert_eq!(answer["harness"], "claude");
    assert_eq!(answer["local_turn"], local);
    assert_eq!(answer["native_binding_current"], true);
    assert_eq!(answer["text_characters"], full.chars().count());
    assert_eq!(
        answer["preview"],
        full.chars().take(240).collect::<String>()
    );
    assert_eq!(page["cursor"]["claude"], local);
    let revision = answer["revision"].as_str().unwrap().to_owned();
    assert_eq!(revision.len(), 64);

    // The part reader returns the full text in bounded pages.
    let first = presentation(&app, &format!("part {source} {revision} 0")).await;
    assert_eq!(first["kind"], "integrator_answer");
    assert_eq!(first["next_offset"], 1600);
    let rest = presentation(&app, &format!("part {source} {revision} 1600")).await;
    assert_eq!(rest["next_offset"], Value::Null);
    assert_eq!(
        format!(
            "{}{}",
            first["text"].as_str().unwrap(),
            rest["text"].as_str().unwrap()
        ),
        full
    );
    assert!(
        presentation_result(&app, &format!("part {source} {} 0", "0".repeat(64)))
            .await
            .is_err()
    );

    // Without the lane the page is the native/delivery page it always was.
    let default = presentation(&app, "list 0 0").await;
    assert!(
        default["items"].as_array().unwrap().is_empty(),
        "{default:#}"
    );
    assert!(default["cursor"].get("claude").is_none());

    // An attributed delivery's answer follows, after the cursor, exactly once.
    let record = tribu_record("@daimon please summarize the plan");
    conversation_inputs::admit_tribu(&app, record)
        .await
        .unwrap();
    wait_for("the Tribu delivery", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["phase"] == "delivered")
    })
    .await;
    let echoed = echoes(&app);
    let later = presentation(&app, &format!("list 0 0 claude {local}")).await;
    let items = later["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{later:#}");
    let next = items[0]["id"].as_str().unwrap();
    assert_ne!(next, source);
    assert!(
        items[0]["preview"]
            .as_str()
            .unwrap()
            .starts_with("Reviewed: [Gateway Tribu original"),
        "{later:#}"
    );
    let after = later["cursor"]["claude"].as_i64().unwrap();
    assert!(after > local);
    let none = presentation(&app, &format!("list 0 0 claude {after}")).await;
    assert!(none["items"].as_array().unwrap().is_empty(), "{none:#}");
    let history = presentation(&app, "before 0 0 claude 0").await;
    let ids: Vec<_> = history["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, [next.to_owned(), source.clone()]);
    // Reading never publishes another echo.
    assert_eq!(echoes(&app), echoed);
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
        ["goal_inspect", {"selector":"general"}],
        ["candidates", {"mode":"inventory","selectors":[]}]
    ]));
    let id = human_original(&app, entry, "Coordinate the plan with the work topic").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 4, "{replies:#?}");
    assert!(replies.iter().all(|r| r["success"] == true), "{replies:#?}");
    // As on Codex: a direct original has no routed instruction in this turn,
    // so coordination_inputs is empty and session_request names dispatch.
    let inputs = body(reply_named(&replies, "coordination_inputs")[0]);
    assert_eq!(inputs["inputs"], json!([]), "{inputs}");
    let request = body(reply_named(&replies, "session_request")[0]);
    assert_eq!(request["kind"], "session_request_rejected", "{request}");
    assert!(
        request["general"].as_str().unwrap().contains("dispatch"),
        "{request}"
    );
    // The goal selector "general" resolves to the integrating entry.
    let inspected = body(reply_named(&replies, "goal_inspect")[0]);
    assert_eq!(inspected["kind"], "goal_inspection", "{inspected}");
    assert_eq!(inspected["target"], json!(entry), "{inspected}");
    assert_eq!(
        body(reply_named(&replies, "candidates")[0])["kind"],
        "observer_candidate_inventory"
    );
}

/// The same operations from a Claude turn that continues a general original
/// Codex refused at its usage limit (Claude standing in for Codex).
#[cfg(unix)]
#[tokio::test]
async fn claude_quota_continuation_keeps_the_general_coordination_powers() {
    let mut fixture = Fixture::new(false, false).with_work_topic();
    fixture.config.interaction.as_mut().unwrap().general_harness = None;
    // The retained Codex thread keeps its native goal while Claude stands in;
    // goal RPCs are thread metadata and need no Codex usage.
    fixture.config.codex.binary = codex_goal_fixture(&fixture.state);
    // Keep the host's own Codex history out of this fixture.
    fixture.config.codex.auto_attach_latest_history = false;
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let store = &app.shared.store;
    let work = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(entry, HUMAN).unwrap();
    app.ensure_session(work, HUMAN).unwrap();
    store
        .set_session_codex_thread(entry, "codex-general")
        .unwrap();
    store.set_session_codex_thread(work, "codex-work").unwrap();
    let binding = store
        .interaction_presentation_list(HUMAN, entry, 0, 0)
        .unwrap()["binding"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = uuid::Uuid::now_v7().to_string();
    store
        .conversation_input_capture(HUMAN, entry, &binding, &id, "Ask the work topic to review")
        .unwrap();
    let session = store.get_session(entry).unwrap().unwrap();
    let refused = store
        .record_turn_started(
            session.id,
            &TurnRequest {
                session_key: entry,
                from_user_id: HUMAN,
                prompt: "Ask the work topic to review".into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            },
        )
        .unwrap();
    {
        let conn = rusqlite::Connection::open(fixture._root.path().join("general.sqlite")).unwrap();
        conn.execute(
            "UPDATE turns SET status='failed',completed_at=datetime('now'),native_thread_id='codex-general',
               execution_harness='codex' WHERE id=?1",
            [refused],
        )
        .unwrap();
        conn.execute(
            "UPDATE conversation_inputs SET phase='accepted',local_turn=?2 WHERE id=?1",
            rusqlite::params![id, refused],
        )
        .unwrap();
    }
    let reset = Utc::now().timestamp() + 3600;
    assert!(
        store
            .general_quota_refusal_record(refused, HUMAN, "codex-general", "codex-turn", reset)
            .unwrap()
    );
    store
        .provider_fallback_activate(
            entry,
            HUMAN,
            crate::execution::Harness::Codex,
            crate::execution::Harness::Claude,
            "codex_usage_limit",
            reset,
            true,
        )
        .unwrap();
    provider_fallback::sync(&app.shared).unwrap();
    assert!(
        store
            .general_quota_refusal_claim(refused, "claude")
            .unwrap()
    );
    fixture.script(json!([
        ["inputs", {}],
        ["coordination_inputs", {}],
        ["session_request", {"parent_instruction":"$PARENT","request_id":"review-1",
            "selector":"t5","text":"Please review the plan"}],
        ["session_goal", {"action":"status"}],
        ["session_goal", {"action":"clear"}],
        ["session_goal", {"action":"status"}],
        ["goal_inspect", {"selector":"general"}],
        ["candidates", {"mode":"inventory","selectors":[]}]
    ]));
    let refusal = store.general_quota_refusal(refused).unwrap().unwrap();
    general::deliver_quota(&app, &refusal, entry).await.unwrap();
    let replies = wait_for("the scripted controller replies", || {
        let replies = fixture.replies();
        (replies.len() == 8).then_some(replies)
    })
    .await;
    assert!(
        replies.iter().all(|r| r["success"] == true
            && !matches!(
                body(r)["kind"].as_str(),
                Some("session_request_unavailable" | "goal_rejected")
            )),
        "{replies:#?}"
    );
    let inputs = body(reply_named(&replies, "inputs")[0]);
    assert_eq!(inputs["inputs"][0]["input_ref"], json!(id), "{inputs}");
    assert_eq!(
        body(reply_named(&replies, "coordination_inputs")[0])["inputs"],
        json!([])
    );
    let request = body(reply_named(&replies, "session_request")[0]);
    assert_eq!(request["kind"], "session_request_rejected", "{request}");
    // The goal the human asked to clear is the Codex thread's goal.
    let goals: Vec<Value> = reply_named(&replies, "session_goal")
        .into_iter()
        .map(body)
        .collect();
    assert_eq!(goals[0]["harness"], "codex", "{goals:#?}");
    assert_eq!(
        goals[0]["goal"]["objective"], "Finish the review loop",
        "{goals:#?}"
    );
    assert_eq!(goals[1]["cleared"], true, "{goals:#?}");
    assert_eq!(goals[2]["goal"], Value::Null, "{goals:#?}");
    let inspected = body(reply_named(&replies, "goal_inspect")[0]);
    assert_eq!(inspected["kind"], "goal_inspection", "{inspected}");
    assert_ne!(inspected["availability"], "unsupported", "{inspected}");
}

/// A stdio Codex app server that keeps one native goal of `codex-general`
/// in a file and answers goal reads and clears; nothing else.
fn codex_goal_fixture(state: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let goal = state.join("codex-goal.json");
    std::fs::write(
        &goal,
        json!({"threadId":"codex-general","objective":"Finish the review loop","status":"active",
            "tokenBudget":null,"tokensUsed":0,"timeUsedSeconds":0,"createdAt":1,"updatedAt":1})
        .to_string(),
    )
    .unwrap();
    let path = state.join("codex");
    std::fs::write(
        &path,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys
goal_path = {goal:?}
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method = request.get("method")
    goal = json.load(open(goal_path)) if os.path.exists(goal_path) else None
    if method == "thread/goal/get":
        result = dict(goal=goal)
    elif method == "thread/goal/snapshot":
        result = dict(goal=goal, revision="rev-" + ("set" if goal else "none"))
    elif method == "thread/goal/clear":
        if goal:
            os.remove(goal_path)
        result = dict(cleared=goal is not None)
    else:
        result = dict()
    print(json.dumps(dict(id=request["id"], result=result)), flush=True)
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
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
