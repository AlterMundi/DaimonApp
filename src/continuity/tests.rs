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
        late: None,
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

/// Recompute a bundle's engine-neutral view and digest from its own tables.
fn rederive(bundle: &mut Value) {
    let c = Conversation {
        session: bundle["conversation"]["session"].as_i64().unwrap(),
        chat: bundle["conversation"]["chat"].as_i64().unwrap(),
        thread: bundle["conversation"]["thread"].as_i64().unwrap(),
        human: bundle["conversation"]["human"].as_i64().unwrap(),
    };
    let tables = bundle["tables"].as_object().unwrap().clone();
    let files: BTreeMap<String, Value> = bundle["files"]
        .as_object()
        .unwrap()
        .clone()
        .into_iter()
        .collect();
    bundle["contract"] = contract_view(&c, &tables, &files, &Value::Null);
    bundle["sha256"] = json!(bundle_digest(bundle));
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
    assert_eq!(report["store_restored_exactly"], true, "{report:#}");

    // Isolated restore into an empty scratch store.
    let scratch = root.path().join("scratch");
    let restored = restore(&bundle, &scratch).unwrap();
    let report = verify(&bundle, &restored, &restored, true).unwrap();
    assert_eq!(report["store_restored_exactly"], true, "{report:#}");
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
        // An exporter that omits a table derives its view from what it kept
        // and writes a consistent digest.
        rederive(&mut partial);
        let scratch = root.path().join(format!("scratch-{omit}"));
        let restored = restore(&partial, &scratch).unwrap();
        // The bundle agrees with its own restore: only the originals catch it.
        assert_eq!(
            verify(&partial, &restored, &restored, true).unwrap()["store_restored_exactly"],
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
        verify(&partial, &restored, &restored, true).unwrap()["store_restored_exactly"],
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
            assert_eq!(report["store_restored_exactly"], false);
        } else {
            assert!(losses.is_empty());
            assert_eq!(report["store_restored_exactly"], true, "{report:#}");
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
    assert_eq!(
        verify(&bundle, &db, &db, true).unwrap()["store_restored_exactly"],
        true
    );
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
    assert_eq!(
        verify(&bundle, &db, &db, false).unwrap()["store_restored_exactly"],
        false
    );
}

// ---- Review of M0/M1 (2026-12-11): false greens that must fail ----

fn turn(store: &Store, key: SessionKey) -> i64 {
    let session = store.get_session(key).unwrap().unwrap();
    store
        .record_turn_started(
            session.id,
            &crate::models::TurnRequest {
                session_key: key,
                from_user_id: HUMAN,
                prompt: "fixture".into(),
                runtime_instructions: None,
                attachments: vec![],
                review_mode: None,
                override_search_mode: None,
            },
        )
        .unwrap()
}

fn bot_keys(bundle: &Value) -> BTreeSet<String> {
    rows_of(bundle["tables"].as_object().unwrap(), "bot_state")
        .into_iter()
        .map(|r| r["key"].as_str().unwrap().to_owned())
        .collect()
}

/// bot_state is selected by each family's writer identifier: turn ids, the
/// exact chat and topic, the human and session. Two chats with the same topic
/// number and a general topic 0 each get exactly their own state.
#[test]
fn bot_state_is_selected_by_the_writer_identifier() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let store = Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap();
    let mine = SessionKey::new(100, Some(7));
    let other_chat = SessionKey::new(200, Some(7));
    let general = SessionKey::new(100, None);
    for key in [general, other_chat, mine] {
        store
            .ensure_session(key, HUMAN, &defaults(root.path()))
            .unwrap();
    }
    // Turn ids that are not the topic number, in every conversation.
    for _ in 0..9 {
        turn(&store, general);
    }
    let (t_mine, t_other, t_general) = (
        turn(&store, mine),
        turn(&store, other_chat),
        turn(&store, general),
    );
    assert!(![t_mine, t_other, t_general].contains(&7));
    let session = |key| store.get_session(key).unwrap().unwrap().id;
    let side = Connection::open(&db).unwrap();
    let put = |key: String| {
        side.execute(
            "INSERT OR REPLACE INTO bot_state(key,value) VALUES(?1,'\"x\"')",
            [key],
        )
        .unwrap();
    };
    for (key, t) in [(mine, t_mine), (other_chat, t_other), (general, t_general)] {
        put(format!("goal_turn:{t}"));
        put(format!("collector_attachment:{t}"));
        put(format!("goal_intent:{}:{}", key.chat_id, key.thread_id));
        put(format!("heartbeat_control:{HUMAN}:{}", session(key)));
    }
    // Families the live store holds (2026-12-22): a reattachment receipt
    // of this topic's instruction is its own; the private projection's
    // retained input and adapter are the body's, never carried.
    let instruction = "instr-mine";
    // Only the selection is under test: the source row is not needed.
    side.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    side.execute(
        "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id) \
         VALUES(?1,'src-mine',?2,1,'uncertain','{}','i')",
        rusqlite::params![instruction, session(mine)],
    )
    .unwrap();
    put(format!("original_reattach:{instruction}"));
    put("original_reattach:instr-elsewhere".into());
    put(format!("private_projection_input:100:{}", session(general)));
    put(format!(
        "private_projection_adapter:100:{}",
        session(general)
    ));
    for kept in ["", "_input", "_adapter"] {
        put(format!("alerts_repair{kept}:100:{}", session(general)));
    }
    // Turn 7 belongs to the general: a topic numbered 7 must not take it.
    put("goal_turn:7".into());
    put("goal_turn:99999".into());
    put("stop_admission_epoch:100".into());
    drop(side);
    let expected = |key: SessionKey, t: i64| -> BTreeSet<String> {
        [
            format!("goal_turn:{t}"),
            format!("collector_attachment:{t}"),
            format!("goal_intent:{}:{}", key.chat_id, key.thread_id),
            format!("heartbeat_control:{HUMAN}:{}", session(key)),
        ]
        .into_iter()
        .chain(
            // Keys the engine itself wrote for these turns (execution roots).
            [format!("execution_root:{t}")],
        )
        .collect()
    };
    for (key, t) in [(mine, t_mine), (other_chat, t_other), (general, t_general)] {
        let bundle = export_one(&db, key);
        let keys = bot_keys(&bundle);
        let mut own = expected(key, t);
        if key == general {
            own.insert("goal_turn:7".into());
        }
        if key == mine {
            own.insert(format!("original_reattach:{instruction}"));
        }
        assert!(
            own.is_subset(&keys),
            "{key:?}: missing {:?}",
            own.difference(&keys).collect::<Vec<_>>()
        );
        for k in &keys {
            let family = bot_state_family(k);
            if matches!(family, "execution_root") {
                // The general's earlier turns are its own too.
                continue;
            }
            assert!(own.contains(k), "{key:?}: foreign key {k}");
        }
    }
    // An unclassified family stops the export.
    Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO bot_state(key,value) VALUES('brand_new_family:1','1')",
            [],
        )
        .unwrap();
    let error = export(
        &db,
        &db,
        Some(Selector::Topic {
            chat: 100,
            thread: 7,
        }),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Unclassified bot_state families"),
        "{error:#}"
    );
}

