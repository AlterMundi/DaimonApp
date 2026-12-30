//! Voice and attachments of a Claude-served general conversation reach its
//! Claude route with the routed Claude attachments contract; a Codex general
//! keeps its existing path. See docs/general-conversation-harness.md.
use super::*;
use serde_json::{Value, json};

const TRANSPORT: &str = r#"
import json, sys
input = json.load(sys.stdin)
source = input["source"]
print(json.dumps(dict(schema="dm.runtime.status/v1", integrity="ok", manifest_hash="a"*64,
                 being_ref=source["being_ref"], local_origin=dict(
                     incarnation_id="incarnation:test", embodiment_id=source["embodiment_id"]))))
"#;

const WORKER: &str = r#"
import json, sys
log = sys.argv[1]
first = json.loads(sys.stdin.readline())
ids = {key: first[key] for key in ("schema", "inputId", "sessionId")}
with open(log, "a") as f:
    f.write(json.dumps(first) + "\n")
native = first["resume"]["sessionId"] if first.get("resume") else first["freshNativeSessionId"]
print(json.dumps(dict(ids, type="prepare_submission", nativeSessionId=native, sessionScope="a"*64,
                      **({"workspace": first["workspace"]} if "workspace" in first else {}))), flush=True)
ack = json.loads(sys.stdin.readline())
assert ack == dict(ids, type="submission_decision", committed=True)
print(json.dumps(dict(ids, type="outcome", outcome=dict(phase="completed", sessionId=native,
                      text="Received"))), flush=True)
"#;

struct Fixture {
    _root: tempfile::TempDir,
    app: App,
    entry: SessionKey,
    log: std::path::PathBuf,
    database: std::path::PathBuf,
}

async fn general(harness: Option<crate::execution::Harness>) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("general.sqlite");
    let log = root.path().join("starts.jsonl");
    let transport = root.path().join("transport.py");
    let worker = root.path().join("worker.py");
    std::fs::write(&transport, TRANSPORT).unwrap();
    std::fs::write(&worker, WORKER).unwrap();
    let mut config =
        super::tests::cold_interaction_config(database.clone(), root.path().into(), 100);
    let interaction = config.interaction.as_mut().unwrap();
    interaction.telegram_entry_projection = true;
    interaction.claude_foreground = Some(
        serde_json::from_value(json!({
            "transport":{"command":["/usr/bin/python3",transport],
                "source":{"kind":"body","being_ref":format!("dm:being:v1:{}", "A".repeat(43)),
                    "embodiment_id":"fixture-receiver"},"timeout_seconds":5},
            "worker_command":["/usr/bin/python3",worker,log,"--topic-models-v1"],
            "interaction_direct": true
        }))
        .unwrap(),
    );
    interaction.general_harness = harness;
    interaction.validate().unwrap();
    let entry = interaction.entry();
    let app = App::bootstrap(config).await.unwrap();
    app.ensure_session(entry, 100).unwrap();
    Fixture {
        _root: root,
        app,
        entry,
        log,
        database,
    }
}

