//! The isolated restore check (core-spec §2, review B5).
//!
//! The test writes its originals through the engine, exports the conversation,
//! restores the bundle into an empty scratch store, and compares what the
//! engine reads back there with an expected result built from the test's own
//! originals, never from the exporter's output.
use super::*;
use crate::models::SessionKey;
use crate::store::{ConversationVoice, SessionDefaults, Store, checkpoint_fixture};
use uuid::Uuid;

const HUMAN: i64 = 100;
const NATIVE: &str = "fixture-native";
const CLIP: &[u8] = b"RIFF\x24\0\0\0WAVEfmt synthetic voice clip of the human";
const TRANSCRIPT: &str = "Please keep the second chapter shorter.";
const TRANSCRIBER: &str = "synthetic/asr";
const ATTACHMENT: &[u8] = b"Chapter plan: one, two, three.\n";
const ATTACHMENT_TEXT: &str = "Here is the chapter plan.";
const OBJECTIVE: &str = "Finish the draft of the story";
const SPEND: i64 = 3;
const CONSULTATION: &str = "consultation-pending-1";
const REASON: &str = "Is the second chapter consistent with the first?";

fn defaults(cwd: &Path) -> SessionDefaults {
    SessionDefaults {
        cwd: cwd.to_path_buf(),
        model: None,
        reasoning_effort: None,
        session_prompt: None,
        sandbox_mode: "read-only".into(),
        approval_policy: "never".into(),
        search_mode: crate::config::SearchMode::Disabled,
        add_dirs: vec![],
    }
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// What the test wrote, as the test knows it.
struct Originals {
    topic: SessionKey,
    entry: SessionKey,
    voice: String,
    attachment: String,
    attachment_ref: crate::files::FileReference,
    workspace: PathBuf,
    claim: String,
    project: Uuid,
    commit: String,
    revision: i64,
    consultation: String,
}

fn private_write(path: &Path, bytes: &[u8]) {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = path.parent().unwrap();
    if !dir.exists() {
        std::fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
    }
    if std::fs::read(path).is_ok_and(|existing| existing == bytes) {
        return;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(bytes).unwrap();
}

/// A conversation with every item B5 names, written through the engine.
fn originals(root: &Path, db: &Path, thread: i64) -> Originals {
    let store = Store::open(db, &[HUMAN], &defaults(root)).unwrap();
    let topic = SessionKey::new(HUMAN, Some(thread));
    let entry = SessionKey::new(HUMAN, Some(thread + 1));
    store.ensure_session(entry, HUMAN, &defaults(root)).unwrap();
    store.ensure_session(topic, HUMAN, &defaults(root)).unwrap();
    let workspace = root.join(format!("workspace-{thread}"));
    std::fs::create_dir(&workspace).unwrap();
    let claim = store
        .reserve_topic_folder(topic, HUMAN, &workspace, None)
        .unwrap();
    store.set_session_codex_thread(topic, NATIVE).unwrap();
    let binding = store
        .interaction_presentation_list(HUMAN, topic, 0, 0)
        .unwrap()["binding"]
        .as_str()
        .unwrap()
        .to_owned();

    // A voice original and its attributed transcript.
    let voice = Uuid::now_v7().to_string();
    let clip = ConversationVoice {
        transcription_profile: None,
        avatar_interrupt: None,
        preserve_original: None,
        audio_sha256: sha(CLIP),
        mime: "audio/wav".into(),
        capture_stop: None,
        transcription: None,
    };
    store
        .conversation_voice_capture(HUMAN, topic, &binding, &voice, clip, true)
        .unwrap();
    private_write(&sidecar(db, "voice").join(&voice), CLIP);
    store.conversation_voice_validate(HUMAN, &voice).unwrap();
    let proof = crate::voice::TranscriptSource {
        audio_sha256: sha(CLIP),
        telegram_file_id: None,
        capture_id: Some(voice.clone()),
        capture_stop: None,
        configured_transcriber: TRANSCRIBER.into(),
        actual_transcriber: None,
        committed_at: chrono::Utc::now().to_rfc3339(),
        audio_millis: 1200,
        preparation_millis: 1,
        transcription_millis: 1,
        interpretation: "Machine transcription of the original human voice clip".into(),
    };
    store
        .conversation_voice_commit(HUMAN, &voice, TRANSCRIPT, proof)
        .unwrap();

    // A recoverable attachment.
    let attachment_ref = crate::files::FileReference {
        file_id: Uuid::now_v7().to_string(),
        sha256: sha(ATTACHMENT),
        name: "plan.txt".into(),
        mime: "text/plain".into(),
        size: ATTACHMENT.len() as u64,
    };
    private_write(&sidecar(db, "files").join(sha(ATTACHMENT)), ATTACHMENT);
    let attachment = Uuid::now_v7().to_string();
    store
        .conversation_input_capture_files(
            HUMAN,
            topic,
            &binding,
            &attachment,
            ATTACHMENT_TEXT,
            None,
            None,
            None,
            vec![attachment_ref.clone()],
            false,
        )
        .unwrap();

    // A paused goal with its spend (rounds, as Gateway goal continuations count them).
    store
        .gateway_goal_set(topic, HUMAN, OBJECTIVE, "fixture-parent")
        .unwrap();
    let side = Connection::open(db).unwrap();
    side.execute(
        "UPDATE gateway_goals SET rounds=?1 WHERE chat_id=?2 AND thread_id=?3",
        rusqlite::params![SPEND, topic.chat_id, topic.thread_id],
    )
    .unwrap();
    store
        .gateway_goal_status(topic, HUMAN, "paused", Some("paused by the human"))
        .unwrap();

    // A pending consultation of an arbiter topic, admitted as the arbiter path records it.
    side.execute(
        "INSERT INTO arbiter_consultations(request_id,human_id,arbiter_chat,arbiter_topic,caller_chat,caller_topic,parent_instruction,reason,evidence,request_tokens,requested_at,charged_at)
         VALUES(?1,?2,?3,?4,?5,?6,'fixture-parent',?7,'[]',120,?8,?8)",
        rusqlite::params![format!("{CONSULTATION}-{thread}"), HUMAN, HUMAN, 900, topic.chat_id, topic.thread_id, REASON, chrono::Utc::now().timestamp()],
    )
    .unwrap();
    drop(side);

    // Project, revision and checkpoint, through the engine's checkpoint path.
    let remote = root.join(format!("remote-{thread}.git"));
    std::fs::create_dir(&remote).unwrap();
    let written = checkpoint_fixture::write(
        &store, topic, entry, HUMAN, &workspace, &claim, &remote, NATIVE,
    );
    Originals {
        topic,
        entry,
        voice,
        attachment,
        attachment_ref,
        workspace,
        claim,
        project: written.project,
        commit: written.commit,
        revision: written.revision,
        consultation: format!("{CONSULTATION}-{thread}"),
    }
}

/// Read the restored store through the engine and compare with the originals.
fn mismatches(db: &Path, root: &Path, o: &Originals) -> Vec<String> {
    let mut out = Vec::new();
    let mut check = |ok: bool, what: &str| {
        if !ok {
            out.push(what.to_owned());
        }
    };
    let store = match Store::open(db, &[], &defaults(root)) {
        Ok(store) => store,
        Err(e) => return vec![format!("restored store does not open: {e:#}")],
    };
    let session = store.get_session(o.topic).ok().flatten();
    check(
        session.as_ref().and_then(|s| s.codex_thread_id.as_deref()) == Some(NATIVE),
        "native session",
    );
    // The conversation's own workspace folder and its ownership claim.
    let folder: Option<(String, String)> = Connection::open(db)
        .and_then(|c| c.query_row("SELECT topic_folder,topic_folder_claim FROM sessions WHERE chat_id=?1 AND thread_id=?2", [o.topic.chat_id, o.topic.thread_id], |r| Ok((r.get(0)?, r.get(1)?))))
        .ok();
    check(
        folder == Some((o.workspace.display().to_string(), o.claim.clone())),
        "workspace",
    );
    match store.conversation_input_read(HUMAN, o.topic, &o.voice) {
        Ok(input) => {
            check(input.text == TRANSCRIPT, "voice transcript");
            let voice = input.voice.as_ref();
            check(
                voice.map(|v| v.audio_sha256.as_str()) == Some(sha(CLIP).as_str()),
                "voice clip digest",
            );
            let proof = voice.and_then(|v| v.transcription.as_ref());
            check(
                proof.map(|p| p.configured_transcriber.as_str()) == Some(TRANSCRIBER),
                "transcript attribution",
            );
            check(
                proof.and_then(|p| p.capture_id.as_deref()) == Some(o.voice.as_str()),
                "transcript capture",
            );
            check(input.human == HUMAN, "voice author");
            check(
                std::fs::read(sidecar(db, "voice").join(&o.voice))
                    .ok()
                    .as_deref()
                    == Some(CLIP),
                "voice clip bytes",
            );
        }
        Err(e) => out.push(format!("voice original: {e:#}")),
    }
    match store.conversation_input_read(HUMAN, o.topic, &o.attachment) {
        Ok(input) => {
            out.extend((input.text != ATTACHMENT_TEXT).then(|| "attachment text".to_owned()));
            out.extend(
                (input.files != vec![o.attachment_ref.clone()])
                    .then(|| "attachment reference".to_owned()),
            );
            // Open the attachment through the engine's own reader.
            match crate::files::attachments(db, &input.files) {
                Ok(opened) => {
                    let bytes = opened.first().and_then(|a| std::fs::read(&a.path).ok());
                    out.extend(
                        (bytes.as_deref() != Some(ATTACHMENT))
                            .then(|| "attachment bytes".to_owned()),
                    );
                }
                Err(e) => out.push(format!("attachment does not open: {e:#}")),
            }
        }
        Err(e) => out.push(format!("attachment original: {e:#}")),
    }
    match store.gateway_goal(o.topic, HUMAN) {
        Ok(Some(goal)) => {
            out.extend((goal["objective"] != OBJECTIVE).then(|| "goal objective".to_owned()));
            out.extend((goal["status"] != "paused").then(|| "goal pause".to_owned()));
            out.extend((goal["rounds"] != SPEND).then(|| "goal spend".to_owned()));
        }
        _ => out.push("goal".into()),
    }
    let log = store.arbiter_usage_log(HUMAN, 10).unwrap_or_default();
    let pending = log["consultations"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|c| {
            c["request_id"] == o.consultation.as_str()
                && c["answered_at"].is_null()
                && c["reason"] == REASON
                && c["caller"]["thread_id"] == o.topic.thread_id
        });
    out.extend((!pending).then(|| "pending consultation".to_owned()));
    match checkpoint_fixture::recover(&store, o.topic, o.entry, HUMAN, &o.claim, NATIVE) {
        Ok(Some((revision, project, commit))) => {
            out.extend((revision != o.revision).then(|| "checkpoint revision".to_owned()));
            out.extend((project != o.project).then(|| "project".to_owned()));
            out.extend((commit != o.commit).then(|| "project commit".to_owned()));
        }
        Ok(None) => out.push("checkpoint not recovered".into()),
        Err(e) => out.push(format!("checkpoint not recovered: {e:#}")),
    }
    out
}

fn export_one(db: &Path, topic: SessionKey) -> Value {
    let mut bundles = export(
        db,
        db,
        Some(Selector::Topic {
            chat: topic.chat_id,
            thread: topic.thread_id,
        }),
    )
    .unwrap();
    bundles.remove(0)
}

#[test]
fn isolated_restore_matches_the_originals_of_the_test() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let o = originals(root.path(), &db, 7);
    let before = std::fs::read(&db).unwrap();

    let bundle = export_one(&db, o.topic);
    // Export never writes the source store.
    assert_eq!(std::fs::read(&db).unwrap(), before);
    assert_eq!(bundle["losses"], json!([]), "{:#}", bundle["losses"]);
    // Compressed bundle, read back as written.
    let path = root.path().join("bundle.json.gz");
    write_bundle(&bundle, &path, 0).unwrap();
    let raw = serde_json::to_vec(&bundle).unwrap().len() as u64;
    assert!(std::fs::metadata(&path).unwrap().len() < raw);
    let bundle = read_bundle(&path).unwrap();

    // Round trip against the same engine and store.
    let report = verify(&bundle, &db, &db, true).unwrap();
    assert_eq!(report["ok"], true, "{report:#}");

    // Isolated restore into an empty scratch store.
    let scratch = root.path().join("scratch");
    let restored = restore(&bundle, &scratch).unwrap();
    let report = verify(&bundle, &restored, &restored, true).unwrap();
    assert_eq!(report["ok"], true, "{report:#}");
    let wrong = mismatches(&restored, root.path(), &o);
    assert!(
        wrong.is_empty(),
        "restored store differs from the originals: {wrong:?}"
    );
}

/// The check is not self-referential: an exporter that leaves out a table, a
/// file or a row is caught by the comparison with the originals.
#[test]
fn an_exporter_omission_is_caught_by_the_originals() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let o = originals(root.path(), &db, 7);
    let complete = export_one(&db, o.topic);
    for (omit, expect) in [
        ("gateway_goals", "goal"),
        ("arbiter_consultations", "pending consultation"),
        ("project_checkpoint_deltas", "checkpoint not recovered"),
        ("interaction_observer_cards", "checkpoint not recovered"),
    ] {
        let mut partial = complete.clone();
        partial["tables"].as_object_mut().unwrap().remove(omit);
        // An exporter that omits a table also writes a consistent digest.
        partial["sha256"] = json!(bundle_digest(&partial));
        let scratch = root.path().join(format!("scratch-{omit}"));
        let restored = restore(&partial, &scratch).unwrap();
        // The bundle agrees with its own restore: only the originals catch it.
        assert_eq!(
            verify(&partial, &restored, &restored, true).unwrap()["ok"],
            true
        );
        let wrong = mismatches(&restored, root.path(), &o);
        assert!(
            wrong.iter().any(|w| w.starts_with(expect)),
            "{omit}: {wrong:?}"
        );
    }
    let mut partial = complete.clone();
    let key = format!("files/{}", sha(ATTACHMENT));
    partial["files"].as_object_mut().unwrap().remove(&key);
    partial["sha256"] = json!(bundle_digest(&partial));
    let restored = restore(&partial, &root.path().join("scratch-file")).unwrap();
    let wrong = mismatches(&restored, root.path(), &o);
    assert!(
        wrong
            .iter()
            .any(|w| w.starts_with("attachment does not open")),
        "{wrong:?}"
    );
    // The restored store itself reports the missing original file.
    assert_eq!(
        verify(&partial, &restored, &restored, true).unwrap()["ok"],
        false
    );
}