/// A voice capture whose clip is missing and that has no attributed
/// transcript is a contractual loss; a failed read makes verify inconclusive;
/// a clip retired after its attributed transcript is an absence.
#[test]
fn a_missing_untranscribed_voice_clip_fails_and_a_failed_read_is_inconclusive() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let store = Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap();
    let topic = SessionKey::new(HUMAN, Some(7));
    store
        .ensure_session(topic, HUMAN, &defaults(root.path()))
        .unwrap();
    store.set_session_codex_thread(topic, NATIVE).unwrap();
    let binding = store
        .interaction_presentation_list(HUMAN, topic, 0, 0)
        .unwrap()["binding"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = Uuid::now_v7().to_string();
    let clip = ConversationVoice {
        transcription_profile: None,
        avatar_interrupt: None,
        late: None,
        preserve_original: None,
        audio_sha256: sha(CLIP),
        mime: "audio/wav".into(),
        capture_stop: None,
        transcription: None,
    };
    store
        .conversation_voice_capture(HUMAN, topic, &binding, &id, clip, true)
        .unwrap();
    let path = sidecar(&db, "voice").join(&id);
    private_write(&path, CLIP);
    let clean = export_one(&db, topic);
    assert_eq!(clean["losses"], json!([]));
    assert_eq!(
        verify(&clean, &db, &db, true).unwrap()["store_restored_exactly"],
        true
    );
    // The read fails (permission): inconclusive, never an absence or a pass.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&path).is_err() {
        let unread = export_one(&db, topic);
        assert_eq!(
            unread["inconclusive"].as_array().unwrap().len(),
            1,
            "{:#}",
            unread["inconclusive"]
        );
        let report = verify(&clean, &db, &db, true).unwrap();
        assert_eq!(report["store_restored_exactly"], false);
        assert_eq!(report["inconclusive"], true);
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    // The clip of a capture that is still untranscribed disappears.
    std::fs::remove_file(&path).unwrap();
    let lost = export_one(&db, topic);
    assert_eq!(
        lost["losses"][0]["item"], "voice_clip",
        "{:#}",
        lost["losses"]
    );
    assert_eq!(
        verify(&lost, &db, &db, true).unwrap()["store_restored_exactly"],
        false
    );
    assert_eq!(
        verify(&clean, &db, &db, true).unwrap()["store_restored_exactly"],
        false
    );
}