impl Fixture {
    fn binding(&self) -> String {
        self.app
            .shared
            .store
            .interaction_presentation_list(100, self.entry, 0, 0)
            .unwrap()["binding"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn reply(&self, id: &str) -> Value {
        let mut status = Value::Null;
        for _ in 0..200 {
            status = stopping::command(&self.app, 100, &format!("input status {id}"), None)
                .await
                .unwrap();
            if status["claude_reply"].is_object() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        status
    }

    fn starts(&self) -> Vec<Value> {
        super::tests::json_lines(&self.log)
    }

    fn echo(&self) -> (String, String) {
        let echo = self
            .app
            .shared
            .store
            .topic_publication_claim(self.entry, 100)
            .unwrap()
            .unwrap();
        self.app
            .shared
            .store
            .topic_publication_release(echo.id)
            .unwrap();
        (echo.kind, echo.body)
    }

    /// The same retained bytes an upload or a Telegram download produces.
    fn retained(&self, name: &str, mime: &str, bytes: &[u8]) -> crate::files::FileReference {
        let download = self._root.path().join(name);
        std::fs::write(&download, bytes).unwrap();
        crate::files::retain_downloads(
            &self.database,
            &[crate::models::LocalAttachment {
                path: download,
                file_name: name.into(),
                mime_type: Some(mime.into()),
                kind: crate::models::AttachmentKind::Document,
                transcript: None,
            }],
        )
        .unwrap()
        .remove(0)
    }
}

fn proof(telegram: bool, capture: Option<&str>) -> crate::voice::TranscriptSource {
    crate::voice::TranscriptSource {
        audio_sha256: "b".repeat(64),
        telegram_file_id: telegram.then(|| "telegram-voice-file".into()),
        capture_id: capture.map(str::to_owned),
        capture_stop: None,
        configured_transcriber: "fixture-asr".into(),
        actual_transcriber: None,
        committed_at: "2026-12-05T00:00:00Z".into(),
        audio_millis: 1200,
        preparation_millis: 1,
        transcription_millis: 1,
        interpretation: "Machine transcription of the original human voice clip".into(),
    }
}

/// A Telegram text original sent through the general's submit-human route
/// (the route plain Telegram text takes) carries the line too (#1612 left it
/// out; live 2026-12-13 23:24).
#[cfg(unix)]
#[tokio::test]
async fn telegram_text_through_submit_human_carries_the_from_telegram_line() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let first = conversation_inputs::submit_general_telegram(
        &f.app,
        100,
        5401,
        "¿quedó codex actualizado?",
    )
    .await
    .unwrap();
    let id = first["id"].as_str().unwrap().to_owned();
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(
        starts[0]["text"].as_str().unwrap(),
        "From: Telegram\n¿quedó codex actualizado?"
    );
}

/// A Telegram text original of a Claude-served general reaches the worker
/// with its surface line, as a routed topic's does (#1379 regression).
#[cfg(unix)]
#[tokio::test]
async fn telegram_text_to_claude_general_carries_the_from_telegram_line() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let first = conversation_inputs::submit_general_telegram_original(
        &f.app,
        100,
        5301,
        "¿cómo va el despliegue?",
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    let id = first["id"].as_str().unwrap().to_owned();
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(
        starts[0]["text"].as_str().unwrap(),
        "From: Telegram\n¿cómo va el despliegue?"
    );
    // A slash command keeps its place, so native commands keep their meaning.
    let command = conversation_inputs::submit_general_telegram_original(
        &f.app,
        100,
        5302,
        "/goal revisá el informe",
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    let id = command["id"].as_str().unwrap().to_owned();
    f.reply(&id).await;
    assert_eq!(f.starts()[1]["text"], "/goal revisá el informe");
}

/// A committed Telegram voice transcript of a Claude-served general takes
/// its Claude route once per update, with the machine-transcription
/// attribution and the clip's proof, and is echoed as the human's voice.
#[cfg(unix)]
#[tokio::test]
async fn telegram_voice_to_claude_general_takes_the_claude_route_with_transcript_attribution() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let voice = || crate::store::ConversationVoice {
        transcription_profile: None,
        avatar_interrupt: None,
        late: None,
        preserve_original: None,
        audio_sha256: "b".repeat(64),
        mime: "audio/ogg".into(),
        capture_stop: None,
        transcription: Some(proof(true, None)),
    };
    let first = conversation_inputs::submit_general_telegram_original(
        &f.app,
        100,
        5101,
        "/goal revisá el informe",
        Vec::new(),
        Some(voice()),
    )
    .await
    .unwrap();
    assert_eq!(first["target"], "claude");
    let id = first["id"].as_str().unwrap().to_owned();
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    // A repeated update is the same original and never a second turn.
    let again = conversation_inputs::submit_general_telegram_original(
        &f.app,
        100,
        5101,
        "/goal revisá el informe",
        Vec::new(),
        Some(voice()),
    )
    .await
    .unwrap();
    assert_eq!(again["new_input"], false);
    assert_eq!(again["id"], first["id"]);
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    let start = &starts[0];
    assert_eq!(start["humanOriginal"], true);
    let text = start["text"].as_str().unwrap();
    assert!(
        text.starts_with("[Machine transcription of the human's clip]\nFrom: Telegram\n")
            && text.contains("Source: Telegram voice clip")
            && text.contains(&"b".repeat(64))
            && text.ends_with("/goal revisá el informe"),
        "{text}"
    );
    // A spoken slash command is ordinary speech, never a native goal command.
    assert!(start.get("nativeGoalCommand").is_none_or(|v| v != true));
    assert!(start.get("attachments").is_none());
    let (kind, echo) = f.echo();
    assert_eq!(kind, "portable_general_original");
    assert_eq!(echo, "Your voice transcript\n\n/goal revisá el informe");
}

/// A committed Telegram voice clip of a Claude-served general also hands its
/// retained original clip to the Claude turn as an authorized attachment
/// (path, name, media type), beside the machine-transcription packet.
#[cfg(unix)]
#[tokio::test]
async fn telegram_voice_to_claude_general_carries_its_original_clip() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let bytes: &[u8] = b"OggS synthetic seed idea";
    let digest = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes));
    let download = f._root.path().join("voice.ogg");
    std::fs::write(&download, bytes).unwrap();
    let clip = crate::voice::retain_telegram_clip(
        &f.database,
        &crate::models::LocalAttachment {
            path: download.clone(),
            file_name: "voice.ogg".into(),
            mime_type: Some("audio/ogg".into()),
            kind: crate::models::AttachmentKind::Voice,
            transcript: None,
        },
        5103,
        &digest,
    )
    .unwrap();
    std::fs::set_permissions(
        &download,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600),
    )
    .unwrap();
    crate::voice::retire_transcribed_clip(&download, &digest).unwrap();
    let mut proof = proof(true, None);
    proof.audio_sha256 = digest.clone();
    let voice = crate::store::ConversationVoice {
        transcription_profile: None,
        avatar_interrupt: None,
        late: None,
        preserve_original: None,
        audio_sha256: digest.clone(),
        mime: "audio/ogg".into(),
        capture_stop: None,
        transcription: Some(proof),
    };
    // Only the clip the transcript names may ride with it.
    let other = f.retained("other.ogg", "audio/ogg", b"OggS another clip");
    assert!(
        conversation_inputs::submit_general_telegram_original(
            &f.app,
            100,
            5102,
            "guardalo como idea semilla",
            vec![other],
            Some(voice.clone()),
        )
        .await
        .is_err()
    );
    let first = conversation_inputs::submit_general_telegram_original(
        &f.app,
        100,
        5103,
        "guardalo como idea semilla",
        vec![clip],
        Some(voice),
    )
    .await
    .unwrap();
    assert_eq!(first["target"], "claude");
    let id = first["id"].as_str().unwrap().to_owned();
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    let start = &starts[0];
    let text = start["text"].as_str().unwrap();
    assert!(
        text.starts_with("[Machine transcription of the human's clip]")
            && text.contains(&digest)
            && text.ends_with("guardalo como idea semilla"),
        "{text}"
    );
    let attachments = start["attachments"].as_array().expect("attachments");
    assert_eq!(attachments.len(), 1, "{attachments:?}");
    assert_eq!(attachments[0]["name"], "telegram-voice-5103.ogg");
    assert_eq!(attachments[0]["mime"], "audio/ogg");
    assert_eq!(
        std::fs::read(attachments[0]["path"].as_str().unwrap()).unwrap(),
        bytes
    );
}

