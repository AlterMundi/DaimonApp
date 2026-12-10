//! A paired human's photo sent while a Claude topic turn runs reaches that
//! turn as a steer with a file reference, the same as text: no fresh turn,
//! the human-waiting guard sees it as steering, and the accepted reaction is
//! recorded once the turn took it. Fixture Telegram API and Claude worker, a
//! disposable database, no provider.
use super::tests::cold_interaction_config;
use super::*;
use serde_json::{Value, json};
use sha2::Digest;

const HUMAN: i64 = 100;
const PHOTO: &str = "synthetic-photo-bytes";

const TRANSPORT: &str = r#"
import json, sys
input = json.load(sys.stdin)
source = input["source"]
print(json.dumps(dict(schema="dm.runtime.status/v1", integrity="ok", manifest_hash="a"*64,
                 being_ref=source["being_ref"], local_origin=dict(
                     incarnation_id="incarnation:test", embodiment_id=source["embodiment_id"]))))
"#;

/// Holds the first turn open with steering, takes one correction, checks the
/// file it references, and waits for the test at each stage.
const WORKER: &str = r#"
import json, os, sys, time
log = sys.argv[1]
def record(frame):
    with open(log, "a") as f:
        f.write(json.dumps(frame) + "\n")
def wait(name):
    limit = time.monotonic() + 20
    while not os.path.exists(log + "." + name):
        if time.monotonic() > limit:
            raise TimeoutError(name)
        time.sleep(0.02)
first = json.loads(sys.stdin.readline())
record(first)
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
native = first["resume"]["sessionId"] if first.get("resume") else first["freshNativeSessionId"]
extra = {"workspace": first["workspace"]} if "workspace" in first else {}
print(json.dumps(dict(ids, type="prepare_submission", nativeSessionId=native, sessionScope="a"*64,
                      steering=True, inputAcceptance=True, **extra)), flush=True)
ack = json.loads(sys.stdin.readline())
assert ack["committed"] is True and ack.get("steering") is True
if ack.get("observeAcceptance"):
    print(json.dumps(dict(ids, type="input_accepted", nativeSessionId=native)), flush=True)
if "Hold" not in first["text"]:
    print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                          steerSubmitted=[], text="Fresh turn"))), flush=True)
    sys.exit(0)
print(json.dumps(dict(ids, type="steer_ready")), flush=True)
steer = json.loads(sys.stdin.readline())
assert steer["type"] == "steer"
marker = "[Retained original file attachments]\n"
references = json.loads(steer["text"].split(marker, 1)[1].split("\n", 1)[0])
with open(references[0]["local_path"], "rb") as f:
    steer["referenced"] = f.read().decode()
record(steer)
wait("steered")
print(json.dumps(dict(ids, type="steer_accepted", ids=[steer["id"]])), flush=True)
wait("release")
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                      steerSubmitted=[steer["id"]], text="Answered both"))), flush=True)
"#;