/// The B5 fixture's committed transcript lets its clip be retired: absent,
/// not lost. Marked for preservation, the same missing clip is a loss.
#[test]
fn a_clip_retired_after_its_attributed_transcript_is_absent_unless_preserved() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let o = originals(root.path(), &db, 7);
    std::fs::remove_file(sidecar(&db, "voice").join(&o.voice)).unwrap();
    let bundle = export_one(&db, o.topic);
    assert_eq!(bundle["losses"], json!([]), "{:#}", bundle["losses"]);
    assert!(
        bundle["absent"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["item"] == "voice_clip")
    );
    let side = Connection::open(&db).unwrap();
    side.execute("UPDATE conversation_inputs SET doc=json_set(doc,'$.voice.preserve_original',json('true')) WHERE id=?1", [&o.voice]).unwrap();
    // Preserved: without the media archive the verdict stays open.
    let bundle = export_one(&db, o.topic);
    assert_eq!(
        bundle["inconclusive"][0]["item"], "voice_clip",
        "{:#}",
        bundle["inconclusive"]
    );
    let archive = root.path().join("archive");
    let selector = Some(Selector::Topic {
        chat: o.topic.chat_id,
        thread: o.topic.thread_id,
    });
    let with = |dir: &Path| {
        let mut out = Vec::new();
        export_each(
            &db,
            &db,
            selector,
            &Value::Null,
            Media {
                archive: Some(dir),
                missing: None,
            },
            |b| {
                out.push(b);
                Ok(())
            },
        )
        .unwrap();
        out.remove(0)
    };
    std::fs::create_dir(&archive).unwrap();
    // Not in the archive either: a contractual loss.
    assert_eq!(with(&archive)["losses"][0]["item"], "voice_clip");
    // Already missing before the move, by an exact list with its date: it
    // travels with that said, and verifies. Another digest or another capture
    // in the list covers nothing.
    let list = |id: &str, sha: &str| AlreadyMissing {
        measured_at: "2026-12-24T13:55:00Z".into(),
        items: vec![MissingClip {
            id: id.into(),
            sha256: sha.into(),
        }],
    };
    let listed = |missing: &AlreadyMissing| {
        let mut out = Vec::new();
        let media = Media {
            archive: Some(&archive),
            missing: Some(missing),
        };
        export_each(&db, &db, selector, &Value::Null, media, |b| {
            out.push(b);
            Ok(())
        })
        .unwrap();
        out.remove(0)
    };
    for wrong in [list(&o.voice, "00"), list("other", &sha(CLIP))] {
        assert_eq!(listed(&wrong)["losses"][0]["gone"], true);
    }
    let known = listed(&list(&o.voice, &sha(CLIP)));
    assert_eq!(known["losses"], json!([]));
    let said = known["absent"].as_array().unwrap();
    assert!(said.iter().any(|a| {
        a["ref"] == json!(o.voice)
            && a["has_text"] == true
            && a["missing_since_before"] == "2026-12-24T13:55:00Z"
    }));
    let verified = |b: &Value| {
        verify_with(b, &db, &db, true, Some(&archive), &Value::Null).unwrap()
            ["store_restored_exactly"]
            .clone()
    };
    assert_eq!(verified(&known), true);
    assert_eq!(verified(&with(&archive)), false);
    // A list with no date, or of the future, is no list.
    let path = root.path().join("missing.json");
    for at in ["", "2999-01-01T00:00:00Z"] {
        std::fs::write(&path, json!({"measured_at": at, "items": []}).to_string()).unwrap();
        assert!(AlreadyMissing::read(&path).is_err());
    }
    // Kept by the archive under its digest: absent, not lost.
    std::fs::write(archive.join(sha(CLIP)), CLIP).unwrap();
    let archived = with(&archive);
    assert_eq!(archived["losses"], json!([]));
    assert!(
        archived["absent"]
            .to_string()
            .contains("archived by media retention")
    );
}

