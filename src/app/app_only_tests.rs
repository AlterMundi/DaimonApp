//! What the person asks from the app does what it does from Telegram: it moves a
//! topic or the general, opens a topic on the new engine, and, for a being with
//! no Telegram, pauses everything.
use super::*;

/// The same app with this engine letting the new one take topics.
fn with_door(app: &mut App, dir: &TempDir, telegram: bool) {
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.config.telegram.enabled = telegram;
    shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
        store: dir.path().join("flag.sqlite"),
        topics: vec!["*".into()],
        cross_engine: false,
        doors: Default::default(),
        new_topic_door: Some("/run/t{thread}/door.sock".into()),
        old_engine_off: false,
        global_stop: None,
    }))
    .unwrap()
    .into();
}

/// A message sent to a topic from the app begins its move, as one of Telegram
/// does, and is the first that the new engine has. One command moves nothing.
#[tokio::test]
async fn a_message_from_the_app_begins_the_move_of_its_topic() {
    let (mut app, _db, dir, mut driver) = general_with_bee(Engine::Old);
    with_door(&mut app, &dir, true);
    driver.may_move(&[key(B)], now() + 60_000).unwrap();
    conversation_inputs::command_input(&app, 100, &web_submit(&app, "#Bee /status", Value::Null))
        .await
        .ok();
    assert_eq!(driver.handover(&key(B)).unwrap(), None);
    let sent = web_submit(&app, "#Bee go on with it", Value::Null);
    conversation_inputs::command_input(&app, 100, &sent)
        .await
        .unwrap();
    for _ in 0..100 {
        if !given(&driver, B).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(driver.handover(&key(B)).unwrap().is_some());
    let [item] = &driver.journal(&key(B)).unwrap()[..] else {
        panic!("not journaled once");
    };
    assert_eq!(item.payload["text"], "#Bee go on with it");
    assert_eq!(item.payload["return"]["conversation"], "100:7");
}

/// The general, too, with the files of the message as the new engine reads them.
#[tokio::test]
async fn a_message_from_the_app_begins_the_move_of_the_general() {
    let (mut app, _db, dir, mut driver) = general_on(Engine::Old);
    with_door(&mut app, &dir, false);
    let download = dir.path().join("plan.pdf");
    std::fs::write(&download, b"%PDF-1.4\nfixture\n%%EOF").unwrap();
    let file = crate::files::retain_downloads(
        &app.shared.config.db_path,
        &[crate::models::LocalAttachment {
            path: download,
            file_name: "plan.pdf".into(),
            mime_type: Some("application/pdf".into()),
            kind: crate::models::AttachmentKind::Document,
            transcript: None,
        }],
    )
    .unwrap()
    .remove(0);
    driver.may_move(&[key(A)], now() + 60_000).unwrap();
    let id = uuid::Uuid::now_v7().to_string();
    let request =
        json!({"binding": page_binding(&app), "id": id, "text": "read this", "files": [file]});
    let answer = conversation_inputs::command_input(&app, 100, &format!("submit {request}"))
        .await
        .unwrap();
    assert_eq!(answer["phase"], "journaled", "{answer}");
    assert!(driver.handover(&key(A)).unwrap().is_some());
    let [item] = &driver.journal(&key(A)).unwrap()[..] else {
        panic!("not journaled once");
    };
    assert_eq!(item.payload["files"][0]["name"], "plan.pdf");
}

/// The new engine, which numbers some topics too, is told the last one of this
/// Gateway where Telegram numbers none; and a topic made here takes the next
/// number of both.
#[tokio::test]
async fn both_engines_count_the_topics_of_a_being_with_no_telegram_as_one() {
    let (mut app, _db, dir, mut driver) = general_on(Engine::Old);
    with_door(&mut app, &dir, true);
    telegram_ingress::engine_flag_pass(&app).await;
    assert_eq!(driver.local_topic(100, "new/1", None).unwrap(), None);
    with_door(&mut app, &dir, false);
    telegram_ingress::engine_flag_pass(&app).await;
    assert_eq!(driver.local_topic(100, "new/1", None).unwrap(), Some(9));
    let flag = &app.shared.engine_flag;
    assert_eq!(flag.local_topic(100, "creation:x", 8).unwrap(), Some(10));
    assert_eq!(flag.local_topic(100, "creation:x", 8).unwrap(), Some(10));
}

/// The general's turn, of this engine, has this message of the app.
fn read_by_the_general(app: &App, id: &str, text: &str) {
    use crate::store::ConversationInputEvent as E;
    let store = &app.shared.store;
    let binding = page_binding(app).as_str().unwrap().to_owned();
    let turn = crate::models::TurnRequest {
        session_key: A,
        from_user_id: 100,
        prompt: "The general's turn".into(),
        runtime_instructions: None,
        attachments: vec![],
        review_mode: None,
        override_search_mode: None,
    };
    let session = store.get_session(A).unwrap().unwrap().id;
    let local_turn = store.record_turn_started(session, &turn).unwrap();
    store
        .record_turn_native_thread(local_turn, "native-entry")
        .unwrap();
    store
        .conversation_input_capture(100, A, &binding, id, text)
        .unwrap();
    let steer = false;
    for event in [
        E::Queue,
        E::Begin { local_turn, steer },
        E::Accepted { local_turn },
    ] {
        store.conversation_input_event(100, id, event).unwrap();
    }
}

/// A topic that the general opens for a message of the app is the new engine's
/// from its first message, once, where that takes new ones; else it is this one's.
#[tokio::test]
async fn a_topic_opened_from_the_app_is_born_on_the_new_engine() {
    for takes in [true, false] {
        let (mut app, db, dir, mut driver) = general_on(Engine::Old);
        let root = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(
            root.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        with_door(&mut app, &dir, false);
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        let cfg = shared.config.interaction.as_mut().unwrap();
        cfg.topic_workspace_root = Some(root.path().canonicalize().unwrap());
        // The entry of the new engine already made one here.
        assert_eq!(driver.local_topic(100, "new/1", Some(8)).unwrap(), Some(9));
        if takes {
            driver.opener_worked(now()).unwrap();
        }
        let here = daimon_engine_flag::acceptance::commit();
        let accepted = json!({"commit": here, "report_sha256": "r", "words": {},
            "until": now() + 60_000, "class": "class:goal"});
        rusqlite::Connection::open(dir.path().join("flag.sqlite"))
            .unwrap()
            .execute(
                "INSERT INTO meta VALUES('common_topic', '{\"class\":\"class:goal\"}'), ('class:goal', ?1)",
                [accepted.to_string()],
            )
            .unwrap();
        // What the person wrote to the general, which its turn has.
        let id = uuid::Uuid::now_v7().to_string();
        read_by_the_general(&app, &id, "Start a distinct new task");
        let made = creation::create(
            &app,
            A,
            100,
            "native-entry",
            json!({"input_ref": id, "name": "Garden", "reason": "A distinct task of its own",
                "context_selectors": []}),
            &app.shared.shutdown,
        )
        .await
        .unwrap();
        assert_eq!(made["selector"], "t10", "{made}");
        let k = SessionKey::new(100, Some(10));
        let owner = driver.owner(&key(k)).unwrap();
        assert_eq!(owner.engine == Some(Engine::New), takes, "{made}");
        let journal = driver.journal(&key(k)).unwrap();
        assert_eq!(journal.len(), usize::from(takes), "{journal:?}");
        // Its folder is made by who opens it there.
        assert_eq!(
            std::fs::read_dir(root.path()).unwrap().count(),
            usize::from(!takes)
        );
        if takes {
            assert_eq!(journal[0].payload["text"], "Start a distinct new task");
            assert_eq!(journal[0].payload["return"]["message"], id);
            telegram_ingress::engine_flag_pass(&app).await;
            assert_eq!(sessions_of(&db, k).len(), 1);
            assert!(driver.conversation_named("garden").unwrap().is_some());
        }
    }
}