/// Proportionality applies only to rebuildable caches; a contractual loss fails
/// that conversation and no other.
#[test]
fn a_contractual_loss_stops_only_its_own_conversation() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let first = originals(root.path(), &db, 7);
    let second = originals(root.path(), &db, 20);
    // The shared attachment bytes are lost from the store's files.
    std::fs::remove_file(sidecar(&db, "files").join(sha(ATTACHMENT))).unwrap();
    let bundles = export(&db, &db, None).unwrap();
    let topic_of = |b: &Value| b["conversation"]["thread"].as_i64().unwrap();
    for bundle in &bundles {
        let losses = bundle["losses"].as_array().unwrap();
        let report = verify(bundle, &db, &db, true).unwrap();
        if [first.topic.thread_id, second.topic.thread_id].contains(&topic_of(bundle)) {
            assert_eq!(losses.len(), 1, "{losses:?}");
            assert_eq!(losses[0]["item"], "attachment");
            assert_eq!(report["ok"], false);
        } else {
            assert!(losses.is_empty());
            assert_eq!(report["ok"], true, "{report:#}");
        }
        // Rebuildable projections are only counted, never a failure.
        assert!(
            bundle["rebuildable"]
                .as_object()
                .unwrap()
                .contains_key("integrator_stream")
        );
    }
    std::fs::remove_dir_all(sidecar(&db, "files")).ok();
    // A store with only rebuildable rows lost still verifies clean.
    let other = SessionKey::new(HUMAN, Some(8));
    let bundle = export_one(&db, other);
    Connection::open(&db)
        .unwrap()
        .execute("DELETE FROM integrator_stream", [])
        .unwrap();
    assert_eq!(verify(&bundle, &db, &db, true).unwrap()["ok"], true);
}