/// Goals that live in the harness: with no Gateway goal, a paused native goal
/// and a pending continuity seed. Without the adapter's read the native goal is
/// unknown, never "no goal"; with the read it is observed paused with its
/// spend; the seed is carried and still pending after restore.
#[test]
fn a_native_goal_is_unknown_without_the_adapter_read_and_the_seed_is_carried() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let store = Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap();
    let topic = SessionKey::new(HUMAN, Some(7));
    let session = store
        .ensure_session(topic, HUMAN, &defaults(root.path()))
        .unwrap();
    store.set_session_codex_thread(topic, NATIVE).unwrap();
    let seed = "Continue the chapter review where the previous session stopped.";
    let migration = Uuid::new_v4().to_string();
    store
        .stage_continuity_seed(
            topic,
            HUMAN,
            session.id,
            &migration,
            &sha(seed.as_bytes()),
            seed,
        )
        .unwrap();
    let unread = export_one(&db, topic);
    let goals = unread["contract"]["goals"].as_array().unwrap();
    assert_eq!(goals.len(), 1, "{goals:#?}");
    assert_eq!(goals[0]["kind"], "native");
    assert_eq!(goals[0]["state"], "unknown");
    assert_eq!(goals[0]["native_session"], NATIVE);
    assert_eq!(
        unread["contract"]["native"]["continuity_seeds"]["pending"],
        1
    );
    let report = verify(&unread, &db, &db, true).unwrap();
    assert_eq!(report["store_restored_exactly"], true, "{report:#}");
    assert_eq!(report["unknown"], 1);
    // The store restored exactly, but nobody read the native goal: not verified.
    assert_eq!(report["ok"], false);
    // The adapter's goal read, as Codex returns it for that thread.
    let read = json!({NATIVE: {"goal": {"threadId": NATIVE, "objective": OBJECTIVE, "status": "paused",
        "tokenBudget": 200, "tokensUsed": 81, "timeUsedSeconds": 7}}});
    let mut bundles = Vec::new();
    export_each(
        &db,
        &db,
        Some(Selector::Topic {
            chat: topic.chat_id,
            thread: topic.thread_id,
        }),
        &read,
        Media::default(),
        |b| {
            bundles.push(b);
            Ok(())
        },
    )
    .unwrap();
    let observed = &bundles[0]["contract"]["goals"][0];
    assert_eq!(observed["state"], "observed");
    assert_eq!(observed["paused"], true);
    assert_eq!(observed["tokens_used"], 81);
    assert_eq!(
        observed["objective_sha256"],
        json!(sha(OBJECTIVE.as_bytes()))
    );
    let restored = restore(&bundles[0], &root.path().join("scratch")).unwrap();
    assert_eq!(
        verify(&bundles[0], &restored, &restored, true).unwrap()["store_restored_exactly"],
        true
    );
    // The destination's goal is read independently through its own adapter.
    // Same session on both sides: paused and equal verifies; active, or the
    // same pause with different spend, fails continuity although the store
    // restored exactly.
    let destination = |goal: Value| json!({NATIVE: {"goal": goal}});
    let paused = read[NATIVE]["goal"].clone();
    let unread = verify_with(&bundles[0], &restored, &restored, true, None, &Value::Null).unwrap();
    assert_eq!(unread["store_restored_exactly"], true);
    assert_eq!(unread["ok"], false, "{unread:#}");
    assert_eq!(
        unread["native_goals"]["unverified"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let same = verify_with(
        &bundles[0],
        &restored,
        &restored,
        true,
        None,
        &destination(paused.clone()),
    )
    .unwrap();
    assert_eq!(same["ok"], true, "{same:#}");
    assert_eq!(
        same["native_goals"]["verified"].as_array().unwrap().len(),
        1
    );
    let mut active = paused.clone();
    active["status"] = json!("active");
    let resumed = verify_with(
        &bundles[0],
        &restored,
        &restored,
        true,
        None,
        &destination(active),
    )
    .unwrap();
    assert_eq!(resumed["store_restored_exactly"], true);
    assert_eq!(
        resumed["ok"], false,
        "a paused origin with an active destination must fail"
    );
    assert!(
        resumed["native_goals"]["mismatched"]
            .to_string()
            .contains("status"),
        "{resumed:#}"
    );
    let mut spent = paused;
    spent["tokensUsed"] = json!(90);
    let respent = verify_with(
        &bundles[0],
        &restored,
        &restored,
        true,
        None,
        &destination(spent),
    )
    .unwrap();
    assert_eq!(respent["ok"], false, "different spend must fail");
    assert!(
        respent["native_goals"]["mismatched"]
            .to_string()
            .contains("tokens_used")
    );
    let back = Store::open(&restored, &[], &defaults(root.path())).unwrap();
    let pending = back.pending_continuity_seed(topic, session.id).unwrap();
    assert!(pending.is_some(), "the pending seed survives the restore");
}

/// Same workspace folder, different revision: verify fails.
#[test]
fn a_changed_workspace_revision_fails_verify() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let o = originals(root.path(), &db, 7);
    let bundle = export_one(&db, o.topic);
    assert_eq!(
        verify(&bundle, &db, &db, true).unwrap()["store_restored_exactly"],
        true
    );
    let story = o.workspace.join("story");
    std::fs::write(story.join("story.txt"), "A rewritten chapter").unwrap();
    checkpoint_fixture::git(
        &story,
        &["-c", "commit.gpgsign=false", "commit", "-qam", "Rewrite"],
    );
    let report = verify(&bundle, &db, &db, true).unwrap();
    assert_eq!(report["store_restored_exactly"], false);
    assert!(
        report["failures"]
            .to_string()
            .contains("workspace revision differs"),
        "{report:#}"
    );
}

