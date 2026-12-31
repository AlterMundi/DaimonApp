//! End-to-end fixtures of the integrator duties on a Claude-served general:
//! heartbeat attention with mailbox offers, routed returns across a restart,
//! and the switch back to Codex. Fixture Claude worker and mailbox host, a
//! disposable database, no provider, no Telegram.
use super::tests::{cold_interaction_config, json_lines};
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
    call = 0
    for operation, arguments in script:
        # Not a call: the script goes on once the round of a goal is held.
        if operation == "until_goal_held":
            limit = time.time() + 60
            while not os.path.exists(os.path.join(state, "goal-held")):
                assert time.time() < limit, "no round of a goal is held"
                time.sleep(0.05)
            continue
        call += 1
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
while first.get("nativeGoalCommand") and os.path.exists(os.path.join(state, "hold-goal")):
    open(os.path.join(state, "goal-held"), "w").close()
    time.sleep(0.05)
answer = "Reviewed: " + first["text"][:60]
# While `declare` exists, a routed handoff is answered as complete.
if os.path.exists(os.path.join(state, "declare")):
    import re
    current = re.search(r"Current instruction: (\S+)", first["text"])
    addressed = re.search(r"Addressed requests: (\[[^\n]*\])", first["text"])
    if current and addressed:
        requests = json.loads(addressed.group(1))
        answer += "\n<daimon-result>" + json.dumps(dict(requests=requests, covered=[current.group(1)],
                                                         completed=requests, deferred=[])) + "</daimon-result>"
outcome = dict(phase="completed", sessionId=native, text=answer)
# The next turn, once, is a console draft that never reached Enter.
if os.path.exists(os.path.join(state, "unsent")):
    os.remove(os.path.join(state, "unsent"))
    outcome = dict(phase="not_submitted", sessionId=native, reason="console_draft_not_submitted")
# While `quota` exists, the provider refuses the turn before any work.
if os.path.exists(os.path.join(state, "quota")):
    outcome = dict(phase="subscription_limited", sessionId=native, workObserved=False, terminalObserved=True,
                   limit=dict(window="five_hour", resets_at=int(time.time()) + 3600))
print(json.dumps(dict(ids, type="outcome", outcome=outcome)), flush=True)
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
        json_lines(&self.path("starts.jsonl"))
    }
}

/// The worker is still writing its last line when a polling test reads.
#[test]
fn a_line_half_written_is_not_read_yet() {
    let fixture = Fixture::new(false, false);
    let log = fixture.path("starts.jsonl");
    std::fs::write(&log, "{\"n\":1}\n{\"n\":").unwrap();
    assert_eq!(fixture.starts(), [json!({"n": 1})]);
    std::fs::write(&log, "{\"n\":1}\n{\"n\":2}\n").unwrap();
    assert_eq!(fixture.starts(), [json!({"n": 1}), json!({"n": 2})]);
}