/// An app voice original of a Claude-served general is captured on the
/// Claude route, prepared as usual, and its committed transcript reaches the
/// Claude worker with attribution.
#[cfg(unix)]
#[tokio::test]
async fn app_voice_original_to_claude_general_takes_the_claude_route_after_transcription() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let body = f
        .app
        .shared
        .config
        .interaction
        .as_ref()
        .unwrap()
        .general_claude(f.entry)
        .unwrap()
        .transport
        .source
        .clone();
    let id = uuid::Uuid::now_v7().to_string();
    let (captured, fresh) = f
        .app
        .shared
        .store
        .conversation_voice_capture_files(
            100,
            f.entry,
            &f.binding(),
            &id,
            crate::store::ConversationVoice {
                transcription_profile: None,
                avatar_interrupt: None,
                late: None,
                preserve_original: None,
                audio_sha256: "b".repeat(64),
                mime: "audio/webm".into(),
                capture_stop: None,
                transcription: None,
            },
            true,
            None,
            None,
            None,
            None,
            Vec::new(),
            true,
            Some(&body),
            None,
        )
        .unwrap();
    assert!(fresh && captured.phase == "preparing" && captured.portable.is_some());
    let ready = f
        .app
        .shared
        .store
        .conversation_voice_commit(100, &id, "Contame cómo va", proof(false, Some(&id)))
        .unwrap();
    assert_eq!(ready.phase, "retained");
    conversation_inputs::admit_portable(&f.app, &ready)
        .await
        .unwrap();
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    let text = starts[0]["text"].as_str().unwrap();
    assert!(
        text.contains("Source: Conversation voice capture") && text.ends_with("Contame cómo va"),
        "{text}"
    );
    assert_eq!(f.echo().1, "Your voice transcript\n\nContame cómo va");
}