/// A button press is authored by the human who pressed it.
#[test]
fn a_callback_is_attributed_to_the_human_who_pressed_it() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let store = Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap();
    let topic = SessionKey::new(HUMAN, Some(7));
    store
        .ensure_session(topic, HUMAN, &defaults(root.path()))
        .unwrap();
    drop(store);
    let payload = json!({"update_id": 41, "callback_query": {"id": "cb", "data": "yes",
        "from": {"id": HUMAN, "is_bot": false, "first_name": "Human"},
        "message": {"message_id": 9, "message_thread_id": 7, "chat": {"id": HUMAN, "type": "private"},
            "from": {"id": 999, "is_bot": true, "first_name": "Bot"}, "text": "Proceed?"}}});
    Connection::open(&db).unwrap().execute(
        "INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,updated_at) VALUES(41,?1,'handled','fixture','2026-12-11')",
        [payload.to_string()],
    ).unwrap();
    let bundle = export_one(&db, topic);
    let original = originals_of(&bundle, "telegram:41");
    assert_eq!(original["author"], HUMAN);
    assert_eq!(original["kind"], "callback");
    let restored = restore(&bundle, &root.path().join("scratch")).unwrap();
    let again = export(
        &restored,
        &restored,
        Some(Selector::Topic {
            chat: HUMAN,
            thread: 7,
        }),
    )
    .unwrap();
    assert_eq!(originals_of(&again[0], "telegram:41")["author"], HUMAN);
}

fn originals_of(bundle: &Value, reference: &str) -> Value {
    bundle["contract"]["originals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["ref"] == reference)
        .cloned()
        .unwrap()
}

/// The voice-folder search by digest distinguishes found, absent and
/// inconclusive (a file that could not be read may be the clip).
#[test]
fn the_voice_digest_search_reports_an_unreadable_folder_as_inconclusive() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("voice-a");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("other-name"), CLIP).unwrap();
    assert_eq!(
        voice_by_digest(&dir, &sha(CLIP)),
        DigestSearch::Found(dir.join("other-name"))
    );
    assert_eq!(voice_by_digest(&dir, &"0".repeat(64)), DigestSearch::Absent);
    let blocked = root.path().join("voice-b");
    std::fs::create_dir(&blocked).unwrap();
    let unreadable = blocked.join("unreadable");
    std::fs::write(&unreadable, b"maybe the clip").unwrap();
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&unreadable).is_err() {
        assert!(matches!(
            voice_by_digest(&blocked, &sha(CLIP)),
            DigestSearch::Inconclusive(_)
        ));
    }
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        voice_by_digest(&root.path().join("missing"), &sha(CLIP)),
        DigestSearch::Absent
    );
}