#[test]
#[should_panic(expected = "EOF while parsing")]
fn a_whole_line_that_is_not_json_still_fails() {
    let fixture = Fixture::new(false, false);
    std::fs::write(fixture.path("starts.jsonl"), "{\"n\":\n").unwrap();
    fixture.starts();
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
    // The last pass may just have begun an attempt: the retry delay is kept in
    // whole seconds. It has to end; one that stays queued fails here.
    wait_for("the end of every attempt of the unsent return", || {
        phases(&restarted, entry)
            .iter()
            .all(|(source, _, phase)| source != &unsent || phase != "queued")
            .then_some(())
    })
    .await;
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

/// An automatic input whose console draft was never submitted blocks nobody:
/// the person's next message is answered in the same native session, and the
/// input is delivered later, once.
async fn never_written_blocks_nobody(app: &App, fixture: &Fixture, native: &Value) {
    let entry = fixture.entry;
    let unsent = wait_for("the input that was never written", || {
        deliveries(app, entry)
            .into_iter()
            .find(|d| d["phase"] == "retained_unsent")
    })
    .await;
    let answered = human_original(app, entry, "Are you there").await;
    reply(app, &answered).await;
    let starts = fixture.starts();
    let last = starts.last().unwrap();
    assert_eq!(last["humanOriginal"], true);
    assert_eq!(&last["resume"]["sessionId"], native);

    let mut again = None;
    for _ in 0..8 {
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        heartbeat::recover_unsent(app).await.unwrap();
        workflows::recover_unsent(app).await.unwrap();
        again = deliveries(app, entry)
            .into_iter()
            .find(|d| d["source"] == unsent["source"] && d["phase"] == "delivered");
        if again.is_some() {
            break;
        }
    }
    let again = again.expect("what was never written is delivered later");
    assert_eq!(&again["native_session"], native);
    let sent = fixture.starts().len();
    heartbeat::recover_unsent(app).await.unwrap();
    workflows::recover_unsent(app).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(fixture.starts().len(), sent);
}

#[cfg(unix)]
#[tokio::test]
async fn a_return_never_written_leaves_the_general_answering() {
    let fixture = Fixture::new(false, true);
    let entry = fixture.entry;
    let target = SessionKey::new(entry.chat_id, Some(5));
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    app.ensure_session(target, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(target, "worker-native")
        .unwrap();
    let first = human_original(&app, entry, "Start").await;
    reply(&app, &first).await;
    flag(&fixture.path("unsent"), true);
    let returned = app
        .shared
        .store
        .test_routed_result(entry, target, "a request");
    workflows::returned(app.clone(), &returned, HUMAN).unwrap();
    wait_for("the return's start", || {
        (fixture.starts().len() == 2).then_some(())
    })
    .await;
    let native = fixture.starts()[1]["resume"]["sessionId"].clone();
    assert!(native.is_string());
    never_written_blocks_nobody(&app, &fixture, &native).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_heartbeat_never_written_leaves_the_general_answering() {
    let fixture = Fixture::new(true, false);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    configure_mailbox_heartbeat(&app, entry);
    let first = human_original(&app, entry, "Start").await;
    reply(&app, &first).await;
    fixture.mail("1");
    flag(&fixture.path("unsent"), true);
    tick_now(&app, entry).await;
    wait_for("the heartbeat's start", || {
        (fixture.starts().len() == 2).then_some(())
    })
    .await;
    let native = fixture.starts()[1]["resume"]["sessionId"].clone();
    assert!(native.is_string());
    never_written_blocks_nobody(&app, &fixture, &native).await;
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
        json_lines(&self.path("replies.jsonl"))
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
    // Its own goal is admitted as a goal delivery of its native session,
    // never through Codex goal control.
    let goal = body(reply_named(&replies, "session_goal")[0]);
    assert_eq!(goal["kind"], "goal", "{goal}");
    assert_eq!(goal["harness"], "claude", "{goal}");
    assert_eq!(goal["admitted"], true, "{goal}");
    assert!(goal["delivery"].is_string(), "{goal}");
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

/// A session_request from a Claude-served general reaches its Claude target,
/// and the target's result returns to the general as one attributed delivery
/// of its native session, with the saved continuation, exactly once. It is
/// never a turn of the general's retained Codex binding, where it stayed
/// unsent (Oliva, request 601d3a86, return 0d5a4c2f).
#[cfg(unix)]
#[tokio::test]
async fn claude_general_session_request_result_returns_as_one_delivery() {
    let fixture = Fixture::new(false, false).with_portable_topics();
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    // The real cut-over: the general keeps its Codex thread as binding.
    app.shared
        .store
        .set_session_codex_thread(entry, "retained-codex-thread")
        .unwrap();
    let work = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(work, HUMAN).unwrap();
    // The work topic declares its answer complete, as a Claude topic does.
    flag(&fixture.path("declare"), true);
    fixture.script(json!([
        ["session_request", {"request_id":"review-1","selector":"t5","text":"Please review the plan",
            "continuation":"Tell the human what the work topic answered"}]
    ]));
    let id = human_original(&app, entry, "Ask the work topic to review the plan").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    let request = body(reply_named(&replies, "session_request")[0]);
    assert_eq!(request["new_admission"], true, "{request}");
    assert_eq!(request["continuation_saved"], true, "{request}");
    let request_id = request["request"]["id"].as_str().unwrap().to_owned();
    // The work topic answers (the second worker start): the request returns.
    let returned = wait_for("the work topic's result", || {
        app.shared
            .store
            .interaction_session_selected(entry, HUMAN, "retained-codex-thread", &request_id)
            .ok()
            .filter(|call| call.phase == "returned")
    })
    .await;
    let carrier = returned.return_instruction.clone().unwrap();
    // Its result reaches the general once, as an attributed delivery.
    let delivered = wait_for("the returned result as a general turn", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["kind"] == "session_return" && d["phase"] == "delivered")
    })
    .await;
    assert_eq!(delivered["source"], json!(carrier), "{delivered}");
    let starts = fixture.starts();
    assert_eq!(starts.len(), 3, "{starts:#?}");
    let (human, helper, back) = (&starts[0], &starts[1], &starts[2]);
    assert!(
        helper["text"]
            .as_str()
            .unwrap()
            .contains("Please review the plan"),
        "{helper}"
    );
    assert_eq!(back["humanOriginal"], false);
    let text = back["text"].as_str().unwrap();
    assert!(text.starts_with("[Gateway session return · "), "{text}");
    assert!(text.contains("Reviewed: "), "{text}");
    assert!(
        text.contains("Tell the human what the work topic answered"),
        "{text}"
    );
    // It continues the general's own native session and topic.
    assert_eq!(back["resume"]["sessionId"], delivered["native_session"]);
    assert_eq!(back["topicId"], human["topicId"]);
    // The carrier instruction is settled with that turn.
    let instruction = app
        .shared
        .store
        .interaction_instruction(&carrier, HUMAN)
        .unwrap()
        .unwrap();
    assert_eq!(
        instruction.phase,
        crate::interaction::TransportPhase::Accepted
    );
    // A repeated dispatch of the carrier sends nothing again.
    routing::dispatch(&app, &carrier, HUMAN).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(fixture.starts().len(), 3);
    assert_eq!(
        deliveries(&app, entry)
            .iter()
            .filter(|d| d["kind"] == "session_return")
            .count(),
        1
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

/// An earlier original of a Claude-served general stays routable from a later
/// turn, as a Codex general routes any retained original of its entry:
/// `inputs` lists it after the current one and `dispatch` admits it.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_dispatches_an_earlier_original() {
    let fixture = Fixture::new(false, false).with_work_topic();
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let work = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(work, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(work, "codex-work")
        .unwrap();
    let first = human_original(&app, entry, "Ask the work topic to check the targets").await;
    reply(&app, &first).await;
    fixture.script(json!({"when":"Report it","calls":[
        ["inputs", {}],
        ["dispatch", {"input_ref":first,"destinations":[{"selector":"work","relation":"new","requests":[]}]}],
        ["dispatch", {"input_ref":"$INPUT","destinations":[{"selector":"work","relation":"new","requests":[]}]}],
        ["dispatch", {"input_ref":first,"destinations":[{"selector":"work","relation":"new","requests":[]}]}]
    ]}));
    let second = human_original(&app, entry, "Report it to the work topic as well").await;
    reply(&app, &second).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 4, "{replies:#?}");
    assert!(replies.iter().all(|r| r["success"] == true), "{replies:#?}");
    let inputs = body(&replies[0]);
    assert_eq!(inputs["inputs"][0]["input_ref"], json!(second), "{inputs}");
    assert_eq!(inputs["inputs"][0]["current_turn"], true, "{inputs}");
    assert_eq!(inputs["inputs"][1]["input_ref"], json!(first), "{inputs}");
    assert_eq!(inputs["inputs"][1]["current_turn"], false, "{inputs}");
    let earlier = body(&replies[1]);
    assert_eq!(earlier["input_ref"], json!(first), "{earlier}");
    assert_eq!(earlier["results"][0]["new_admission"], true, "{earlier}");
    assert_eq!(body(&replies[2])["results"][0]["new_admission"], true);
    // The same selection again is the same admission, never a second one.
    let again = body(&replies[3]);
    assert_eq!(again["results"][0]["new_admission"], false, "{again}");
    assert_eq!(
        again["results"][0]["instruction"],
        earlier["results"][0]["instruction"]
    );
}

/// A work record configured: session_request and dispatch replies carry the
/// target project's open agreements, and record_add records an agreement in
/// one call with the turn's original as its origin.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_sees_open_agreements_and_records_one() {
    let mut fixture = Fixture::new(false, false).with_work_topic();
    let record = tempfile::tempdir().unwrap();
    std::fs::write(
        record.path().join("project.json"),
        r#"{"name":"example-goals"}"#,
    )
    .unwrap();
    let calls = record.path().join("calls");
    let script = format!(
        "echo \"$*\" >> '{}'; case \"$3\" in list) echo '[{{\"alias\":\"eg-1a2b3c4d\",\"title\":\"Show agreements\",\"state\":\"in-progress\"}}]';; new) echo 'eg-5e6f7a8b 5e6f7a8b-0000-4000-8000-000000000000'; echo 'commit 0123abcd';; esac",
        calls.display()
    );
    fixture.config.interaction.as_mut().unwrap().work_record =
        Some(crate::interaction::WorkRecordConfig {
            root: record.path().to_path_buf(),
            command: vec!["sh".into(), "-c".into(), script, "sh".into()],
            timeout_seconds: Some(5),
        });
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let work = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(work, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(work, "codex-work")
        .unwrap();
    fixture.script(json!({"when":"Agreed","calls":[
        ["session_request", {"request_id":"agreements-1","selector":"t5","text":"Please start the agreed work"}],
        ["inputs", {}],
        ["dispatch", {"input_ref":"$INPUT","destinations":[{"selector":"work","relation":"new","requests":[]}]}],
        ["record_add", {"title":"Show open agreements on session_request","paths":["src/app/agreements.rs"]}],
        ["record_add", {"title":"two\nlines"}]
    ]}));
    let original = human_original(&app, entry, "Agreed: show the open agreements").await;
    reply(&app, &original).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 5, "{replies:#?}");
    let request = body(&replies[0]);
    assert_eq!(request["kind"], "local_session_request", "{request}");
    let open = &request["open_agreements"]["records"][0];
    assert_eq!(open["record"], "example-goals", "{request}");
    assert_eq!(open["targets"], json!(["t5"]), "{request}");
    assert_eq!(
        open["items"][0],
        "eg-1a2b3c4d [in-progress] Show agreements"
    );
    let routed = body(&replies[2]);
    assert_eq!(
        routed["kind"], "integrator_routing_outcomes",
        "{:#?}",
        replies[2]
    );
    assert_eq!(
        routed["open_agreements"]["records"][0]["items"], open["items"],
        "{routed}"
    );
    let added = body(&replies[3]);
    assert_eq!(added["kind"], "record_item", "{added}");
    assert_eq!(added["cite"], "Record: eg-5e6f7a8b");
    assert_eq!(added["committed"], true);
    assert_eq!(body(&replies[4])["kind"], "record_add_rejected");
    let calls = std::fs::read_to_string(&calls).unwrap();
    let new = calls.lines().find(|line| line.contains(" new ")).unwrap();
    assert!(
        new.contains("--commit")
            && new.contains("--origin ")
            && new.contains("--field paths=src/app/agreements.rs"),
        "{calls}"
    );
    assert!(
        new.ends_with("-- Show open agreements on session_request"),
        "{calls}"
    );
    // The listing is cached: one read served both replies.
    assert_eq!(
        calls.lines().filter(|line| line.contains(" list ")).count(),
        1,
        "{calls}"
    );
}

/// A heartbeat batch delivered to a Claude-served general is a coordination
/// parent of its delivery turn: coordination_inputs lists it, a session
/// request and the general's own goal anchor on it, and an earlier human
/// original can still be dispatched from that turn.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_heartbeat_turn_coordinates() {
    let fixture = Fixture::new(true, false).with_work_topic();
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let work = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(work, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(work, "codex-work")
        .unwrap();
    configure_mailbox_heartbeat(&app, entry);
    let earlier = human_original(&app, entry, "Keep the work topic informed").await;
    reply(&app, &earlier).await;
    fixture.script(json!({"when":"heartbeat_attention","calls":[
        ["coordination_inputs", {}],
        ["session_request", {"parent_instruction":"$PARENT","request_id":"heartbeat-ask-1",
            "selector":"t5","text":"A peer mail arrived; please review it"}],
        ["session_goal", {"action":"status"}],
        ["inputs", {}],
        ["dispatch", {"input_ref":"$INPUT","destinations":[{"selector":"work","relation":"new","requests":[]}]}],
        ["matrix_status", {}],
        ["heartbeat_reported", {"return_id":"$RETURN","revision":"$REVISION"}]
    ]}));
    fixture.mail("1");
    tick_now(&app, entry).await;
    let replies = wait_for("the heartbeat turn", || {
        let replies = fixture.replies();
        (replies.len() == 7).then_some(replies)
    })
    .await;
    let named = |operation: &str| reply_named(&replies, operation)[0].clone();
    let inputs = body(&named("coordination_inputs"));
    assert_eq!(inputs["inputs"].as_array().unwrap().len(), 1, "{inputs}");
    let parent = &inputs["inputs"][0];
    assert_eq!(parent["author"]["kind"], "general_delivery", "{inputs}");
    assert_eq!(
        parent["author"]["delivery_kind"], "heartbeat_attention",
        "{inputs}"
    );
    assert_eq!(parent["eligible_human_parent"], false, "{inputs}");
    assert_eq!(parent["eligible_coordination_parent"], true, "{inputs}");
    let request = body(&named("session_request"));
    assert_eq!(request["kind"], "local_session_request", "{request}");
    assert_eq!(request["new_admission"], true, "{request}");
    assert_eq!(
        request["request"]["parent_instruction"],
        parent["instruction"]
    );
    let goal = body(&named("session_goal"));
    assert_eq!(goal["kind"], "goal", "{goal}");
    assert_eq!(goal["admitted"], true, "{goal}");
    let originals = body(&named("inputs"));
    assert_eq!(
        originals["inputs"][0]["input_ref"],
        json!(earlier),
        "{originals}"
    );
    assert_eq!(originals["inputs"][0]["current_turn"], false, "{originals}");
    let routed = named("dispatch");
    assert_eq!(routed["success"], true, "{routed}");
    assert_eq!(
        body(&routed)["results"][0]["new_admission"],
        true,
        "{routed}"
    );
    // An argument error names its cause after the generic text.
    let status = named("matrix_status");
    assert_eq!(status["success"], false, "{status}");
    assert!(
        status["text"].as_str().unwrap().contains("Cause: "),
        "{status}"
    );
    assert_eq!(named("heartbeat_reported")["success"], true);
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

/// With a large enrollment (61 topics, as on a real body) the Claude general's
/// default conversation and candidates reads succeed within its reply bound:
/// paged by default, never withheld for size.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_default_reads_fit_with_a_large_enrollment() {
    let mut fixture = Fixture::new(false, false);
    let targets: Vec<Value> = (0..61)
        .map(|n| json!({"name":format!("t{}", 1000 + n),"topic_id":1000 + n,"harness":"claude"}))
        .collect();
    fixture.config.interaction.as_mut().unwrap().targets =
        serde_json::from_value(json!(targets)).unwrap();
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    for n in 0..61 {
        let key = SessionKey::new(HUMAN, Some(1000 + n));
        app.ensure_session(key, HUMAN).unwrap();
        app.shared
            .store
            .set_session_codex_thread(key, &format!("codex-{n}"))
            .unwrap();
    }
    fixture.script(json!([
        ["conversation", {}],
        ["candidates", {"mode":"inventory","selectors":[]}]
    ]));
    let id = human_original(&app, entry, "What is going on across my topics?").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 2, "{replies:#?}");
    for reply in &replies {
        let text = reply["text"].as_str().unwrap();
        assert_eq!(reply["success"], true, "{} {text:.400}", reply["operation"]);
        assert!(
            text.chars().count() <= foreground::CONTROLLER_REPLY_CHARS,
            "{} {}",
            reply["operation"],
            text.chars().count()
        );
    }
    let conversation = body(reply_named(&replies, "conversation")[0]);
    assert_eq!(
        conversation["presentation"]["goal_failure_evidence_bounded"]["topics"], 62,
        "{conversation:.2000}"
    );
    let candidates = body(reply_named(&replies, "candidates")[0]);
    assert_eq!(candidates["total"], 61, "{candidates:.2000}");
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

/// The owner's topic workspace migration names the Claude-served general's
/// real harness and refuses to move it: no settle or turn-time relocation
/// reaches its console, so a committed move strands the console in the old
/// directory and every later turn is refused as a workspace mismatch.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_owner_workspace_migration_is_refused_before_any_change() {
    let mut fixture = Fixture::new(false, false);
    let root = tempfile::tempdir().unwrap();
    fixture
        .config
        .interaction
        .as_mut()
        .unwrap()
        .topic_workspace_root = Some(root.path().canonicalize().unwrap());
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let session = app.ensure_session(entry, HUMAN).unwrap();
    let store = &app.shared.store;
    store
        .set_session_codex_thread(entry, "general-codex-thread")
        .unwrap();
    let before = store.get_session(entry).unwrap().unwrap().cwd;
    let topic = entry.thread_id;
    let run = |args: String| creation::workspace_owner_command(&app, HUMAN, &args);

    let plan = run(format!("plan {topic} {}", session.id)).unwrap();
    assert_eq!(plan["harness"], "claude", "{plan}");
    let id = "018f0c7e-0000-7000-8000-0000000000dd";
    let refused = run(format!("prepare {topic} {} {id}", session.id)).unwrap_err();
    assert!(
        refused.to_string().contains("general conversation"),
        "{refused:#}"
    );
    let previous = tempfile::tempdir().unwrap();
    let repair = format!(
        "repair {topic} {} {id} {} {}",
        session.id,
        uuid::Uuid::new_v4(),
        previous.path().display()
    );
    assert!(run(repair).is_err());
    assert!(
        store
            .workspace_migration(id, entry, HUMAN)
            .unwrap()
            .is_none()
    );
    assert_eq!(store.get_session(entry).unwrap().unwrap().cwd, before);

    // A Codex-served general keeps its projectless Codex migration.
    let mut codex = Fixture::new(false, false);
    let interaction = codex.config.interaction.as_mut().unwrap();
    interaction.general_harness = None;
    interaction.topic_workspace_root = Some(root.path().canonicalize().unwrap());
    let app = App::bootstrap(codex.config.clone()).await.unwrap();
    let session = app.ensure_session(codex.entry, HUMAN).unwrap();
    let plan =
        creation::workspace_owner_command(&app, HUMAN, &format!("plan {topic} {}", session.id))
            .unwrap();
    assert_eq!(plan["harness"], "codex", "{plan}");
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

// --- Goal controls of a Claude-served general ---

fn telegram_update(entry: SessionKey, update: i64, text: &str) -> crate::telegram::Update {
    serde_json::from_value(
        json!({"update_id":update,"direct_human_text":true,"message":{
        "message_id":update,"message_thread_id":entry.thread_id,
        "chat":{"id":entry.chat_id,"type":"supergroup","is_forum":true},
        "from":{"id":HUMAN,"is_bot":false,"first_name":"Human"},"text":text}}),
    )
    .unwrap()
}

fn telegram_input(app: &App, update: i64) -> String {
    uuid::Uuid::new_v5(
        &uuid::Uuid::NAMESPACE_URL,
        format!("telegram:{}:{update}", app.shared.bot_id).as_bytes(),
    )
    .to_string()
}

async fn telegram(app: &App, entry: SessionKey, update: i64, text: &str) {
    HUMAN_UPDATE_ID
        .scope(
            update,
            Box::pin(app.process_update(telegram_update(entry, update, text))),
        )
        .await
        .unwrap();
}

/// A paired human's Telegram /goal in a Claude-served general is Claude's
/// native goal command on the general's Claude route: set, status and clear
/// each reach the native session once, a repeated update is the same
/// original, and pause/resume are answered without submission (a held goal
/// is never changed by them).
#[cfg(unix)]
#[tokio::test]
async fn claude_general_forwards_telegram_goal_set_status_and_clear_once() {
    let fixture = Fixture::new(false, false);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    // The Codex goal RPC stays unavailable for this general.
    assert!(goals::portable_goal_unavailable(&app.shared, entry).is_some());
    for text in ["/goal pause", "/goal resume"] {
        assert_eq!(
            general::telegram_goal(&app.shared, entry, text),
            Some(general::TelegramGoal::Unsupported),
            "{text}"
        );
    }
    assert_eq!(general::telegram_goal(&app.shared, entry, "/status"), None);
    assert_eq!(general::telegram_goal(&app.shared, entry, "Hola"), None);

    let sent = [
        (7001, "/goal Ship the release notes"),
        (7002, "/goal"),
        (7003, "/goal clear"),
    ];
    for (update, text) in sent {
        telegram(&app, entry, update, text).await;
        let answer = reply(&app, &telegram_input(&app, update)).await;
        assert_eq!(answer["text"], format!("Reviewed: {text}"), "{answer}");
        // A repeated Telegram update is the same original, never a second turn.
        telegram(&app, entry, update, text).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let starts = fixture.starts();
    assert_eq!(starts.len(), sent.len(), "each /goal reaches Claude once");
    for (start, (update, text)) in starts.iter().zip(sent) {
        assert_eq!(start["inputId"], telegram_input(&app, update));
        assert_eq!(start["text"], text);
        assert_eq!(start["nativeGoalCommand"], true);
        assert_eq!(start["humanOriginal"], true);
    }
    // The human is recorded as the goal's last author, as in routed topics.
    assert!(
        session_goal::status_line(&app.shared, entry)
            .unwrap()
            .contains("by you")
    );
    // Set, status and clear continue the same native session.
    for later in &starts[1..] {
        assert_eq!(
            later["resume"]["sessionId"],
            starts[0]["freshNativeSessionId"]
        );
    }
}

/// A Codex general keeps Telegram /goal on its Codex goal RPC, and so does a
/// Codex general that Claude only stands in for: no Claude forwarding.
#[cfg(unix)]
#[tokio::test]
async fn codex_general_keeps_telegram_goal_on_the_codex_goal_rpc() {
    for harness in [Some(crate::execution::Harness::Codex), None] {
        let mut fixture = Fixture::new(false, false);
        fixture.config.interaction.as_mut().unwrap().general_harness = harness;
        let entry = fixture.entry;
        let app = App::bootstrap(fixture.config.clone()).await.unwrap();
        assert!(goals::portable_goal_unavailable(&app.shared, entry).is_none());
        for text in [
            "/goal",
            "/goal Ship it",
            "/goal clear",
            "/goal pause",
            "/goal resume",
        ] {
            assert_eq!(
                general::telegram_goal(&app.shared, entry, text),
                None,
                "{text}"
            );
        }
        assert!(!general::goal_round_running(&app.shared, entry));
    }
}

/// session_goal from the general's own Claude turn (a human original or an
/// attributed delivery, never a routed instruction) is anchored to that
/// turn's exact controller execution: the native /goal command reaches the
/// general once, at its next turn boundary, attributed to the session (never
/// a human original). The same call is the same admission; pause and resume
/// change nothing.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_session_goal_from_its_own_turns_reaches_its_native_goal_once() {
    let fixture = Fixture::new(false, true);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    fixture.script(json!({"when":"Set a goal","calls":[
        ["session_goal", {"action":"set","condition":"Ship the release notes"}],
        ["session_goal", {"action":"set","condition":"Ship the release notes"}],
        ["session_goal", {"action":"pause"}],
        ["session_goal", {"action":"resume"}]
    ]}));
    let id = human_original(&app, entry, "Set a goal for the notes").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 4, "{replies:#?}");
    let goals: Vec<Value> = replies.iter().map(body).collect();
    assert_eq!(goals[0]["kind"], "goal", "{goals:#?}");
    assert_eq!(goals[0]["harness"], "claude");
    assert_eq!(goals[0]["new_admission"], true);
    assert!(goals[0]["attribution"].is_object(), "{goals:#?}");
    // The same call in the same turn returns its retained admission.
    assert_eq!(goals[1]["new_admission"], false, "{goals:#?}");
    assert_eq!(goals[1]["delivery"], goals[0]["delivery"]);
    for paused in &goals[2..] {
        assert_eq!(paused["kind"], "goal_rejected", "{paused}");
    }
    let goal = wait_for("the session's goal command", || {
        fixture
            .starts()
            .into_iter()
            .find(|start| start["text"] == "/goal Ship the release notes")
    })
    .await;
    assert_eq!(goal["nativeGoalCommand"], true);
    assert_eq!(goal["humanOriginal"], false, "never a human original");
    assert_eq!(goal["routedHostAccess"], true);
    // It continues the general's native session.
    assert_eq!(
        goal["resume"]["sessionId"],
        fixture.starts()[0]["freshNativeSessionId"]
    );
    let delivered = wait_for("the delivered goal command", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["kind"] == "goal" && d["phase"] == "delivered")
    })
    .await;
    assert_eq!(delivered["id"], goals[0]["delivery"]);
    let status = session_goal::status_line(&app.shared, entry).unwrap();
    assert!(status.contains("set by Daimon"), "{status}");

    // From an attributed delivery turn (a routed return) as well.
    let target = SessionKey::new(entry.chat_id, Some(5));
    app.ensure_session(target, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(target, "worker-native")
        .unwrap();
    fixture.script(json!({"when":"[Gateway internal return","calls":[
        ["session_goal", {"action":"clear"}]
    ]}));
    let result = app
        .shared
        .store
        .test_routed_result(entry, target, "first request");
    workflows::returned(app.clone(), &result, HUMAN).unwrap();
    let cleared = wait_for("the delivery turn's goal call", || {
        fixture.replies().get(4).map(body)
    })
    .await;
    assert_eq!(cleared["kind"], "goal", "{cleared}");
    assert_eq!(cleared["new_admission"], true, "{cleared}");
    wait_for("the clear command", || {
        fixture
            .starts()
            .into_iter()
            .find(|start| start["text"] == "/goal clear" && start["nativeGoalCommand"] == true)
    })
    .await;
    assert_eq!(
        fixture
            .starts()
            .iter()
            .filter(|start| start["nativeGoalCommand"] == true)
            .count(),
        2
    );
}