/// Every table the engine creates is classified, so none is left out silently.
#[test]
fn every_engine_table_is_classified() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    drop(Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap());
    let conn = open_read_only(&db).unwrap();
    let unclassified: Vec<_> = store_tables(&conn)
        .unwrap()
        .into_keys()
        .filter(|t| !t.starts_with("sqlite_") && rule_of(t).is_none())
        .collect();
    assert!(unclassified.is_empty(), "{unclassified:?}");
    for (table, _, filter) in RULES {
        if !filter.is_empty() {
            let sql = format!("SELECT count(*) FROM \"{table}\" WHERE {}", expand(filter));
            assert!(conn.prepare(&sql).is_ok(), "{table}: {sql}");
        }
    }
}

/// A tampered bundle never restores.
#[test]
fn a_tampered_bundle_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let o = originals(root.path(), &db, 7);
    let mut bundle = export_one(&db, o.topic);
    bundle["tables"]["gateway_goals"]["rows"][0][4] = json!("A different objective");
    assert!(restore(&bundle, &root.path().join("scratch")).is_err());
    assert_eq!(verify(&bundle, &db, &db, false).unwrap()["ok"], false);
}

/// R3 into a live store (core M4): a carried row that would replace another
/// conversation's row is refused and nothing is written; a turn added by the
/// other engine gets this store's id, the same on a second import, and the
/// other conversation's history stays identical.
#[test]
fn a_live_import_never_touches_another_conversation_and_is_idempotent() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let a = originals(root.path(), &db, 7);
    let b = originals(root.path(), &db, 17);
    let turns_of = |key: SessionKey| -> Vec<Value> {
        let t = &export_one(&db, key)["tables"]["turns"];
        t["rows"].as_array().cloned().unwrap_or_default()
    };
    let b_before = turns_of(b.topic);
    let other_turn = b_before
        .first()
        .and_then(|r| r[0].as_i64())
        .expect("topic b has a turn");
    let base = export_one(&db, a.topic);
    let columns: Vec<String> =
        serde_json::from_value(base["tables"]["turns"]["columns"].clone()).unwrap();
    let row = |id: Value| -> Value {
        Value::Array(
            columns
                .iter()
                .map(|c| match c.as_str() {
                    "id" => id.clone(),
                    "session_id" => base["conversation"]["session"].clone(),
                    "prompt" => json!("answered on the new engine"),
                    "status" => json!("completed"),
                    "review_json" => json!("null"),
                    "private_handoff" => json!(0),
                    "from_user_id" => json!(HUMAN),
                    "started_at" | "completed_at" => json!("2026-12-11T00:00:00Z"),
                    _ => Value::Null,
                })
                .collect(),
        )
    };
    let restamp = |bundle: &mut Value| {
        for t in bundle["tables"].as_object_mut().unwrap().values_mut() {
            t["sha256"] = json!(digest(&json!({"columns": t["columns"], "rows": t["rows"]})));
        }
        bundle["sha256"] = json!(bundle_digest(bundle));
    };
    // A colliding id: refused, nothing written.
    let mut colliding = base.clone();
    colliding["tables"]["turns"]["rows"]
        .as_array_mut()
        .unwrap()
        .push(row(json!(other_turn)));
    restamp(&mut colliding);
    assert!(import(&colliding, &db).is_err());
    assert_eq!(turns_of(b.topic), b_before);
    // A turn the other engine added: this store's id, stable across retries.
    let mut added = base.clone();
    added["tables"]["turns"]["rows"]
        .as_array_mut()
        .unwrap()
        .push(row(json!("core:o-1")));
    restamp(&mut added);
    let r = import(&added, &db).unwrap();
    assert_eq!(r["ok"], json!(true), "{r}");
    let once = turns_of(a.topic);
    assert_eq!(import(&added, &db).unwrap()["ok"], json!(true));
    assert_eq!(
        turns_of(a.topic),
        once,
        "a second import changed the history"
    );
    assert_eq!(
        once.iter()
            .filter(|r| r
                .as_array()
                .unwrap()
                .contains(&json!("answered on the new engine")))
            .count(),
        1
    );
    assert_eq!(turns_of(b.topic), b_before, "another conversation changed");
}