/// An adapter read that does not match its contract is never an observation:
/// an empty goal object on both sides stays unverified, never ok.
#[test]
fn an_empty_adapter_goal_read_on_both_sides_is_not_verified() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let store = Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap();
    let topic = SessionKey::new(HUMAN, Some(7));
    store
        .ensure_session(topic, HUMAN, &defaults(root.path()))
        .unwrap();
    store.set_session_codex_thread(topic, NATIVE).unwrap();
    let selector = Some(Selector::Topic {
        chat: topic.chat_id,
        thread: topic.thread_id,
    });
    for invalid in [
        json!({NATIVE: {"goal": {}}}),
        json!({NATIVE: {}}),
        json!({NATIVE: {"goal": {"threadId": NATIVE, "objective": OBJECTIVE, "status": "bogus",
            "tokenBudget": null, "tokensUsed": 1, "timeUsedSeconds": 1}}}),
        json!({NATIVE: {"goal": {"threadId": "another", "objective": OBJECTIVE, "status": "active",
            "tokenBudget": null, "tokensUsed": 1, "timeUsedSeconds": 1}}}),
    ] {
        let mut bundles = Vec::new();
        export_each(&db, &db, selector, &invalid, Media::default(), |b| {
            bundles.push(b);
            Ok(())
        })
        .unwrap();
        let goal = &bundles[0]["contract"]["goals"][0];
        assert_eq!(goal["state"], "unknown", "{invalid}: {goal:#}");
        let report = verify_with(&bundles[0], &db, &db, true, None, &invalid).unwrap();
        assert_eq!(report["store_restored_exactly"], true);
        assert_eq!(report["ok"], false, "{invalid}: {report:#}");
        assert!(
            report["native_goals"]["verified"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            report["native_goals"]["unverified"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    // The explicit "no goal" stays an observation and verifies.
    let none = json!({NATIVE: {"goal": null}});
    let mut bundles = Vec::new();
    export_each(&db, &db, selector, &none, Media::default(), |b| {
        bundles.push(b);
        Ok(())
    })
    .unwrap();
    let report = verify_with(&bundles[0], &db, &db, true, None, &none).unwrap();
    assert_eq!(report["ok"], true, "{report:#}");
}

/// Every goal state of the Codex contract (ThreadGoalGetResponse) is an
/// observation: equal reads verify, a change between them is a mismatch.
#[test]
fn every_codex_goal_state_verifies_and_a_transition_is_a_mismatch() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let store = Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap();
    let topic = SessionKey::new(HUMAN, Some(7));
    store
        .ensure_session(topic, HUMAN, &defaults(root.path()))
        .unwrap();
    store.set_session_codex_thread(topic, NATIVE).unwrap();
    let selector = Some(Selector::Topic {
        chat: topic.chat_id,
        thread: topic.thread_id,
    });
    let read = |status: &str| {
        json!({NATIVE: {"goal": {"threadId": NATIVE, "objective": OBJECTIVE, "status": status,
            "tokenBudget": 200, "tokensUsed": 81, "timeUsedSeconds": 7}}})
    };
    let export = |goals: &Value| {
        let mut bundles = Vec::new();
        export_each(&db, &db, selector, goals, Media::default(), |b| {
            bundles.push(b);
            Ok(())
        })
        .unwrap();
        bundles.remove(0)
    };
    for status in [
        "active",
        "paused",
        "blocked",
        "usageLimited",
        "budgetLimited",
        "complete",
    ] {
        let bundle = export(&read(status));
        assert_eq!(
            bundle["contract"]["goals"][0]["state"], "observed",
            "{status}"
        );
        let report = verify_with(&bundle, &db, &db, true, None, &read(status)).unwrap();
        assert_eq!(report["ok"], true, "{status}: {report:#}");
        assert_eq!(
            report["native_goals"]["verified"].as_array().unwrap().len(),
            1
        );
    }
    let blocked = export(&read("blocked"));
    let report = verify_with(&blocked, &db, &db, true, None, &read("usageLimited")).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["store_restored_exactly"], true);
    assert!(
        report["native_goals"]["mismatched"]
            .to_string()
            .contains("status"),
        "{report:#}"
    );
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
    // The person's shared row changes while the conversation is away (role
    // and permission count for every conversation of the person).
    let user = |db: &Path| -> (String, i64) {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row(
                "SELECT role, allowed FROM users WHERE tg_user_id = ?1",
                [HUMAN],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    };
    let before_user = user(&db);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE users SET role = 'changed-while-away', allowed = 1 - allowed WHERE tg_user_id = ?1",
            [HUMAN],
        )
        .unwrap();
    let changed_user = user(&db);
    assert_ne!(before_user, changed_user);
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
    assert_eq!(
        user(&db),
        changed_user,
        "the import reverted the person's shared row"
    );
}

/// Crosscheck 7b: the arbiter writes a consultation's `requested_at` as
/// integer Unix seconds, and the export carries it as stored; the bridge's
/// one time conversion reads exactly this shape
/// (`an_exported_consultation_opens_and_expires_at_its_real_times`).
#[test]
fn the_exported_consultation_time_is_integer_seconds() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let before = chrono::Utc::now().timestamp();
    let a = originals(root.path(), &db, 7);
    let bundle = export_one(&db, a.topic);
    let t = &bundle["tables"]["arbiter_consultations"];
    let cols: Vec<String> = serde_json::from_value(t["columns"].clone()).unwrap();
    let at = cols.iter().position(|c| c == "requested_at").unwrap();
    let requested = t["rows"][0][at].as_i64().expect("an integer");
    assert!((before..=before + 60).contains(&requested), "{requested}");
}