/// A daimon re-arms its own goal from any turn of the Claude-served general:
/// a goal round and a heartbeat turn set a new goal, a re-set of the goal
/// already active (case and spacing aside) is a no-op returning that receipt
/// and never a second round, and a run of distinct re-arms in one window
/// trips the repetition guard with a structured receipt.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_goal_rearms_are_deduplicated_and_guarded_from_any_turn() {
    let fixture = Fixture::new(true, true);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    configure_mailbox_heartbeat(&app, entry);
    let goal_starts = |fixture: &Fixture| -> Vec<String> {
        fixture
            .starts()
            .into_iter()
            .filter(|start| start["nativeGoalCommand"] == true)
            .map(|start| start["text"].as_str().unwrap().to_owned())
            .collect()
    };

    // A human original sets the goal.
    fixture.script(json!({"when":"Set a goal","calls":[
        ["session_goal", {"action":"set","condition":"Ship the release notes"}]
    ]}));
    flag(&fixture.path("hold"), true);
    let id = human_original(&app, entry, "Set a goal for the notes").await;
    let set = wait_for("the human turn's goal set", || {
        fixture.replies().first().map(body)
    })
    .await;
    assert_eq!(set["kind"], "goal", "{set}");
    assert_eq!(set["new_admission"], true, "{set}");
    // Its goal round re-sets the same goal (a no-op) and then a new one.
    fixture.script(json!({"when":"/goal Ship","calls":[
        ["session_goal", {"action":"set","condition":"  ship THE release   notes "}],
        ["session_goal", {"action":"set","condition":"Publish the notes"}]
    ]}));
    flag(&fixture.path("hold"), false);
    reply(&app, &id).await;
    let replies = wait_for("the goal round's calls", || {
        let replies = fixture.replies();
        (replies.len() == 3).then_some(replies)
    })
    .await;
    let same = body(&replies[1]);
    assert_eq!(same["deduplicated"], true, "{same}");
    assert_eq!(same["new_admission"], false, "{same}");
    assert_eq!(same["delivery"], set["delivery"], "{same}");
    let next = body(&replies[2]);
    assert_eq!(next["kind"], "goal", "a goal round sets a new goal: {next}");
    assert_eq!(next["new_admission"], true, "{next}");
    wait_for("the new goal round", || {
        (goal_starts(&fixture).len() == 2).then_some(())
    })
    .await;
    assert_eq!(
        goal_starts(&fixture),
        ["/goal Ship the release notes", "/goal Publish the notes"],
        "the same goal is never a second round"
    );

    // A heartbeat turn sets a goal too.
    wait_for("an idle general", || {
        deliveries(&app, entry)
            .iter()
            .all(|d| d["kind"] != "goal" || d["phase"] == "delivered")
            .then_some(())
    })
    .await;
    fixture.script(json!({"when":"heartbeat_attention","calls":[
        ["session_goal", {"action":"set","condition":"Answer the peer mail"}]
    ]}));
    fixture.mail("1");
    tick_now(&app, entry).await;
    let from_heartbeat = wait_for("the heartbeat turn's goal set", || {
        fixture.replies().get(3).map(body)
    })
    .await;
    assert_eq!(from_heartbeat["kind"], "goal", "{from_heartbeat}");
    assert_eq!(from_heartbeat["new_admission"], true, "{from_heartbeat}");
    wait_for("the heartbeat's goal round", || {
        goal_starts(&fixture)
            .iter()
            .any(|text| text == "/goal Answer the peer mail")
            .then_some(())
    })
    .await;

    // Distinct re-arms past the window's limit trip the guard, visibly.
    let cfg = routing::profile(&app.shared).unwrap();
    let mut outcomes = vec![];
    for n in 4..=7 {
        let planned = session_goal::plan(
            &app,
            &cfg,
            entry,
            HUMAN,
            &format!("native-turn-{n}"),
            Some(format!("parent-{n}")),
            json!({"action":"set","condition":format!("Goal number {n}")}),
        )
        .await
        .unwrap();
        let session_goal::Plan::Done(value) = planned else {
            panic!("the general's goal is answered by Gateway");
        };
        outcomes.push(value);
    }
    assert_eq!(outcomes[0]["kind"], "goal", "{outcomes:#?}");
    assert_eq!(outcomes[1]["kind"], "goal", "{outcomes:#?}");
    for tripped in &outcomes[2..] {
        assert_eq!(tripped["kind"], "goal_rejected", "{tripped}");
        assert_eq!(tripped["guard"], "repetition", "{tripped}");
        assert_eq!(tripped["rule"], "velocity", "{tripped}");
        assert_eq!(tripped["limit"], general::GOAL_SET_VELOCITY, "{tripped}");
    }
    let sets = deliveries(&app, entry)
        .into_iter()
        .filter(|d| d["kind"] == "goal")
        .count();
    assert_eq!(sets, 5, "a tripped re-arm queues nothing");
    // A status read is never guarded.
    let planned = session_goal::plan(
        &app,
        &cfg,
        entry,
        HUMAN,
        "native-turn-status",
        Some("parent-status".into()),
        json!({"action":"status"}),
    )
    .await
    .unwrap();
    let session_goal::Plan::Done(status) = planned else {
        panic!("the general's goal is answered by Gateway");
    };
    assert_eq!(status["kind"], "goal", "{status}");
}