/// An app original with a file to a Claude-served general reaches the Claude
/// worker with the attachment, as a routed Claude topic does.
#[cfg(unix)]
#[tokio::test]
async fn app_file_submit_to_claude_general_reaches_the_worker_with_the_attachment() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let file = f.retained(
        "informe.pdf",
        "application/pdf",
        b"%PDF-1.4\nfixture\n%%EOF",
    );
    let id = uuid::Uuid::now_v7().to_string();
    let submitted = stopping::command(
        &f.app,
        100,
        &format!(
            "input submit-human {}",
            json!({"binding":f.binding(),"id":id,"text":"Leé esto","files":[file]})
        ),
        None,
    )
    .await
    .unwrap();
    assert_eq!(submitted["target"], "claude");
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["text"], "Leé esto");
    let attachments = starts[0]["attachments"].as_array().unwrap();
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0]["name"], "informe.pdf");
    assert_eq!(attachments[0]["mime"], "application/pdf");
    assert!(
        attachments[0]["path"]
            .as_str()
            .unwrap()
            .ends_with(&file.sha256)
    );
    // Malformed device-reported context is still refused.
    let refused = stopping::command(
        &f.app,
        100,
        &format!(
            "input submit-human {}",
            json!({"binding":f.binding(),"id":uuid::Uuid::now_v7().to_string(),"text":"x",
                "playback":{"source":"x"}})
        ),
        None,
    )
    .await;
    assert!(refused.is_err());
}

/// A direct Telegram document of a Claude-served general, once retained like
/// a routed topic's attachment, reaches the Claude worker with its caption
/// and file; a repeated update is recognized before any second download.
#[cfg(unix)]
#[tokio::test]
async fn telegram_document_to_claude_general_reaches_the_worker_with_the_attachment() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    assert!(!conversation_inputs::general_telegram_original_retained(&f.app, 100, 6202).unwrap());
    let file = f.retained("notas.txt", "text/plain", b"fixture notes");
    let first = conversation_inputs::submit_general_telegram_original(
        &f.app,
        100,
        6202,
        "Mirá las notas",
        vec![file.clone()],
        None,
    )
    .await
    .unwrap();
    assert_eq!(first["target"], "claude");
    let id = first["id"].as_str().unwrap().to_owned();
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    assert!(conversation_inputs::general_telegram_original_retained(&f.app, 100, 6202).unwrap());
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["humanOriginal"], true);
    assert_eq!(starts[0]["text"], "From: Telegram\nMirá las notas");
    let attachments = starts[0]["attachments"].as_array().unwrap();
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0]["name"], "notas.txt");
    assert_eq!(f.echo().1, "You · app\n\nMirá las notas");
}

/// With the default Codex general, files, voice and Telegram attachments keep
/// their existing Codex path: nothing is captured for Claude or reaches its
/// worker, and the Telegram Claude admission refuses.
#[cfg(unix)]
#[tokio::test]
async fn codex_general_keeps_voice_and_files_on_codex() {
    let f = general(None).await;
    f.app
        .shared
        .store
        .set_session_codex_thread(f.entry, "codex-general-thread")
        .unwrap();
    let file = f.retained(
        "informe.pdf",
        "application/pdf",
        b"%PDF-1.4\nfixture\n%%EOF",
    );
    let id = uuid::Uuid::now_v7().to_string();
    // A held stop fence keeps the fixture from starting a Codex turn; the
    // original is still captured on the Codex path with its file.
    rusqlite::Connection::open(&f.database)
        .unwrap()
        .execute(
            "INSERT INTO stop_operations(id,human,nonce,phase,document) VALUES('fixture',100,'n','stopped','{}')",
            [],
        )
        .unwrap();
    let submitted = stopping::command(
        &f.app,
        100,
        &format!(
            "input submit-human {}",
            json!({"binding":f.binding(),"id":id,"text":"Leé esto","files":[file.clone()]})
        ),
        None,
    )
    .await
    .unwrap();
    assert!(submitted.get("target").is_none(), "{submitted}");
    let input = f
        .app
        .shared
        .store
        .conversation_input_read(100, f.entry, &id)
        .unwrap();
    assert!(input.portable.is_none() && !input.targets_claude());
    assert_eq!(input.phase, "retained_unsent");
    assert_eq!(input.files, vec![file]);
    assert!(
        conversation_inputs::submit_general_telegram_original(
            &f.app,
            100,
            6303,
            "x",
            Vec::new(),
            None
        )
        .await
        .is_err()
    );
    assert!(conversation_inputs::general_telegram_original_retained(&f.app, 100, 6303).is_err());
    assert!(general::claude(&f.app.shared, f.entry).is_none());
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(f.starts().is_empty());
}