/// A request of Alpha (topic 7) to Beta, of an earlier admission epoch: no
/// longer current here, open in the ledger, with Beta's result emitted.
fn stale_request(db: &Path, ledger: &mut daimon_engine_flag::FlagStore) -> SessionKey {
    let alpha = SessionKey::new(HUMAN, Some(7));
    let doc = json!({"id": "req-1", "human": HUMAN, "caller": alpha, "caller_native": NATIVE,
        "caller_turn": "t1", "parent_instruction": "p1", "target_instruction": "beta-1",
        "epoch": "an-earlier-epoch", "return_instruction": null, "phase": "requested"});
    Connection::open(db)
        .unwrap()
        .execute(
            "INSERT INTO interaction_session_requests(id,human_id,caller_chat,caller_topic,parent_instruction,target_instruction,phase,doc)
             VALUES('req-1',?1,?2,?3,'p1','beta-1','requested',?4)",
            rusqlite::params![HUMAN, alpha.chat_id, alpha.thread_id, doc.to_string()],
        )
        .unwrap();
    let requester = daimon_engine_flag::ConversationKey::topic(alpha.chat_id, alpha.thread_id);
    let o = daimon_engine_flag::Obligation {
        id: "req-1".into(),
        requester: requester.clone(),
        executor: daimon_engine_flag::ConversationKey::topic(alpha.chat_id, 8),
        instruction: "beta-1".into(),
        author: json!({"kind": "session_request"}),
        state: "open".into(),
        epoch: "an-earlier-epoch".into(),
    };
    ledger.register_obligation(&o, 1).unwrap();
    ledger
        .emit(
            "req-1",
            "req-1:completed:x",
            daimon_engine_flag::EventKind::Completed,
            &json!({"text": "done"}),
            daimon_engine_flag::Engine::New,
            2,
        )
        .unwrap();
    alpha
}