/// A goal round yields to the integrator duties waiting behind it and never
/// jumps ahead of internal returns; nothing is dropped or reordered otherwise.
#[test]
fn claude_general_goal_rounds_yield_to_waiting_duties_in_order() {
    // (name, duty, goal round, human)
    let pick = |items: Vec<(&'static str, bool, bool, bool)>| {
        let mut pending: std::collections::VecDeque<_> = items.into();
        let mut order = vec![];
        while let Some(next) = duty_before_goal_round(&mut pending, |t| t.1, |t| t.2)
            .or_else(|| human_first(&mut pending, |t| t.1, |t| t.3 && !t.2))
        {
            order.push(next.0);
        }
        order
    };
    assert_eq!(
        pick(vec![
            ("goal", false, true, true),
            ("heartbeat", true, false, false),
            ("tribu", true, false, false),
            ("human", false, false, true),
        ]),
        ["heartbeat", "tribu", "goal", "human"]
    );
    // A goal round does not jump ahead of returns (arrival order).
    assert_eq!(
        pick(vec![
            ("return", true, false, false),
            ("goal", false, true, true),
            ("human", false, false, true),
        ]),
        ["return", "goal", "human"]
    );
    // Without waiting duties the order is unchanged.
    assert_eq!(
        pick(vec![
            ("goal", false, true, true),
            ("human", false, false, true)
        ]),
        ["goal", "human"]
    );
}

/// While a goal round keeps the Claude-served general busy, waiting duties
/// are still served between rounds: a queued routed return goes before a
/// queued goal round, and the heartbeat queues its batch behind a running
/// round instead of waiting for an idle general, then runs before the next
/// round. Each is sent once.
#[cfg(unix)]
#[tokio::test]
async fn claude_general_goal_rounds_yield_to_heartbeat_and_returns() {
    let fixture = Fixture::new(true, true);
    let entry = fixture.entry;
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    app.shared
        .store
        .set_session_codex_thread(entry, "retained-codex-thread")
        .unwrap();
    let target = SessionKey::new(entry.chat_id, Some(5));
    app.ensure_session(target, HUMAN).unwrap();
    app.shared
        .store
        .set_session_codex_thread(target, "worker-native")
        .unwrap();
    configure_mailbox_heartbeat(&app, entry);

    // A busy general; a goal round and then a routed return queue behind it.
    // The fixture worker holds a running goal round while `hold-goal` exists.
    flag(&fixture.path("hold"), true);
    flag(&fixture.path("hold-goal"), true);
    let busy = human_original(&app, entry, "Hold the general busy").await;
    wait_for("a busy Claude general", || {
        (fixture.starts().len() == 1).then_some(())
    })
    .await;
    telegram(&app, entry, 8001, "/goal Ship the release notes").await;
    let result = app
        .shared
        .store
        .test_routed_result(entry, target, "review request");
    workflows::returned(app.clone(), &result, HUMAN).unwrap();
    wait_for("a queued return", || {
        deliveries(&app, entry)
            .iter()
            .any(|d| d["phase"] == "queued")
            .then_some(())
    })
    .await;
    flag(&fixture.path("hold"), false);
    reply(&app, &busy).await;
    let round = wait_for("the goal round", || {
        let starts = fixture.starts();
        (starts.len() == 3).then_some(starts)
    })
    .await;
    assert!(
        round[1]["text"]
            .as_str()
            .unwrap()
            .starts_with("[Gateway internal return"),
        "the waiting return goes first: {round:#?}"
    );
    assert_eq!(round[2]["text"], "/goal Ship the release notes");
    wait_for("a running goal round", || {
        general::goal_round_running(&app.shared, entry).then_some(())
    })
    .await;

    // The heartbeat queues behind the running round, ahead of the next one.
    let message = fixture.mail("1");
    tick_now(&app, entry).await;
    let heartbeat = wait_for("the queued heartbeat batch", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["kind"] == "heartbeat_attention" && d["phase"] == "queued")
    })
    .await;
    telegram(&app, entry, 8002, "/goal Publish the notes").await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(fixture.starts().len(), 3, "nothing starts beside the round");
    flag(&fixture.path("hold-goal"), false);
    let starts = wait_for("the heartbeat and the next round", || {
        let starts = fixture.starts();
        (starts.len() == 5).then_some(starts)
    })
    .await;
    let text = starts[3]["text"].as_str().unwrap();
    assert!(
        text.starts_with("[Gateway internal return · heartbeat_attention]"),
        "the heartbeat runs between rounds: {starts:#?}"
    );
    assert!(text.contains(&format!("matrix-inbox:{message}")), "{text}");
    assert_eq!(starts[4]["text"], "/goal Publish the notes");
    reply(&app, &telegram_input(&app, 8002)).await;
    for _ in 0..2 {
        tick_now(&app, entry).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(fixture.starts().len(), 5, "nothing is sent twice");
    let sent = deliveries(&app, entry)
        .into_iter()
        .find(|d| d["id"] == heartbeat["id"])
        .unwrap();
    assert_eq!(sent["phase"], "delivered", "{sent}");
}