fn frames(log: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    for _ in 0..800 {
        if let Some(value) = probe() {
            return value;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

/// A fixture Telegram Bot API: getFile and the photo's bytes, and an
/// acknowledgement for anything Gateway publishes meanwhile.
fn telegram_api() -> (String, Arc<StdMutex<Vec<String>>>) {
    use std::io::{BufRead, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(StdMutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let request = line.trim().to_owned();
            let mut length = 0;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).is_err() || header == "\r\n" || header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let (kind, reply) = if request.contains("/getFile") {
                (
                    "application/json",
                    json!({"ok":true,"result":{"file_id":"photo-large","file_unique_id":"u1",
                        "file_size":PHOTO.len(),"file_path":"photos/file_1.jpg"}})
                    .to_string(),
                )
            } else if request.contains("/file/") {
                ("application/octet-stream", PHOTO.to_owned())
            } else if request.contains("/getMe") {
                (
                    "application/json",
                    json!({"ok":true,"result":{"id":123,"is_bot":true,"first_name":"Fixture",
                        "username":"fixture_bot","has_topics_enabled":true}})
                    .to_string(),
                )
            } else if request.contains("/sendMessage") {
                (
                    "application/json",
                    json!({"ok":true,"result":{"message_id":1,"date":0,
                        "chat":{"id":HUMAN,"type":"private"}}})
                    .to_string(),
                )
            } else {
                (
                    "application/json",
                    json!({"ok":true,"result":true}).to_string(),
                )
            };
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            seen.lock().unwrap().push(request);
        }
    });
    (address, requests)
}

async fn telegram(app: &App, update: Value) {
    let update: crate::telegram::Update = serde_json::from_value(update).unwrap();
    let id = update.update_id;
    assert!(app.shared.store.admit_update(&update).unwrap());
    app.shared.store.begin_update(id).unwrap();
    HUMAN_UPDATE_ID
        .scope(id, Box::pin(app.process_update(update)))
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_photo_sent_during_a_claude_topic_turn_reaches_it_as_a_steer() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("frames.jsonl");
    let transport = root.path().join("transport.py");
    let worker = root.path().join("worker.py");
    std::fs::write(&transport, TRANSPORT).unwrap();
    std::fs::write(&worker, WORKER).unwrap();
    let mut config =
        cold_interaction_config(root.path().join("topic.sqlite"), root.path().into(), HUMAN);
    let (api, requests) = telegram_api();
    config.telegram.api_base = api;
    config.telegram.enabled = true;
    config.telegram.acknowledge_human_messages = false;
    let interaction = config.interaction.as_mut().unwrap();
    interaction.targets =
        serde_json::from_value(json!([{"name":"refactor","topic_id":5,"harness":"claude"}]))
            .unwrap();
    interaction.claude_foreground = Some(
        serde_json::from_value(json!({
            "transport":{"command":["/usr/bin/python3",transport],
                "source":{"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                    "embodiment_id":"fixture-receiver"},"timeout_seconds":5},
            "worker_command":["/usr/bin/python3",worker,&log,"--topic-models-v1"],
            "interaction_direct": true
        }))
        .unwrap(),
    );
    interaction.validate().unwrap();
    let app = App::bootstrap(config).await.unwrap();
    let key = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(key, HUMAN).unwrap();
    app.shared
        .store
        .save_bot_state(
            "telegram_identity",
            &json!({"id": app.shared.bot_id}).to_string(),
        )
        .unwrap();
    let message = |id: i64, body: Value| {
        let mut message = json!({"message_id":id,"message_thread_id":5,
            "chat":{"id":HUMAN,"type":"private"},
            "from":{"id":HUMAN,"is_bot":false,"first_name":"Human"}});
        message
            .as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        message
    };

    // The human's text starts a turn that keeps running.
    telegram(
        &app,
        json!({"update_id":9101,"direct_human_text":true,
        "message":message(9101, json!({"text":"Hold: refactor the parser"}))}),
    )
    .await;
    let turn = wait_for("the running topic turn", || {
        super::routing::active_turn(&app.shared, key)
    })
    .await;

    // A photo with a caption arrives while that turn runs.
    telegram(
        &app,
        json!({"update_id":9102,"direct_human_attachment":true,
        "message":message(9102, json!({"caption":"Look at this screenshot",
            "photo":[{"file_id":"photo-large","file_unique_id":"u1","width":2,"height":2}]}))}),
    )
    .await;
    let steer = wait_for("the steered photo", || {
        frames(&log)
            .into_iter()
            .find(|frame| frame["type"] == "steer")
    })
    .await;
    let calls = requests.lock().unwrap().clone();
    assert!(
        calls.iter().any(|call| call.contains("/getFile")),
        "{calls:?}"
    );
    let text = steer["text"].as_str().unwrap();
    assert!(
        text.starts_with("From: Telegram\nLook at this screenshot\n"),
        "{text}"
    );
    assert!(text.contains("\"local_path\""), "{text}");
    // The file reference names the retained original, readable by the turn.
    assert_eq!(steer["referenced"], PHOTO);

    // Steering, not queued: the human-waiting guard does not count it.
    let waiting = app
        .shared
        .store
        .human_waiting(HUMAN, "1970-01-01T00:00:00Z", "1970-01-01T00:00:00Z", 10)
        .unwrap();
    // Besides the running turn's own root, only the photo still waits.
    let root = frames(&log)[0]["inputId"].as_str().unwrap().to_owned();
    let [photo] = waiting
        .iter()
        .filter(|original| original.target == key && original.id != root)
        .collect::<Vec<_>>()[..]
    else {
        panic!("only the photo original waits: {waiting:?}");
    };
    assert!(photo.steering, "{photo:?}");
    let photo = photo.id.clone();
    let markers = super::silence::waiting_markers(&waiting, |_| Some(root.clone()));
    assert!(
        markers
            .values()
            .all(|marker| marker.queued == 0 && marker.steering == 1),
        "{markers:?}"
    );

    // The turn takes it: the accepted reaction is recorded for the photo.
    std::fs::write(log.with_extension("jsonl.steered"), "").unwrap();
    wait_for("the accepted photo", || {
        let input = app
            .shared
            .store
            .interaction_instruction(&photo, HUMAN)
            .unwrap()?;
        (input.phase == crate::interaction::TransportPhase::Accepted).then_some(())
    })
    .await;
    let reactions = app.shared.store.claim_reaction_lifecycle().unwrap();
    assert!(
        reactions.contains(&(HUMAN, 9102, "accepted".to_owned())),
        "{reactions:?}"
    );
    std::fs::write(log.with_extension("jsonl.release"), "").unwrap();
    wait_for("the running turn to end", || {
        super::routing::active_turn(&app.shared, key)
            .is_none()
            .then_some(())
    })
    .await;

    // One turn answered both; the photo never started a fresh turn.
    let starts: Vec<_> = frames(&log)
        .into_iter()
        .filter(|frame| frame["type"] == "start")
        .collect();
    assert_eq!(starts.len(), 1, "{starts:#?}");
    let photo = app
        .shared
        .store
        .interaction_instruction(&photo, HUMAN)
        .unwrap()
        .unwrap();
    assert_eq!(photo.local_turn, Some(turn));
}

/// Holds the first turn open with steering and records the one correction it
/// takes; the test releases it.
const VOICE_WORKER: &str = r#"
import json, os, sys, time
log = sys.argv[1]
def record(frame):
    with open(log, "a") as f:
        f.write(json.dumps(frame) + "\n")
first = json.loads(sys.stdin.readline())
record(first)
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
native = first["resume"]["sessionId"] if first.get("resume") else first["freshNativeSessionId"]
extra = {"workspace": first["workspace"]} if "workspace" in first else {}
print(json.dumps(dict(ids, type="prepare_submission", nativeSessionId=native, sessionScope="a"*64,
                      steering=True, inputAcceptance=True, **extra)), flush=True)
ack = json.loads(sys.stdin.readline())
assert ack["committed"] is True and ack.get("steering") is True
if ack.get("observeAcceptance"):
    print(json.dumps(dict(ids, type="input_accepted", nativeSessionId=native)), flush=True)
if "Hold" not in first["text"]:
    print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                          steerSubmitted=[], text="Fresh turn"))), flush=True)
    sys.exit(0)