/// Crosscheck 6, R3: the import withdraws a request this store no longer
/// holds current. Its intent is written to the ledger first; whichever
/// write fails after it (the store's transaction, the ledger's withdrawal),
/// no result of it is admitted while the intent is open, a retried import
/// or the old engine's own reconciliation completes it, the ledger and this
/// store agree and the request is withdrawn exactly once. A failed intent
/// write changes nothing.
#[test]
fn an_r3_withdrawal_converges_whichever_write_fails() {
    for fault in ["r3-intent", "r3-commit", "r3-withdraw"] {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("origin.sqlite");
        let flag = root.path().join("flag.sqlite");
        let a = originals(root.path(), &db, 7);
        let mut ledger = daimon_engine_flag::FlagStore::open(&flag).unwrap();
        stale_request(&db, &mut ledger);
        let base = export_one(&db, a.topic);
        let phase = || -> String {
            Connection::open(&db)
                .unwrap()
                .query_row(
                    "SELECT phase FROM interaction_session_requests WHERE id='req-1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        let state =
            |l: &daimon_engine_flag::FlagStore| l.obligation("req-1").unwrap().unwrap().state;
        let admitted = |l: &daimon_engine_flag::FlagStore| {
            !l.pending_events(daimon_engine_flag::Engine::Old)
                .unwrap()
                .is_empty()
        };
        R3_FAULT.with(|f| f.set(fault));
        let mut conn = Connection::open(&db).unwrap();
        let first = merge(&mut conn, &base, true, None, Some(&mut ledger), None);
        R3_FAULT.with(|f| f.set(""));
        match fault {
            "r3-intent" => {
                assert!(first.is_err());
                assert!(ledger.open_withdrawals(None).unwrap().is_empty());
                assert_eq!(
                    (state(&ledger).as_str(), phase().as_str()),
                    ("open", "requested")
                );
                assert!(admitted(&ledger), "nothing was decided: its event goes on");
            }
            "r3-commit" => {
                assert!(first.is_err());
                assert_eq!(
                    ledger.open_withdrawals(None).unwrap().len(),
                    1,
                    "the intent is durable"
                );
                assert_eq!(
                    (state(&ledger).as_str(), phase().as_str()),
                    ("open", "requested")
                );
                assert!(
                    !admitted(&ledger),
                    "admission closed while the intent is open"
                );
            }
            _ => {
                first.unwrap();
                assert_eq!(
                    (state(&ledger).as_str(), phase().as_str()),
                    ("open", "withdrawn")
                );
                assert!(
                    !admitted(&ledger),
                    "admission closed while the intent is open"
                );
            }
        }
        // A restart of either side: the ledger is read again from its file.
        drop(ledger);
        let mut ledger = daimon_engine_flag::FlagStore::open(&flag).unwrap();
        if fault == "r3-withdraw" {
            // The old engine's reconciliation (`reconcile_withdrawals`) finds
            // this store's withdrawn row open in the ledger and withdraws it.
            let requester = daimon_engine_flag::ConversationKey::topic(HUMAN, 7);
            assert_eq!(
                ledger.withdraw(&requester, Some("req-1"), 5).unwrap(),
                vec!["req-1".to_string()]
            );
        }
        // The retried import completes whatever is left, once.
        let mut conn = Connection::open(&db).unwrap();
        merge(&mut conn, &base, true, None, Some(&mut ledger), None).unwrap();
        assert_eq!(
            (state(&ledger).as_str(), phase().as_str()),
            ("withdrawn", "withdrawn"),
            "{fault}"
        );
        assert!(ledger.open_withdrawals(None).unwrap().is_empty(), "{fault}");
        let events = ledger
            .pending_events(daimon_engine_flag::Engine::Old)
            .unwrap();
        assert_eq!(
            events.len(),
            1,
            "{fault}: its event is delivered, suppressed"
        );
        let withdrawn: i64 = Connection::open(&flag)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM obligations WHERE id='req-1' AND withdrawn_at IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(withdrawn, 1, "{fault}");
    }
}

/// A turn that the console loop guard stopped leaves its marker in the store:
/// the topic it belongs to takes it along, and any other one still exports.
#[test]
fn a_loop_guard_stop_does_not_stop_an_export() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let store = Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap();
    let mine = SessionKey::new(100, Some(7));
    let other = SessionKey::new(100, Some(8));
    for key in [mine, other] {
        store
            .ensure_session(key, HUMAN, &defaults(root.path()))
            .unwrap();
        turn(&store, key);
    }
    let marker = format!(
        "{}{}",
        crate::store::CLAUDE_LOOP_GUARD_STOP,
        turn(&store, mine)
    );
    store.save_bot_state(&marker, "\"native\"").unwrap();
    assert!(bot_keys(&export_one(&db, mine)).contains(&marker));
    assert!(!bot_keys(&export_one(&db, other)).contains(&marker));
}

/// A key of a family that BOT_STATE does not name is refused when a test
/// writes it, not when a conversation is exported.
#[test]
fn a_store_in_the_tests_refuses_an_unclassified_family() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("origin.sqlite");
    let store = Store::open(&db, &[HUMAN], &defaults(root.path())).unwrap();
    assert!(store.save_bot_state("brand_new_family:1", "1").is_err());
}