/// The integrator's goal controls reach a Claude topic from a Claude-served
/// general: inspect, prepare, status and execute through session_goal, once,
/// only under the human original that authorized them. A proposal without
/// that original never executes, nor does a control in a later turn with
/// another original. The general prepares its own goal like any other.
/// session_goal for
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
    // The topic's own round waits, and only this turn follows the script: what
    // the round returns is a later input to the general, which would change the
    // revision of its goal between an inspection and its control. That round is
    // with its worker before the topic is inspected again: its way there is part
    // of the revision too.
    flag(&fixture.path("hold-goal"), true);
    fixture.script(json!({"when":"Set the release goal","calls":[
        ["inputs", {}],
        ["goal_inspect", {"selector":"t5"}],
        start(None),
        ["goal_execute", {"id":"$CONTROL"}],
        start(Some("$INPUT")),
        ["goal_status", {"id":"$CONTROL"}],
        ["goal_execute", {"id":"$CONTROL"}],
        ["goal_execute", {"id":"$CONTROL"}],
        ["until_goal_held", {}],
        ["goal_inspect", {"selector":"t5"}],
        control("clear"),
        control("resume"),
        ["goal_inspect", {"selector":"general"}],
        ["goal_prepare", {"selector":"general","target_binding":"$BINDING","input_ref":"$INPUT",
            "plan":{"action":"clear","expected":{"revision":"$GOAL_REVISION"}},
            "reason":"The general's own goal"}],
        ["session_goal", {"action":"pause","selector":"t5"}],
        ["goal_inspect", {"selector":"t6"}],
        ["goal_prepare", {"selector":"t6","target_binding":"$BINDING",
            "plan":{"action":"start","expected":{"revision":"r1"},"objective":"Codex work"},
            "reason":"Codex topics keep the native path"}],
        ["goal_inspect", {"selector":"t7"}]
    ]}));
    let id = human_original(&app, entry, "Set the release goal on the work topic").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    assert_eq!(replies.len(), 17, "{replies:#?}");
    let bodies: Vec<Value> = replies.iter().map(body).collect();
    for (index, reply) in replies.iter().enumerate() {
        // Only the Codex topic's prepare fails: it has no native context.
        assert_eq!(reply["success"], index != 15, "{index}: {reply}");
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
    // The general manages its own goal freely: no permission gate.
    assert_eq!(bodies[11]["harness"], "claude", "{}", bodies[11]);
    assert_eq!(bodies[11]["target"], json!(entry), "{}", bodies[11]);
    let own = &bodies[12];
    assert_eq!(own["kind"], "goal_control", "{own}");
    assert_eq!(own["control"]["phase"], "prepared", "{own}");
    assert_eq!(own["control"]["intent"]["target"], json!(entry), "{own}");
    // session_goal for another topic anchors on the same current original.
    let paused = &bodies[13];
    assert_eq!(paused["kind"], "local_session_request", "{paused}");
    assert_eq!(paused["new_admission"], true, "{paused}");
    assert_eq!(paused["request"]["parent_instruction"], parent, "{paused}");
    assert_eq!(sent(paused), "/goal pause");
    // The Codex topic keeps the native goal path.
    let codex_view = &bodies[14];
    assert_eq!(codex_view["kind"], "goal_inspection", "{codex_view}");
    assert!(codex_view.get("harness").is_none(), "{codex_view}");
    assert_ne!(codex_view["availability"], "gateway_retained");
    assert!(
        replies[15]["text"]
            .as_str()
            .unwrap()
            .contains("native context"),
        "{}",
        replies[15]
    );
    // The paused Gateway goal is read, not resumed.
    let muse_view = &bodies[16];
    assert_eq!(muse_view["harness"], "muse", "{muse_view}");
    assert_eq!(
        muse_view["snapshot"]["goal"]["goal"]["status"], "paused",
        "{muse_view}"
    );
    let retained = app.shared.store.gateway_goal(muse, HUMAN).unwrap().unwrap();
    assert_eq!(retained["status"], "paused", "{retained}");
    assert!(app.shared.store.gateway_goals_pending().unwrap().is_empty());

    // A later turn with another original cannot execute the earlier control.
    flag(&fixture.path("hold-goal"), false);
    fixture.script(json!({"when":"Something else entirely","calls":[
        ["goal_execute", {"id":clear_id}]
    ]}));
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

/// One human original in the Claude general asks for an empty topic of the
/// selected harness; the general's Claude turn calls `create` for it.
/// A goal round that waited while its goal ended is void, and the human is not
/// told to recover it. While the goal is active the notice stays.
#[cfg(unix)]
#[tokio::test]
async fn a_void_goal_round_is_retained_without_a_notice() {
    let fixture = Fixture::new(false, false).with_portable_topics();
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let claude = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(claude, HUMAN).unwrap();
    let store = &app.shared.store;
    let cfg = app.shared.config.interaction.as_ref().unwrap();
    let round = store
        .claim_native_goal_rearm(cfg, claude, "Ship the notes", None)
        .unwrap()
        .unwrap();
    assert!(!routing::retained_silently(&app.shared, &round).unwrap());
    store
        .gateway_goal_status(claude, HUMAN, "cleared", None)
        .unwrap();
    assert!(!routing::dispatch_allowed(&app.shared, &round).unwrap());
    assert!(routing::retained_silently(&app.shared, &round).unwrap());
}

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

impl Fixture {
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

/// A topic whose console cannot start is told to the Claude-served general
/// once, with its redacted last screen, and resolved once; the human gets no
/// alert of it and nothing is started in the failing topic.
#[tokio::test]
async fn claude_general_is_told_once_when_a_topic_console_cannot_start() {
    let fixture = Fixture::new(false, false);
    let entry = fixture.entry;
    let topic = SessionKey::new(entry.chat_id, Some(5));
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    app.ensure_session(topic, HUMAN).unwrap();
    let session = app.shared.store.get_session(topic).unwrap().unwrap().id;
    let consoles = fixture.path("consoles");
    std::fs::create_dir_all(consoles.join(session.to_string())).unwrap();
    std::fs::write(
        consoles.join(session.to_string()).join("last-screen.txt"),
        "it can't be resumed\n  claude --resume 0f0e0d0c-0b0a-4909-8807-060504030201\nCLAUDE_EXITED=1\n",
    )
    .unwrap();
    let store = &app.shared.store;
    let fail = || {
        store
            .settled_turn_for_test(topic, HUMAN, "failed", Some("console_unit_start_failed"))
            .unwrap()
    };
    fail();
    topic_failure_alerts::run_in(&app, HUMAN, Some(&consoles))
        .await
        .unwrap();
    assert!(
        deliveries(&app, entry).is_empty(),
        "One failed start is not an episode"
    );
    fail();
    topic_failure_alerts::run_in(&app, HUMAN, Some(&consoles))
        .await
        .unwrap();
    let opened = wait_for("the alert delivery", || {
        deliveries(&app, entry)
            .into_iter()
            .find(|d| d["phase"] == "delivered")
    })
    .await;
    assert_eq!(opened["kind"], "topic_failure_alert");
    assert!(opened["source"].as_str().unwrap().ends_with(":open"));
    let starts = fixture.starts();
    assert_eq!(starts.len(), 1, "{starts:#?}");
    assert_eq!(starts[0]["humanOriginal"], false);
    assert_eq!(starts[0]["routedHostAccess"], true);
    let text = starts[0]["text"].as_str().unwrap();
    assert!(text.starts_with("[Gateway topic alert"), "{text}");
    assert!(text.contains("console_unit_start_failed"), "{text}");
    assert!(text.contains("CLAUDE_EXITED=1"), "{text}");
    assert!(text.contains("--resume <id>"), "{text}");
    assert!(!text.contains("0f0e0d0c"), "{text}");

    // Later failures of the episode and later passes tell nothing new.
    for _ in 0..3 {
        fail();
        topic_failure_alerts::run_in(&app, HUMAN, Some(&consoles))
            .await
            .unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(deliveries(&app, entry).len(), 1);
    assert_eq!(fixture.starts().len(), 1);

    // A completed turn resolves it once.
    store
        .settled_turn_for_test(topic, HUMAN, "completed", None)
        .unwrap();
    topic_failure_alerts::run_in(&app, HUMAN, Some(&consoles))
        .await
        .unwrap();
    wait_for("the resolution delivery", || {
        (deliveries(&app, entry)
            .iter()
            .filter(|d| d["phase"] == "delivered")
            .count()
            == 2)
            .then_some(())
    })
    .await;
    for _ in 0..2 {
        topic_failure_alerts::run_in(&app, HUMAN, Some(&consoles))
            .await
            .unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let starts = fixture.starts();
    assert_eq!(starts.len(), 2, "{starts:#?}");
    let resolved = starts[1]["text"].as_str().unwrap();
    assert!(resolved.contains("completed a turn again"), "{resolved}");
    assert!(!resolved.contains("CLAUDE_EXITED"), "{resolved}");
    // The alert is only part of the general conversation's own exchange.
    for (kind, preview) in echoes(&app) {
        if preview.contains("topic_failure_alert") || preview.contains("Gateway topic alert") {
            assert!(kind.starts_with("portable_general"), "{kind}: {preview}");
        }
    }
}

/// The person is told in the failing conversation's own thread, in the
/// configured language: a topic offers `/new`, the general another topic.
#[tokio::test]
async fn a_failing_topic_and_the_general_are_told_in_the_configured_language() {
    use crate::config::HumanRequestLanguage::{En, Es};
    for (language, cause, new, other, back) in [
        (
            Es,
            "la consola de Claude no pudo arrancar",
            "/new abre una sesión nueva",
            "seguir en otro topic",
            "Esta sesión ya volvió a responder.",
        ),
        (
            En,
            "the Claude console could not start",
            "/new opens a fresh session",
            "go on in another topic",
            "This session is answering again.",
        ),
    ] {
        let mut fixture = Fixture::new(false, false);
        fixture.config.telegram.human_request_language = language;
        let entry = fixture.entry;
        let topic = SessionKey::new(entry.chat_id, Some(5));
        let app = App::bootstrap(fixture.config.clone()).await.unwrap();
        let store = &app.shared.store;
        let told = |key: SessionKey| -> Vec<String> {
            let inventory = store.topic_publication_inventory(HUMAN).unwrap();
            let items = inventory["items"].as_array().unwrap().iter();
            items
                .filter(|item| item["kind"] == "turn_failure_notice")
                .filter(|item| item["topic"] == key.thread_id)
                .map(|item| item["preview"].as_str().unwrap().to_owned())
                .collect()
        };
        for key in [topic, entry] {
            app.ensure_session(key, HUMAN).unwrap();
            for _ in 0..3 {
                store
                    .settled_turn_for_test(key, HUMAN, "failed", Some("console_unit_start_failed"))
                    .unwrap();
            }
        }
        alert_loop::tell_failing_topics(&app, HUMAN, None);
        for (key, offered, absent) in [(topic, new, other), (entry, other, new)] {
            let notices = told(key);
            assert_eq!(notices.len(), 1, "{notices:?}");
            assert!(notices[0].contains(cause), "{notices:?}");
            assert!(notices[0].contains(offered), "{notices:?}");
            assert!(!notices[0].contains(absent), "{notices:?}");
        }
        // Sent, as far as the journal goes: this fixture has no Telegram.
        for key in [topic, entry] {
            wait_for("the notice", || {
                let sent = store.topic_publication_claim(key, HUMAN).unwrap()?;
                store.topic_publication_finish(sent.id).unwrap();
                Some(())
            })
            .await;
            store
                .settled_turn_for_test(key, HUMAN, "completed", None)
                .unwrap();
        }
        alert_loop::tell_failing_topics(&app, HUMAN, None);
        for key in [topic, entry] {
            assert_eq!(told(key)[0], back);
        }
        assert!(fixture.starts().is_empty(), "Nothing is started");
    }
}

#[tokio::test]
async fn claude_general_header_names_the_serving_harness_not_codex_fallback_fields() {
    let fixture = Fixture::new(false, false);
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let interaction = fixture.config.interaction.clone().unwrap();
    let view = execution_status::workspace(&app, HUMAN, &interaction)
        .await
        .unwrap();
    let runtime = &view["entry_runtime"];
    // The entry session keeps its Codex fallback model and effort, but the
    // header shows the harness that answers: Claude, without Codex quota.
    assert_eq!(runtime["harness"], "claude", "{view}");
    assert!(runtime.get("quota_source").is_none(), "{view}");
    assert_ne!(
        runtime["model"],
        json!(app.shared.config.codex.default_model)
    );
}

/// A Claude topic with the engine flag engaged, and a retained return for it.
async fn flagged_claude_topic(fixture: &mut Fixture, text: &str) -> (App, SessionKey) {
    fixture.config.engine_flag = Some(crate::engine_flag::EngineFlagConfig {
        store: fixture.state.join("flag.sqlite"),
        topics: vec!["*".into()],
        cross_engine: true,
        doors: Default::default(),
        old_engine_off: false,
        new_topic_door: None,
        global_stop: None,
        goes_on: Default::default(),
    });
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    let work = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(work, HUMAN).unwrap();
    app.shared
        .store
        .engine_flag_return_retain(work, HUMAN, "ret:claude", text)
        .unwrap();
    (app, work)
}

fn flag_return_phase(fixture: &Fixture) -> String {
    rusqlite::Connection::open(fixture._root.path().join("general.sqlite"))
        .unwrap()
        .query_row(
            "SELECT phase FROM engine_flag_returns WHERE dedup='ret:claude'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

/// Cross-check r2 (b): a retained return to a Claude topic goes through the
/// topic's attributed route, once, under its return id.
#[cfg(unix)]
#[tokio::test]
async fn a_retained_return_reaches_a_claude_topic_once_through_its_attributed_route() {
    let mut fixture = Fixture::new(false, false).with_portable_topics();
    let (app, _) = flagged_claude_topic(&mut fixture, "Disk almost full on the build host").await;
    let carrying = |fixture: &Fixture| {
        fixture
            .starts()
            .into_iter()
            .filter(|s| {
                s["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("Disk almost full"))
            })
            .collect::<Vec<_>>()
    };
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    let start = wait_for("the return's turn on the Claude topic", || {
        carrying(&fixture).into_iter().next()
    })
    .await;
    assert_eq!(start["humanOriginal"], false, "{start}");
    assert!(
        start["text"].as_str().unwrap().contains("flag-return")
            || start["text"].as_str().unwrap().contains("ret:claude"),
        "{start}"
    );
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(carrying(&fixture).len(), 1);
    assert_eq!(flag_return_phase(&fixture), "routed");
}

/// Cross-check r2 (b): a return the topic's route refuses for good keeps its
/// cause and waits; it is tried again only once the route differs.
#[cfg(unix)]
#[tokio::test]
async fn a_return_its_topics_route_refuses_keeps_its_cause_and_waits_for_a_route_change() {
    let mut fixture = Fixture::new(false, false).with_portable_topics();
    let (app, work) = flagged_claude_topic(&mut fixture, &"x".repeat(9000)).await;
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    assert_eq!(flag_return_phase(&fixture), "refused");
    let refused = app.shared.store.engine_flag_returns_refused().unwrap();
    assert_eq!(refused.len(), 1, "{refused:?}");
    let (dedup, key, route, cause) = &refused[0];
    assert_eq!((dedup.as_str(), *key), ("ret:claude", work));
    assert!(cause.contains("8192"), "{cause}");
    assert!(fixture.starts().is_empty());
    // Refused under another route (as after a configuration change): tried
    // once more, refused again under the current route, then it waits.
    let db = rusqlite::Connection::open(fixture._root.path().join("general.sqlite")).unwrap();
    db.execute(
        "UPDATE engine_flag_return_refusals SET route='codex', at='earlier'",
        [],
    )
    .unwrap();
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    let (route_now, at): (String, String) = db
        .query_row(
            "SELECT route, at FROM engine_flag_return_refusals",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(&route_now, route);
    assert_ne!(at, "earlier");
    assert_eq!(flag_return_phase(&fixture), "refused");
    assert!(fixture.starts().is_empty());
}

/// Cross-check r3: the refusal's phase and its cause are one write. A
/// failed cause write leaves the return retained (never refused without a
/// cause, which no retry would select); the next pass refuses it properly.
#[cfg(unix)]
#[tokio::test]
async fn a_refusal_whose_cause_write_fails_leaves_the_return_retained_and_retried() {
    let mut fixture = Fixture::new(false, false).with_portable_topics();
    let (app, work) = flagged_claude_topic(&mut fixture, &"x".repeat(9000)).await;
    let db = rusqlite::Connection::open(fixture._root.path().join("general.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_cause BEFORE INSERT ON engine_flag_return_refusals
         BEGIN SELECT RAISE(ABORT, 'injected cause write failure'); END;",
    )
    .unwrap();
    for _ in 0..2 {
        telegram_ingress::deliver_flag_returns(&app).await;
        assert_eq!(flag_return_phase(&fixture), "retained");
        assert!(
            app.shared
                .store
                .engine_flag_returns_refused()
                .unwrap()
                .is_empty()
        );
    }
    db.execute_batch("DROP TRIGGER fail_cause").unwrap();
    telegram_ingress::deliver_flag_returns(&app).await;
    assert_eq!(flag_return_phase(&fixture), "refused");
    let refused = app.shared.store.engine_flag_returns_refused().unwrap();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!((refused[0].0.as_str(), refused[0].1), ("ret:claude", work));
    assert!(refused[0].3.contains("8192"), "{refused:?}");
    assert!(fixture.starts().is_empty());
    // A row an earlier build left refused without its cause is still found
    // by the retry selection, and refused again with its cause.
    db.execute_batch("DELETE FROM engine_flag_return_refusals")
        .unwrap();
    telegram_ingress::deliver_flag_returns(&app).await;
    assert_eq!(flag_return_phase(&fixture), "refused");
    let refused = app.shared.store.engine_flag_returns_refused().unwrap();
    assert!(refused[0].3.contains("8192"), "{refused:?}");
}

/// A conversation of the new engine asks with no message of the human. Every
/// request it makes ends: a refusal says why and what to do, one that waits
/// says so once, one a Stop cut is over; a topic on a portable route answers.
#[cfg(unix)]
#[tokio::test]
async fn a_request_of_the_new_engine_with_no_human_message_never_waits_in_silence() {
    use super::session_requests::{Patience, answer_new_engine_within, of_new_engine};
    use daimon_engine_flag::{Engine, FlagStore, Request};
    let mut fixture = Fixture::new(false, false).with_portable_topics();
    let (app, work) = flagged_claude_topic(&mut fixture, "an ordinary return").await;
    let mut ledger = FlagStore::open(&fixture.state.join("flag.sqlite")).unwrap();
    let asker = crate::engine_flag::key(SessionKey::new(HUMAN, Some(77)));
    ledger.assign(&asker, Engine::New, 1).unwrap();
    let request = |consultation: &str, to: &str, text: &str| Request {
        requester: asker.clone(),
        consultation: consultation.into(),
        body: json!({"selector": to, "text": text, "parent": null, "private": true}),
        reason: None,
    };
    let state = |ledger: &FlagStore, consultation: &str, state: &str| {
        let held = ledger
            .requests(Some(state), Some((&asker, consultation)))
            .unwrap();
        held.into_iter().next()
    };

    // Refused at once, with the names there are.
    for (consultation, to, says) in [
        ("c-none", "Nobody", "(t5)"),
        ("c-shaped", "t9999", "Nothing was sent"),
    ] {
        ledger.request(&request(consultation, to, "?"), 1).unwrap();
        of_new_engine(&app).await;
        let why = state(&ledger, consultation, "refused")
            .unwrap()
            .reason
            .unwrap();
        assert!(why.contains(says), "{why}");
    }

    // Answered, on the portable route: asked by a topic, and by the
    // integrating one once the new engine serves it.
    std::fs::write(fixture.path("declare"), b"").unwrap();
    let entry = crate::engine_flag::key(fixture.entry);
    ledger.assign(&entry, Engine::New, 1).unwrap();
    for (consultation, from) in [("c-1", &asker), ("c-entry", &entry)] {
        let question = format!("What did {consultation} miss?");
        let asked = Request {
            requester: from.clone(),
            ..request(consultation, "work", &question)
        };
        ledger.request(&asked, 1).unwrap();
        of_new_engine(&app).await;
        let [held] = &ledger.requests(None, Some((from, consultation))).unwrap()[..] else {
            panic!("no request {consultation}")
        };
        assert_eq!(held.reason, None);
        let answer = wait_for("the answer", || {
            let mut events = ledger.obligation_events(from).unwrap();
            events.retain(|e| e.obligation.author["consultation"] == consultation);
            events.pop()
        })
        .await;
        assert_eq!(answer.kind, daimon_engine_flag::EventKind::Completed);
        let starts = fixture.starts();
        let start = starts
            .iter()
            .find(|s| s["text"].as_str().unwrap().contains(&question))
            .unwrap();
        assert_eq!(start["humanOriginal"], false, "{start}");
        let text = start["text"].as_str().unwrap();
        assert!(
            text.contains("asked_by") && text.contains(from.as_str()),
            "{start}"
        );
    }

    // One nobody starts.
    let store = &app.shared.store;
    let human = app.shared.config.interaction.as_ref().unwrap().human_id;
    let profile = store
        .interaction_profile(app.shared.config.interaction.as_ref().unwrap())
        .unwrap();
    let caller = SessionKey::new(HUMAN, Some(77));
    let parent = store
        .new_engine_parent(
            caller,
            None,
            human,
            None,
            1,
            Some(&app.shared.session_defaults),
        )
        .unwrap()
        .unwrap();
    let (call, helper, _) = store
        .session_request_admission(
            caller,
            human,
            crate::engine_flag::NEW_ENGINE,
            "c-2",
            &parent,
            "c-2",
            work,
            "Kept.",
            &Default::default(),
            None,
            Some(&profile),
            Some(false),
            None,
            false,
            None,
            false,
            Some(&[]),
        )
        .unwrap();
    ledger
        .register_obligation(
            &call.obligation(helper.target, &helper.id),
            crate::engine_flag::now(),
        )
        .unwrap();
    let events = |ledger: &FlagStore| -> Vec<(daimon_engine_flag::EventKind, String)> {
        let events = ledger.obligation_events(&asker).unwrap();
        events
            .into_iter()
            .filter(|e| e.obligation.id == call.id)
            .map(|e| (e.kind, e.body["text"].as_str().unwrap().to_owned()))
            .collect()
    };
    let hour = std::time::Duration::from_secs(3600);
    let patient = Patience {
        look: hour,
        ended: hour,
        queued: hour,
    };
    answer_new_engine_within(&app, patient).unwrap();
    assert!(events(&ledger).is_empty());
    let none = std::time::Duration::ZERO;
    let now = Patience {
        look: none,
        ended: none,
        queued: none,
    };
    for _ in 0..3 {
        answer_new_engine_within(&app, now).unwrap();
    }
    let told = events(&ledger);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, daimon_engine_flag::EventKind::Progress);
    // A Stop of this engine's topics: over, and told once.
    store
        .save_bot_state(&format!("stop_admission_epoch:{human}"), "later")
        .unwrap();
    app.shared.engine_flag.reconcile_withdrawals(store).unwrap();
    for _ in 0..3 {
        answer_new_engine_within(&app, now).unwrap();
    }
    let told = events(&ledger);
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(told[1].0, daimon_engine_flag::EventKind::FinalUnconfirmed);
    assert!(told[1].1.contains("nothing ran"), "{told:?}");
}

/// A Claude topic ("Front Desk", topic 5) that a conversation of the new
/// engine (topic 77) asks with no message of the human.
#[cfg(unix)]
struct Asked {
    fixture: Fixture,
    app: App,
    work: SessionKey,
    asker: SessionKey,
    ledger: daimon_engine_flag::FlagStore,
}

#[cfg(unix)]
impl Asked {
    async fn new() -> Self {
        let mut fixture = Fixture::new(false, false).with_portable_topics();
        let (app, work) = flagged_claude_topic(&mut fixture, "an ordinary return").await;
        let asker = SessionKey::new(HUMAN, Some(77));
        let path = fixture.state.join("flag.sqlite");
        let mut ledger = daimon_engine_flag::FlagStore::open(&path).unwrap();
        let key = crate::engine_flag::key(asker);
        ledger
            .assign(&key, daimon_engine_flag::Engine::New, 1)
            .unwrap();
        let store = &app.shared.store;
        store.set_session_title(work, Some("Front Desk")).unwrap();
        app.ensure_session(SessionKey::new(HUMAN, Some(6)), HUMAN)
            .unwrap();
        std::fs::write(fixture.path("declare"), b"").unwrap();
        Self {
            fixture,
            app,
            work,
            asker,
            ledger,
        }
    }

    /// The other topic's title.
    fn other_is(&self, title: &str) {
        let other = SessionKey::new(HUMAN, Some(6));
        let store = &self.app.shared.store;
        store.set_session_title(other, Some(title)).unwrap();
    }

    async fn asks(&mut self, consultation: &str) {
        let request = daimon_engine_flag::Request {
            requester: crate::engine_flag::key(self.asker),
            consultation: consultation.into(),
            body: json!({"selector": "Front Desk", "text": format!("What of {consultation}?"),
                "parent": null, "private": true}),
            reason: None,
        };
        self.ledger.request(&request, 1).unwrap();
        super::session_requests::of_new_engine(&self.app).await;
    }

    /// The ledger refuses the writes `on` names, or takes all again.
    fn fault(&self, on: Option<&str>) {
        let db = rusqlite::Connection::open(self.fixture.state.join("flag.sqlite")).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        db.execute_batch("DROP TRIGGER IF EXISTS fault").unwrap();
        if let Some(on) = on {
            db.execute_batch(&format!(
                "CREATE TRIGGER fault BEFORE INSERT ON {on} BEGIN SELECT RAISE(ABORT, 'held'); END"
            ))
            .unwrap();
        }
    }

    fn request_in(&self, state: &str, consultation: &str) -> Option<daimon_engine_flag::Request> {
        let key = crate::engine_flag::key(self.asker);
        let held = self
            .ledger
            .requests(Some(state), Some((&key, consultation)))
            .unwrap();
        held.into_iter().next()
    }

    fn admitted(&self, consultation: &str) -> (String, String) {
        let store = &self.app.shared.store;
        let (call, helper) = store
            .new_engine_admitted(self.asker, consultation)
            .unwrap()
            .unwrap();
        (call.id, helper.id)
    }

    /// The events of a consultation in the ledger: kind and text.
    fn events(&self, consultation: &str) -> Vec<(daimon_engine_flag::EventKind, String)> {
        let key = crate::engine_flag::key(self.asker);
        let mut events = self.ledger.obligation_events(&key).unwrap();
        events.retain(|e| e.obligation.author["consultation"] == consultation);
        events
            .into_iter()
            .map(|e| (e.kind, e.body["text"].as_str().unwrap().to_owned()))
            .collect()
    }

    fn kinds(&self, consultation: &str) -> Vec<daimon_engine_flag::EventKind> {
        let events = self.events(consultation);
        events.into_iter().map(|(kind, _)| kind).collect()
    }

    /// The starts of the topic's worker that carry the question.
    fn runs(&self, consultation: &str) -> usize {
        let question = format!("What of {consultation}?");
        let starts = self.fixture.starts();
        let asked = |s: &&Value| s["text"].as_str().unwrap_or("").contains(&question);
        starts.iter().filter(asked).count()
    }

    /// Several looks of the recovery, `patience` for every wait.
    fn looks(&self, patience: std::time::Duration) {
        for _ in 0..3 {
            let patience = super::session_requests::Patience {
                look: patience,
                ended: patience,
                queued: patience,
            };
            super::session_requests::answer_new_engine_within(&self.app, patience).unwrap();
        }
    }

    async fn standing(&self, consultation: &str, ready: fn(&NewEngineStanding) -> bool) {
        let (id, _) = self.admitted(consultation);
        let store = &self.app.shared.store;
        wait_for("the request's state", || {
            let standing = store.new_engine_standing(&id, false).unwrap().unwrap();
            ready(&standing).then_some(())
        })
        .await;
    }
}

#[cfg(unix)]
use crate::store::NewEngineStanding;

/// Whoever commissions something to a conversation that stays with the old
/// engine, which is off, reads once that nobody answers there and where to
/// send it. It never runs, and it is theirs to withdraw.
#[cfg(unix)]
#[tokio::test]
async fn who_asks_a_conversation_that_stays_reads_where_to_send_it() {
    let mut x = Asked::new().await;
    let database = x.fixture._root.path().join("general.sqlite");
    for (consultation, goes_on, says) in [
        ("c-in", true, "It goes on in topic 6: send it there."),
        (
            "c-nowhere",
            false,
            "Nobody answers for it in another one now.",
        ),
    ] {
        x.app.shared.shutdown.cancel();
        rusqlite::Connection::open(&database)
            .unwrap()
            .execute("DELETE FROM app_instance_lock", [])
            .unwrap();
        let flag = x.fixture.config.engine_flag.as_mut().unwrap();
        flag.old_engine_off = true;
        flag.goes_on = (goes_on.then(|| (format!("{HUMAN}:5"), format!("{HUMAN}:6"))))
            .into_iter()
            .collect();
        x.ledger.say_stays(&[format!("{HUMAN}:5")]).unwrap();
        // The new engine has the one it goes on in.
        let on = daimon_engine_flag::ConversationKey::topic(HUMAN, 6);
        x.ledger
            .assign(&on, daimon_engine_flag::Engine::New, 1)
            .unwrap();
        x.app = App::bootstrap(x.fixture.config.clone()).await.unwrap();
        x.asks(consultation).await;
        x.looks(std::time::Duration::from_secs(3600));
        assert!(x.events(consultation).is_empty());
        x.looks(std::time::Duration::ZERO);
        let told = x.events(consultation);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].0, daimon_engine_flag::EventKind::Progress);
        for part in ["is blocked", "Nobody answers in that topic", says] {
            assert!(told[0].1.contains(part), "{part}: {told:?}");
        }
        assert_eq!(x.runs(consultation), 0);
    }
}

/// Review of #1882, blocker 3: a request admitted here that the ledger did
/// not take is bound to its target, whatever its selector names later; and
/// one refused meanwhile never runs, through no recovery and no restart.
#[cfg(unix)]
#[tokio::test]
async fn a_request_of_the_new_engine_is_refused_or_run_never_both() {
    use super::session_requests::{of_new_engine, of_new_engine_within};
    let mut x = Asked::new().await;

    x.fault(Some("obligations"));
    x.asks("c-bound").await;
    let (_, helper) = x.admitted("c-bound");
    // Two topics have the name now: neither a pick nor a refusal.
    x.other_is("Front Desk");
    for _ in 0..2 {
        of_new_engine(&x.app).await;
        let _ = x
            .app
            .shared
            .engine_flag
            .reconcile_withdrawals(&x.app.shared.store);
    }
    assert!(x.request_in("pending", "c-bound").is_some());
    let _ = routing::dispatch(&x.app, &helper, HUMAN).await;
    assert_eq!(
        x.runs("c-bound"),
        0,
        "nothing runs before the ledger has it"
    );
    x.fault(None);
    of_new_engine(&x.app).await;
    assert!(x.request_in("taken", "c-bound").is_some());
    wait_for("the answer", || {
        (!x.events("c-bound").is_empty()).then_some(())
    })
    .await;
    x.looks(std::time::Duration::ZERO);
    assert_eq!(
        x.kinds("c-bound"),
        [daimon_engine_flag::EventKind::Completed]
    );
    assert_eq!(x.runs("c-bound"), 1);

    // Refused once the patience with the ledger ends.
    x.other_is("Elsewhere");
    x.fault(Some("obligations"));
    x.asks("c-refused").await;
    let (id, helper) = x.admitted("c-refused");
    of_new_engine_within(&x.app, std::time::Duration::ZERO).await;
    let why = x
        .request_in("refused", "c-refused")
        .unwrap()
        .reason
        .unwrap();
    assert!(why.contains("did not run and will not"), "{why}");
    x.fault(None);
    let database = x.fixture._root.path().join("general.sqlite");
    for restarted in [false, true] {
        if restarted {
            // The process that held the store is gone.
            x.app.shared.shutdown.cancel();
            rusqlite::Connection::open(&database)
                .unwrap()
                .execute("DELETE FROM app_instance_lock", [])
                .unwrap();
            x.app = App::bootstrap(x.fixture.config.clone()).await.unwrap();
        }
        let app = &x.app;
        of_new_engine(app).await;
        let flag = &app.shared.engine_flag;
        flag.reconcile_withdrawals(&app.shared.store).unwrap();
        assert_eq!(flag.obligation(&id).unwrap().unwrap().state, "withdrawn");
        // The recovery of a queue stalled in an idle topic, and its dispatch.
        rusqlite::Connection::open(&database)
            .unwrap()
            .execute(
                "UPDATE interaction_sources SET created_at='2026-01-01T00:00:00Z'
                 WHERE id=(SELECT input_id FROM interaction_instructions WHERE id=?1)",
                [&helper],
            )
            .unwrap();
        routing::recover_stalled_queue(app).await;
        let _ = routing::dispatch(app, &helper, HUMAN).await;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        x.looks(std::time::Duration::ZERO);
        assert_eq!(x.runs("c-refused"), 0);
        assert!(x.request_in("refused", "c-refused").is_some());
        assert!(x.events("c-refused").is_empty());
    }

    // What the earlier version could leave: refused, and an open obligation.
    x.fault(Some("obligations"));
    x.asks("c-older").await;
    let (id, helper) = x.admitted("c-older");
    of_new_engine_within(&x.app, std::time::Duration::ZERO).await;
    assert!(x.request_in("refused", "c-older").is_some());
    x.fault(None);
    let author = json!({"kind": "session_request", "consultation": "c-older"});
    rusqlite::Connection::open(x.fixture.state.join("flag.sqlite"))
        .unwrap()
        .execute(
            "INSERT INTO obligations(id, requester, executor, instruction, author, state, created_at, epoch)
             VALUES(?1, ?2, ?3, ?4, ?5, 'open', 2, '')",
            [
                id.as_str(),
                crate::engine_flag::key(x.asker).as_str(),
                crate::engine_flag::key(x.work).as_str(),
                helper.as_str(),
                author.to_string().as_str(),
            ],
        )
        .unwrap();
    let _ = routing::dispatch(&x.app, &helper, HUMAN).await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(x.runs("c-older"), 0);
}

/// Review of #1882, blockers 1 and 2: the target's tools name no human for a
/// request nobody's message is behind; an answer the ledger did not take is
/// never denied, and one that follows a notice still returns, once, and says
/// that it corrects it; a refusal of the provider's quota is told.
#[cfg(unix)]
#[tokio::test]
async fn an_answer_to_the_new_engine_is_never_lost_behind_a_notice() {
    use daimon_engine_flag::EventKind::{Completed, FinalUnconfirmed, Progress};
    const FINALS: &str = "obligation_events WHEN NEW.kind='completed'";
    let hour = std::time::Duration::from_secs(3600);
    let none = std::time::Duration::ZERO;
    let mut x = Asked::new().await;

    // What the target reads of the author: its first message has the one
    // record, and its tools say no other.
    x.fixture.script(json!({"when": "What of c-own?", "calls": [
        ["inputs", {}], ["coordination_inputs", {}]
    ]}));
    x.asks("c-own").await;
    wait_for("the answer", || {
        (!x.events("c-own").is_empty()).then_some(())
    })
    .await;
    let replies = x.fixture.replies();
    for operation in ["inputs", "coordination_inputs"] {
        let [reply] = reply_named(&replies, operation)[..] else {
            panic!("no {operation}: {replies:?}")
        };
        // A portable topic coordinates nothing under such a request: its
        // controller refuses the turn, and says nothing of an author.
        assert_eq!(reply["success"], false, "{reply}");
        assert!(!reply.to_string().contains("authorized_human"), "{reply}");
    }
    let (_, helper) = x.admitted("c-own");
    let store = &x.app.shared.store;
    let author = store.interaction_author(&helper, HUMAN).unwrap().unwrap();
    let starts = x.fixture.starts();
    let start = starts
        .iter()
        .find(|s| s["text"].as_str().unwrap_or("").contains("What of c-own?"))
        .unwrap();
    let text = start["text"].as_str().unwrap();
    assert!(text.contains(&author.to_string()), "one record: {text}");
    assert_eq!(author["asked_by"]["conversation"], format!("{HUMAN}:77"));
    assert_eq!(author["on_behalf_of"], Value::Null);
    assert!(!start.to_string().contains("authorized_human"), "{start}");

    // The ledger refuses the answer past every grace: it is kept, and said so.
    x.fault(Some(FINALS));
    x.asks("c-kept").await;
    x.standing("c-kept", |s| !s.results.is_empty()).await;
    x.looks(none);
    assert_eq!(x.kinds("c-kept"), [Progress]);
    x.fault(None);
    x.looks(hour);
    let told = x.events("c-kept");
    assert_eq!(x.kinds("c-kept"), [Progress, Completed]);
    assert!(!told[1].1.contains("corrects"), "{told:?}");
    assert_eq!(x.runs("c-kept"), 1);

    // A notice first; then the answer, which the ledger does not take.
    std::fs::write(x.fixture.path("hang"), b"").unwrap();
    x.asks("c-noticed").await;
    wait_for("the turn", || (x.runs("c-noticed") == 1).then_some(())).await;
    let (id, helper) = x.admitted("c-noticed");
    let event = format!("{id}:gateway:ended:{helper}");
    let flag = &x.app.shared.engine_flag;
    flag.emit_notice(&id, &event, FinalUnconfirmed, "None.")
        .unwrap();
    x.fault(Some(FINALS));
    std::fs::remove_file(x.fixture.path("hang")).unwrap();
    x.standing("c-noticed", |s| !s.results.is_empty()).await;
    x.looks(none);
    assert_eq!(x.kinds("c-noticed"), [FinalUnconfirmed]);
    x.fault(None);
    x.looks(none);
    let told = x.events("c-noticed");
    assert_eq!(x.kinds("c-noticed"), [FinalUnconfirmed, Completed]);
    assert!(
        told[1].1.contains("corrects the earlier notice"),
        "{told:?}"
    );
    assert_eq!(x.runs("c-noticed"), 1);

    // The provider's quota refuses the turn: over, told at once, once.
    std::fs::write(x.fixture.path("quota"), b"").unwrap();
    x.asks("c-quota").await;
    x.standing("c-quota", |s| {
        matches!(s.state, crate::store::NewEngineState::Decided(_))
    })
    .await;
    x.looks(hour);
    let told = x.events("c-quota");
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, FinalUnconfirmed);
    assert!(told[0].1.contains("Provider quota reached"), "{told:?}");
    assert_eq!(x.runs("c-quota"), 1);
}

/// Rewrite entry (#1582) on #1576's portable route: a consultation to a
/// Claude topic is refused with one ledger event and closed, never routed
/// (its answer has no obligation -> instruction -> turn link on that route).
#[cfg(unix)]
#[tokio::test]
async fn a_consultation_to_a_claude_topic_is_refused_and_closed_never_routed() {
    let mut fixture = Fixture::new(false, false).with_portable_topics();
    let (app, work) = flagged_claude_topic(&mut fixture, "an ordinary return").await;
    app.shared
        .engine_flag
        .register_obligation(&crate::engine_flag::obligation(
            "p1",
            SessionKey::new(HUMAN, Some(77)),
            work,
            "instr-p1",
            "epoch",
        ))
        .unwrap();
    app.shared
        .store
        .engine_flag_return_retain(work, HUMAN, "obligation:p1", "What changed?")
        .unwrap();
    for _ in 0..3 {
        telegram_ingress::deliver_flag_returns(&app).await;
    }
    let db = rusqlite::Connection::open(fixture._root.path().join("general.sqlite")).unwrap();
    let phase: String = db
        .query_row(
            "SELECT phase FROM engine_flag_returns WHERE dedup='obligation:p1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(phase, "answered");
    let flag = rusqlite::Connection::open(fixture.state.join("flag.sqlite")).unwrap();
    let bodies: Vec<String> = flag
        .prepare("SELECT body FROM obligation_events WHERE obligation='p1'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(bodies[0].contains("portable route"), "{bodies:?}");
    // Never routed: no start carries it; the ordinary return still goes.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        fixture
            .starts()
            .iter()
            .all(|s| !s["text"].as_str().unwrap_or("").contains("What changed?"))
    );
    assert_eq!(flag_return_phase(&fixture), "routed");
}

// --- A topic made with its first message, on a host whose new topics run on Claude ---

/// `rotated`: the account of the resident worker is another one by then.
async fn first_message_of_a_new_topic(rotated: bool) {
    let mut fixture = Fixture::new(false, false).with_creation_harnesses();
    let worker = fixture.state.parent().unwrap().join("worker.py");
    let code = std::fs::read_to_string(&worker).unwrap();
    let scope = r#"sessionScope="a"*64"#;
    assert!(code.contains(scope));
    let code = code.replace(
        scope,
        r#"sessionScope=("b" if os.path.exists(os.path.join(state, "rotated")) else "a")*64"#,
    );
    std::fs::write(&worker, code).unwrap();
    let cfg = fixture.config.interaction.as_mut().unwrap();
    cfg.new_topic_harness = Some(crate::execution::Harness::Claude);
    cfg.validate().unwrap();
    let app = App::bootstrap(fixture.config.clone()).await.unwrap();
    if rotated {
        flag(&fixture.path("rotated"), true);
    }
    // With no `empty_profile`, the topic is made with the message itself.
    fixture.script(json!([
        ["inputs", {}],
        ["create", {"input_ref":"$INPUT","name":"Side",
            "reason":"The paired human asked for a topic of its own.",
            "context_selectors":[]}]
    ]));
    let id = human_original(&app, fixture.entry, "Go on with this in Side").await;
    reply(&app, &id).await;
    let replies = fixture.replies();
    let made = body(reply_named(&replies, "create")[0]);
    assert_eq!(made["kind"], "created_destination", "{replies:#?}");
    let instruction = made["instruction"].as_str().unwrap();
    let read = || {
        let store = &app.shared.store;
        store.interaction_instruction(instruction, HUMAN)
    };
    for _ in 0..100 {
        if read().unwrap().unwrap().phase == crate::interaction::TransportPhase::Accepted {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let first = read().unwrap().unwrap();
    assert_eq!(first.phase, crate::interaction::TransportPhase::Accepted);
    assert_eq!(
        first.target_execution.map(|e| e.harness),
        Some(crate::execution::Harness::Claude)
    );
    assert_eq!(fixture.starts().len(), 2, "one turn there, once");
}

#[cfg(unix)]
#[tokio::test]
async fn a_topic_made_on_claude_gets_the_message_it_was_made_with() {
    Box::pin(first_message_of_a_new_topic(false)).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_topic_made_on_claude_gets_its_first_message_after_a_rotation() {
    Box::pin(first_message_of_a_new_topic(true)).await;
}