/// An app original carrying device-reported context (a reply reference and
/// playback progress) is accepted on the Claude-served general route and the
/// context reaches the worker beside the human's text, never in its place.
#[cfg(unix)]
#[tokio::test]
async fn app_original_with_reply_and_playback_reaches_the_claude_general_with_its_context() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let id = uuid::Uuid::now_v7().to_string();
    let submitted = stopping::command(
        &f.app,
        100,
        &format!(
            "input submit-human {}",
            json!({"binding":f.binding(),"id":id,"text":"Seguí con eso",
                "reply":{"source":"native:5","revision":"a".repeat(64),"context_only":true},
                "playback":{"source":"native:77","revision":"b".repeat(64),"segment_offset":240,
                    "position_millis":3700,"duration_millis":12000,"state":"interrupted"}})
        ),
        None,
    )
    .await
    .unwrap();
    assert_eq!(submitted["target"], "claude");
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    let text = starts[0]["text"].as_str().unwrap();
    assert!(
        text.contains("[Device-reported conversational context]"),
        "{text}"
    );
    assert!(text.contains("native:5"), "{text}");
    assert!(
        text.contains("[Device-reported playback context]"),
        "{text}"
    );
    assert!(text.ends_with("[Current input]\nSeguí con eso"), "{text}");
    assert_eq!(text.matches("[Current input]").count(), 1, "{text}");
    let input = f
        .app
        .shared
        .store
        .conversation_input_read(100, f.entry, &id)
        .unwrap();
    assert!(input.reply.as_ref().is_some_and(|r| r.context_only));
    assert!(input.playback.is_some());
    // The same submit again is the same original, never a second turn.
    let again = stopping::command(
        &f.app,
        100,
        &format!(
            "input submit-human {}",
            json!({"binding":f.binding(),"id":id,"text":"Seguí con eso",
                "reply":{"source":"native:5","revision":"a".repeat(64),"context_only":true},
                "playback":{"source":"native:77","revision":"b".repeat(64),"segment_offset":240,
                    "position_millis":3700,"duration_millis":12000,"state":"interrupted"}})
        ),
        None,
    )
    .await
    .unwrap();
    assert_eq!(again["target"], "claude");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(f.starts().len(), 1);
}

/// A message written in a topic view of the app carries that topic's session
/// destination. Gateway routes it to the topic itself, as it did before the
/// general was served by Claude: it is neither refused nor answered by the
/// general's Claude model.
#[cfg(unix)]
#[tokio::test]
async fn topic_view_original_routes_to_its_session_while_the_general_is_claude() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let topic = SessionKey::new(f.entry.chat_id, Some(7));
    f.app.ensure_session(topic, 100).unwrap();
    f.app
        .shared
        .store
        .set_session_codex_thread(topic, "native-topic")
        .unwrap();
    let destinations = f
        .app
        .shared
        .store
        .conversation_workspace_destinations(100, f.entry)
        .unwrap();
    let destination = destinations["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| {
            item["destination"]["source"]
                .as_str()
                .is_some_and(|s| s.starts_with("session:"))
        })
        .unwrap_or_else(|| panic!("topic destination: {destinations}"))["destination"]
        .clone();
    let id = uuid::Uuid::now_v7().to_string();
    let submitted = stopping::command(
        &f.app,
        100,
        &format!(
            "input submit-human {}",
            json!({"binding":f.binding(),"id":id,"text":"Revisá el último cambio","reply":destination})
        ),
        None,
    )
    .await
    .unwrap();
    assert!(submitted.get("target").is_none(), "{submitted}");
    let input = f
        .app
        .shared
        .store
        .conversation_input_read(100, f.entry, &id)
        .unwrap();
    assert!(input.portable.is_none() && !input.targets_claude());
    assert_eq!(
        input.routing.as_ref().map(|routing| routing.target),
        Some(topic),
        "{:?}",
        input.phase
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(f.starts().is_empty());
}