print(json.dumps(dict(ids, type="steer_ready")), flush=True)
steer = json.loads(sys.stdin.readline())
assert steer["type"] == "steer"
record(steer)
print(json.dumps(dict(ids, type="steer_accepted", ids=[steer["id"]])), flush=True)
limit = time.monotonic() + 20
while not os.path.exists(log + ".release") and time.monotonic() < limit:
    time.sleep(0.02)
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                      steerSubmitted=[steer["id"]], text="Answered both"))), flush=True)
"#;

/// A Claude topic fixture with the steering voice worker, its session, and a
/// builder for the human's Telegram messages in topic 5.
async fn voice_topic(root: &std::path::Path) -> (App, SessionKey, std::path::PathBuf) {
    let log = root.join("frames.jsonl");
    let transport = root.join("transport.py");
    let worker = root.join("worker.py");
    std::fs::write(&transport, TRANSPORT).unwrap();
    std::fs::write(&worker, VOICE_WORKER).unwrap();
    let mut config = cold_interaction_config(root.join("topic.sqlite"), root.into(), HUMAN);
    let (api, _requests) = telegram_api();
    config.telegram.api_base = api;
    config.telegram.enabled = true;
    config.telegram.acknowledge_human_messages = false;
    let interaction = config.interaction.as_mut().unwrap();
    interaction.targets =
        serde_json::from_value(json!([{"name":"stash","topic_id":5,"harness":"claude"}])).unwrap();
    interaction.claude_foreground = Some(
        serde_json::from_value(json!({
            "transport":{"command":["/usr/bin/python3",transport],
                "source":{"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                    "embodiment_id":"fixture-receiver"},"timeout_seconds":5},
            "worker_command":["/usr/bin/python3",worker,&log,"--topic-models-v1"],
            "interaction_direct": true
        }))
        .unwrap(),
    );
    interaction.validate().unwrap();
    let app = App::bootstrap(config).await.unwrap();
    let key = SessionKey::new(HUMAN, Some(5));
    app.ensure_session(key, HUMAN).unwrap();
    // A topic once served by Codex keeps that legacy native thread on its
    // session row; the voice fence reads it as is.
    app.shared
        .store
        .set_session_codex_thread(key, "retained-codex-thread")
        .unwrap();
    app.shared
        .store
        .save_bot_state(
            "telegram_identity",
            &json!({"id": app.shared.bot_id}).to_string(),
        )
        .unwrap();
    (app, key, log)
}

fn topic_message(id: i64, body: Value) -> Value {
    let mut message = json!({"message_id":id,"message_thread_id":5,
        "chat":{"id":HUMAN,"type":"private"},
        "from":{"id":HUMAN,"is_bot":false,"first_name":"Human"}});
    message
        .as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    message
}

const CLIP: &[u8] = b"OggS synthetic stash voice";

/// Commits a Telegram voice clip's transcript and admits it to the topic as
/// the voice adapter does after ASR: the original clip is retained as a
/// conversation file first and the downloaded copy retired.
async fn commit_topic_voice(
    app: &App,
    key: SessionKey,
    root: &std::path::Path,
    update_id: i64,
    spoken: &str,
) -> crate::files::FileReference {
    let update: crate::telegram::Update = serde_json::from_value(json!({
        "update_id":update_id,"direct_human_attachment":true,
        "message":topic_message(update_id, json!({"voice":{"file_id":"stash-voice","mime_type":"audio/ogg"}}))}))
    .unwrap();
    let store = &app.shared.store;
    assert!(store.admit_update(&update).unwrap());
    store.begin_update(update_id).unwrap();
    store.voice_begin(update_id, key, HUMAN, true).unwrap();
    let digest = format!("{:x}", sha2::Sha256::digest(CLIP));
    let proof = crate::voice::TranscriptSource {
        audio_sha256: digest.clone(),
        telegram_file_id: Some("stash-voice".into()),
        capture_id: None,
        capture_stop: None,
        configured_transcriber: "fixture-asr".into(),
        actual_transcriber: None,
        committed_at: "2026-12-10T00:00:00Z".into(),
        audio_millis: 1200,
        preparation_millis: 1,
        transcription_millis: 1,
        interpretation: "Machine transcription of the original human voice clip".into(),
    };
    store
        .voice_commit(update_id, HUMAN, spoken, &proof)
        .unwrap();
    let download = root.join(format!("voice-{update_id}.ogg"));
    std::fs::write(&download, CLIP).unwrap();
    let clip = crate::voice::retain_telegram_clip(
        &app.shared.config.db_path,
        &crate::models::LocalAttachment {
            path: download.clone(),
            file_name: "voice.ogg".into(),
            mime_type: Some("audio/ogg".into()),
            kind: crate::models::AttachmentKind::Voice,
            transcript: None,
        },
        update_id,
        &digest,
    )
    .unwrap();
    std::fs::set_permissions(
        &download,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600),
    )
    .unwrap();
    crate::voice::retire_transcribed_clip(&download, &digest).unwrap();
    let original = update.message.clone().unwrap();
    HUMAN_UPDATE_ID
        .scope(
            update_id,
            super::routing::admit_portable_voice(
                app,
                &original,
                update_id,
                key,
                spoken,
                proof,
                vec![clip.clone()],
            ),
        )
        .await
        .unwrap();
    clip
}

/// A paired human's Telegram voice clip in a Claude topic whose console
/// negotiated no aggressive voice mode reaches the running turn as a steer
/// once its transcript is committed, as text does: the attributed machine
/// transcription packet with the clip's update and audio digest, then the
/// reference to the retained original clip, no fresh turn. Transcription
/// itself is the existing ASR adapter's (fixtures in
/// tests/interaction_asr.py); here the committed transcript is recorded
/// through the same store seam the voice adapter uses.
#[cfg(unix)]
#[tokio::test]
async fn a_voice_clip_sent_during_a_claude_topic_turn_reaches_it_as_a_steer() {
    let root = tempfile::tempdir().unwrap();
    let (app, key, log) = voice_topic(root.path()).await;
    telegram(
        &app,
        json!({"update_id":9201,"direct_human_text":true,
        "message":topic_message(9201, json!({"text":"Hold: sketch the stash"}))}),
    )
    .await;
    let turn = wait_for("the running topic turn", || {
        super::routing::active_turn(&app.shared, key)
    })
    .await;

    // The clip arrives while that turn runs; its transcript is committed.
    let spoken = "Sumale una vista de semillas";
    let clip = commit_topic_voice(&app, key, root.path(), 9202, spoken).await;

    let steer = wait_for("the steered voice", || {
        frames(&log)
            .into_iter()
            .find(|frame| frame["type"] == "steer")
    })
    .await;
    let text = steer["text"].as_str().unwrap();
    let marker = "\n[Retained original file attachments]\n";
    let (packet, references) = text.split_once(marker).expect(text);
    assert!(
        packet.starts_with(
            "[Machine transcription of the human's clip]\nFrom: Telegram\nTelegram update: 9202\n"
        ) && packet.contains(&clip.sha256)
            && packet.ends_with(spoken),
        "{text}"
    );
    // The retained original clip itself, readable by the turn.
    let references: Vec<Value> =
        serde_json::from_str(references.split_once('\n').unwrap().0).unwrap();
    assert_eq!(references.len(), 1, "{references:?}");
    assert_eq!(references[0]["sha256"], clip.sha256.as_str());
    assert_eq!(references[0]["name"], "telegram-voice-9202.ogg");
    assert_eq!(references[0]["declared_mime"], "audio/ogg");
    assert_eq!(
        std::fs::read(references[0]["local_path"].as_str().unwrap()).unwrap(),
        CLIP
    );
    std::fs::write(log.with_extension("jsonl.release"), "").unwrap();
    wait_for("the running turn to end", || {
        super::routing::active_turn(&app.shared, key)
            .is_none()
            .then_some(())
    })
    .await;
    // One turn answered both; the clip never started a fresh turn.
    let starts: Vec<_> = frames(&log)
        .into_iter()
        .filter(|frame| frame["type"] == "start")
        .collect();
    assert_eq!(starts.len(), 1, "{starts:#?}");
    let voice = app
        .shared
        .store
        .interaction_instruction(steer["id"].as_str().unwrap(), HUMAN)
        .unwrap()
        .unwrap();
    assert_eq!(voice.local_turn, Some(turn));
}

/// A paired human's Telegram voice clip in an idle Claude topic starts its
/// own turn with the machine-transcription packet and the original clip as
/// an authorized attachment (path, name, media type), as a photo or document
/// reaches a fresh turn.
#[cfg(unix)]
#[tokio::test]
async fn a_voice_clip_in_an_idle_claude_topic_reaches_a_fresh_turn_with_its_original() {
    let root = tempfile::tempdir().unwrap();
    let (app, key, log) = voice_topic(root.path()).await;
    let spoken = "Guardalo como idea semilla";
    let clip = commit_topic_voice(&app, key, root.path(), 9301, spoken).await;
    let start = wait_for("the voice turn", || {
        frames(&log)
            .into_iter()
            .find(|frame| frame["type"] == "start")
    })
    .await;
    let text = start["text"].as_str().unwrap();
    assert!(
        text.starts_with(
            "[Machine transcription of the human's clip]\nFrom: Telegram\nTelegram update: 9301\n"
        ) && text.contains(&clip.sha256)
            && text.ends_with(spoken),
        "{text}"
    );
    let attachments = start["attachments"].as_array().expect("attachments");
    assert_eq!(attachments.len(), 1, "{attachments:?}");
    assert_eq!(attachments[0]["name"], "telegram-voice-9301.ogg");
    assert_eq!(attachments[0]["mime"], "audio/ogg");
    assert_eq!(
        std::fs::read(attachments[0]["path"].as_str().unwrap()).unwrap(),
        CLIP
    );
    assert!(start.get("nativeGoalCommand").is_none_or(|v| v != true));
    wait_for("the voice turn to end", || {
        super::routing::active_turn(&app.shared, key)
            .is_none()
            .then_some(())
    })
    .await;
}
