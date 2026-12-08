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
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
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
        text.starts_with("[Machine transcription of the human's clip]")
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
    // Reply and playback metadata stay outside the Claude route.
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
    assert_eq!(starts[0]["text"], "Mirá las notas");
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

/// Retain one foreground (Live/avatar) original of the general and delegate
/// it with an assistant-authored formulation, as the voice layer does.
async fn foreground_delegation(f: &Fixture, id: &str, intent: &str) -> Value {
    let binding = f.binding();
    stopping::command(
        &f.app,
        100,
        &format!(
            "input foreground delegate {}",
            json!({"binding":binding,"id":id,"intent_id":intent,
                "formulation":"Prepare the weekly summary; keep it private.","source_ids":[id]})
        ),
        None,
    )
    .await
    .unwrap()
}

async fn retain_foreground(f: &Fixture, text: &str) -> String {
    let id = uuid::Uuid::now_v7().to_string();
    stopping::command(
        &f.app,
        100,
        &format!(
            "input foreground retain {}",
            json!({"binding":f.binding(),"id":id,"text":text,
                "dialogue_id":uuid::Uuid::now_v7().to_string()})
        ),
        None,
    )
    .await
    .unwrap();
    id
}

fn turn_harnesses(f: &Fixture) -> Vec<String> {
    let db = rusqlite::Connection::open_with_flags(
        &f.database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut query = db
        .prepare("SELECT coalesce(execution_harness,'codex') FROM turns ORDER BY id")
        .unwrap();
    query
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// A foreground (Live/avatar) delegation of a Claude-served general reaches
/// the general's Claude route with its formulation and exact sources, never
/// a Codex turn. A retried delegation is the same original, not a second turn.
#[cfg(unix)]
#[tokio::test]
async fn foreground_delegation_to_claude_general_reaches_the_claude_worker() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    // No Avatar interruption of a Claude turn is advertised.
    let capabilities = stopping::command(&f.app, 100, "input voice capabilities", None)
        .await
        .unwrap();
    assert!(
        capabilities["voice_avatar_interrupt"].is_null(),
        "{capabilities}"
    );
    let id = retain_foreground(&f, "Prepará el resumen semanal, sin publicarlo.").await;
    let intent = uuid::Uuid::now_v7().to_string();
    let first = foreground_delegation(&f, &id, &intent).await;
    assert_eq!(first["new_input"], true, "{first}");
    let status = f.reply(&id).await;
    assert_eq!(
        status["claude_reply"]["text"],
        "Received",
        "{status} turns={:?}",
        turn_harnesses(&f)
    );
    let again = foreground_delegation(&f, &id, &intent).await;
    assert_eq!(again["new_input"], false, "{again}");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let starts = f.starts();
    assert_eq!(starts.len(), 1, "{starts:?}");
    let text = starts[0]["text"].as_str().unwrap();
    assert!(
        text.contains("[Voice foreground formulation]")
            && text.contains("Prepare the weekly summary; keep it private.")
            && text.contains(&id)
            && text.ends_with("Prepará el resumen semanal, sin publicarlo."),
        "{text}"
    );
    assert_eq!(turn_harnesses(&f), vec!["claude".to_owned()]);
}

/// The general's Claude route carries a long delegation with its root source
/// text once, and refuses one beyond the worker bound before any work.
#[cfg(unix)]
#[tokio::test]
async fn long_foreground_delegation_to_claude_general_stays_within_the_worker_bound() {
    let f = general(Some(crate::execution::Harness::Claude)).await;
    let delegate = |id: String, formulation: String| {
        let f = &f;
        async move {
            stopping::command(
                &f.app,
                100,
                &format!(
                    "input foreground delegate {}",
                    json!({"binding":f.binding(),"id":id,"intent_id":uuid::Uuid::now_v7().to_string(),
                        "formulation":formulation,"source_ids":[id]})
                ),
                None,
            )
            .await
            .unwrap()
        }
    };
    let long = "a".repeat(6000);
    let id = retain_foreground(&f, &long).await;
    delegate(id.clone(), "b".repeat(5000)).await;
    assert_eq!(f.reply(&id).await["claude_reply"]["text"], "Received");
    let starts = f.starts();
    assert_eq!(starts.len(), 1);
    let text = starts[0]["text"].as_str().unwrap();
    assert!(text.len() <= 16 * 1024, "{}", text.len());
    assert_eq!(text.matches(&long).count(), 1);
    assert!(text.contains(&"b".repeat(5000)) && text.ends_with(&long));
    assert!(text.contains(&format!("The root source text (id {id})")));

    let oversized = retain_foreground(&f, &"c".repeat(9000)).await;
    delegate(oversized.clone(), "d".repeat(8000)).await;
    let mut phase = String::new();
    for _ in 0..200 {
        phase = f
            .app
            .shared
            .store
            .conversation_input_read(100, f.entry, &oversized)
            .unwrap()
            .phase;
        if phase == "claude_rejected" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(phase, "claude_rejected");
    assert_eq!(f.starts().len(), 1);
    assert_eq!(
        turn_harnesses(&f),
        vec!["claude".to_owned(), "claude".to_owned()]
    );
}

/// A Codex general keeps foreground delegations on its existing Codex path,
/// with the Avatar interruption capability.
#[cfg(unix)]
#[tokio::test]
async fn codex_general_keeps_foreground_delegations_on_codex() {
    let f = general(None).await;
    let capabilities = stopping::command(&f.app, 100, "input voice capabilities", None)
        .await
        .unwrap();
    assert_eq!(capabilities["voice_avatar_interrupt"], "v1");
    let id = retain_foreground(&f, "Prepará el resumen semanal.").await;
    let first = foreground_delegation(&f, &id, &uuid::Uuid::now_v7().to_string()).await;
    assert_eq!(first["new_input"], true, "{first}");
    let input = f
        .app
        .shared
        .store
        .conversation_input_read(100, f.entry, &id)
        .unwrap();
    assert!(input.portable.is_none() && !input.targets_claude());
    for _ in 0..200 {
        if !turn_harnesses(&f).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(turn_harnesses(&f), vec!["codex".to_owned()]);
    assert!(f.starts().is_empty());
}