fn fixture_voice() -> crate::store::ConversationVoice {
    crate::store::ConversationVoice {
        transcription_profile: None,
        avatar_interrupt: None,
        late: None,
        preserve_original: None,
        audio_sha256: "b".repeat(64),
        mime: "audio/webm".into(),
        capture_stop: None,
        transcription: None,
    }
}

/// A voice clip on a Claude-served general keeps its context-only playback
/// on the Claude route; a clip that selects a session is not taken there.
#[cfg(unix)]
#[tokio::test]
async fn voice_clip_with_context_takes_the_claude_route_and_a_selection_does_not() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let body = f
        .app
        .shared
        .config
        .interaction
        .as_ref()
        .unwrap()
        .general_claude(f.entry)
        .unwrap()
        .transport
        .source
        .clone();
    let playback: crate::store::ConversationPlayback = serde_json::from_value(json!({
        "source":"native:77","revision":"b".repeat(64),"segment_offset":240,
        "position_millis":3700,"duration_millis":12000,"state":"interrupted"}))
    .unwrap();
    let id = uuid::Uuid::now_v7().to_string();
    let (captured, _) = f
        .app
        .shared
        .store
        .conversation_voice_capture_files(
            100,
            f.entry,
            &f.binding(),
            &id,
            fixture_voice(),
            true,
            None,
            None,
            Some(playback),
            None,
            Vec::new(),
            true,
            Some(&body),
            None,
        )
        .unwrap();
    assert!(captured.portable.is_some() && captured.playback.is_some());
    let selection: crate::store::ConversationReply = serde_json::from_value(
        json!({"source":format!("delivery:{}", uuid::Uuid::new_v4()),"revision":"c".repeat(64)}),
    )
    .unwrap();
    assert!(
        f.app
            .shared
            .store
            .conversation_voice_capture_files(
                100,
                f.entry,
                &f.binding(),
                &uuid::Uuid::now_v7().to_string(),
                fixture_voice(),
                true,
                Some(selection),
                None,
                None,
                None,
                Vec::new(),
                true,
                Some(&body),
                None,
            )
            .is_err()
    );
}

/// A result card's "Reply to this session" (a delivery or native reply that is
/// not context-only) is a selection Gateway routes: it never becomes a turn
/// of the general's Claude model. A malformed context reply is refused, and an
/// explicit Claude target cannot also select a session.
#[cfg(unix)]
#[tokio::test]
async fn result_card_replies_and_explicit_claude_targets_never_reach_the_general_model_by_mistake()
{
    let f = general(Some(crate::execution::Harness::Claude)).await;
    for source in [
        format!("delivery:{}", uuid::Uuid::new_v4()),
        "native:5".to_owned(),
    ] {
        let id = uuid::Uuid::now_v7().to_string();
        let _ = stopping::command(
            &f.app,
            100,
            &format!(
                "input submit-human {}",
                json!({"binding":f.binding(),"id":id,"text":"Seguí",
                    "reply":{"source":source,"revision":"a".repeat(64)}})
            ),
            None,
        )
        .await;
        if let Ok(input) = f
            .app
            .shared
            .store
            .conversation_input_read(100, f.entry, &id)
        {
            assert!(
                input.portable.is_none() && !input.targets_claude(),
                "{source}"
            );
        }
    }
    let malformed = stopping::command(
        &f.app,
        100,
        &format!(
            "input submit-human {}",
            json!({"binding":f.binding(),"id":uuid::Uuid::now_v7().to_string(),"text":"x",
                "reply":{"source":"native:5","revision":"zz","context_only":true}})
        ),
        None,
    )
    .await;
    assert!(malformed.is_err());
    let both = stopping::command(
        &f.app,
        100,
        &format!(
            "input submit-human {}",
            json!({"binding":f.binding(),"id":uuid::Uuid::now_v7().to_string(),"text":"x",
                "target":"claude","reply":{"source":"session:2","revision":"a".repeat(64)}})
        ),
        None,
    )
    .await;
    assert!(
        both.as_ref()
            .is_err_and(|e| e.to_string().contains("explicit Claude target")),
        "{both:?}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(f.starts().is_empty());
}
