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
        goes_on: Default::default(),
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

/// What selects the topic in the app, as its page names it.
fn selected(app: &App, k: SessionKey) -> Value {
    let store = &app.shared.store;
    let all = store.conversation_workspace_destinations(100, A).unwrap();
    let key = key(k);
    let items = all["items"].as_array().unwrap();
    let one = items.iter().find(|v| v["audio_key"] == key.as_str());
    one.unwrap_or_else(|| panic!("{all}"))["destination"].clone()
}

/// A message for the conversation that they chose in the app, given to it and not
/// handed over yet.
fn given_to(app: &App, k: SessionKey, text: &str) -> String {
    let store = &app.shared.store;
    let profile = routing::profile(&app.shared).unwrap();
    let to = serde_json::from_value(selected(app, k)).unwrap();
    let id = uuid::Uuid::now_v7().to_string();
    let binding = page_binding(app).as_str().unwrap().to_owned();
    store
        .conversation_input_capture_reply(100, A, &binding, &id, text, Some(to))
        .unwrap();
    match store.conversation_route(100, &id, &profile, None).unwrap() {
        Some(crate::store::ConversationRouteAction::Worker(i, _)) => i.id,
        _ => panic!("{text} was not given to it"),
    }
}

/// A move is no change of what they chose: the message that begins it is handed
/// over once, and so is one that waited while it was done.
#[tokio::test]
async fn a_message_that_moves_the_conversation_they_chose_is_handed_once() {
    for done in [false, true] {
        let (mut app, _db, dir, mut driver) = general_with_bee(Engine::Old);
        with_door(&mut app, &dir, true);
        let sent = given_to(&app, B, "go on with it");
        if done {
            handed(&mut driver, B, Engine::New);
        } else {
            driver.may_move(&[key(B)], now() + 60_000).unwrap();
        }
        for _ in 0..2 {
            routing::dispatch(&app, &sent, 100).await.unwrap();
            assert_eq!(given(&driver, B).len(), 1, "{done}");
            assert_eq!(driver.handover(&key(B)).unwrap().is_some(), !done);
            // As if this Gateway had stopped before it settled it.
            let store = &app.shared.store;
            assert!(store.interaction_back_from_journal(&sent).unwrap());
        }
    }
}

/// The conversation that the person chose may change between the moment when their
/// message was given to it and the one when it is handed over: it is not handed
/// then. What the journal already had is only settled here.
#[tokio::test]
async fn a_message_is_not_handed_to_a_conversation_that_changed_since() {
    let (app, db, _dir, mut driver) = general_with_bee(Engine::Old);
    let store = &app.shared.store;
    let garden = SessionKey::new(100, Some(20));
    store
        .new_engine_anchor(garden, 100, &app.shared.session_defaults)
        .unwrap();
    driver.assign(&key(garden), Engine::New, now()).unwrap();
    let routed = |text: &str| given_to(&app, garden, text);
    let changes = |generation: &str| {
        rusqlite::Connection::open(db.path()).unwrap().execute(
            "UPDATE conversation_entry_generations SET generation=?1
             WHERE session_id=(SELECT id FROM sessions WHERE chat_id=100 AND thread_id=20)",
            [generation],
        )
    };
    let phase = |id: &str| {
        let one = store.interaction_instruction(id, 100).unwrap();
        one.unwrap().phase
    };
    use crate::interaction::TransportPhase::Cancelled;

    let first = routed("Water it");
    routing::dispatch(&app, &first, 100).await.unwrap();
    let [item] = &given(&driver, garden)[..] else {
        panic!("not handed once");
    };
    assert_eq!(item.payload["text"], "Water it");

    let stale = routed("Cut the grass");
    assert_eq!(changes("another").unwrap(), 1);
    routing::dispatch(&app, &stale, 100).await.unwrap();
    assert_eq!(phase(&stale), Cancelled);
    routing::dispatch(&app, &stale, 100).await.unwrap();
    assert_eq!(given(&driver, garden).len(), 1);

    // One that went back to the engine before is not handed there either.
    let back = routed("Sow it");
    handed(&mut driver, garden, Engine::Old);
    driver.may_move(&[key(garden)], now() + 60_000).unwrap();
    routing::dispatch(&app, &back, 100).await.unwrap();
    assert_eq!(phase(&back), Cancelled);
    assert_eq!(driver.handover(&key(garden)).unwrap(), None);
    // the first one still waits there, and nothing entered behind it
    assert_eq!(given(&driver, garden).len(), 1);
    handed(&mut driver, garden, Engine::New);

    // Handed, and this Gateway stopped before it settled it.
    let handed = routed("Trim it");
    app.shared
        .engine_flag
        .admit(
            garden,
            crate::engine_flag::EntryPoint::SessionRequest,
            crate::engine_flag::IngressKind::Return,
            &format!("instruction:{handed}"),
            || json!({"instruction": handed}),
        )
        .unwrap();
    assert_eq!(changes("yet another").unwrap(), 1);
    routing::dispatch(&app, &handed, 100).await.unwrap();
    assert_eq!(phase(&handed), Cancelled);
    assert_eq!(given(&driver, garden).len(), 2);
    assert!(store.interaction_back_from_journal(&handed).unwrap());
    assert!(!store.interaction_back_from_journal(&stale).unwrap());
}

/// While a Stop holds either end, the message waits here: it is not handed, moves
/// nothing and is not said to be unsent. Once that ends it is handed, unless the
/// Stop retired what had been given before it.
#[tokio::test]
async fn a_message_for_a_held_conversation_waits_until_that_ends() {
    use crate::interaction::TransportPhase::{Cancelled, Queued};
    for held in [A, B] {
        for retired in [false, true] {
            let (mut app, db, dir, mut driver) = general_with_bee(Engine::Old);
            with_door(&mut app, &dir, true);
            driver.may_move(&[key(B)], now() + 60_000).unwrap();
            let sent = given_to(&app, B, "go on with it");
            let sql = rusqlite::Connection::open(db.path()).unwrap();
            let target = json!({"scope": "topic", "targets": [{"key": held}]});
            sql.execute(
                "INSERT INTO stop_operations(id,human,nonce,phase,document)
                 VALUES('stop',100,'one','stopped',?1)",
                [target.to_string()],
            )
            .unwrap();
            let phase = || {
                let one = app.shared.store.interaction_instruction(&sent, 100);
                one.unwrap().unwrap().phase
            };
            routing::dispatch(&app, &sent, 100).await.unwrap();
            assert_eq!(phase(), Queued, "{held:?}");
            assert_eq!(driver.handover(&key(B)).unwrap(), None);
            assert!(given(&driver, B).is_empty());
            // They are told, once, and it is not looked at as free while it is held.
            telegram_ingress::release_waiting_choices(&app).await;
            routing::dispatch(&app, &sent, 100).await.unwrap();
            let told = shown(&app);
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].contains("is held for now"), "{told:?}");
            assert_eq!(phase(), Queued);

            sql.execute("UPDATE stop_operations SET phase='released'", [])
                .unwrap();
            if retired {
                sql.execute(
                    "INSERT OR REPLACE INTO bot_state(key,value)
                     VALUES('stop_admission_epoch:100','another')",
                    [],
                )
                .unwrap();
            }
            for _ in 0..2 {
                telegram_ingress::release_waiting_choices(&app).await;
            }
            assert_eq!(phase(), Cancelled);
            assert_eq!(given(&driver, B).len(), usize::from(!retired));
            assert_eq!(driver.handover(&key(B)).unwrap().is_some(), !retired);
        }
    }
}

/// What cannot be read is no change: the message waits, moves nothing, and is
/// handed once it can be read.
#[tokio::test]
async fn a_message_waits_while_its_conversation_cannot_be_read() {
    let (app, db, _dir, driver) = general_with_bee(Engine::New);
    let sent = given_to(&app, B, "go on with it");
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    let rename = |from: &str, to: &str| {
        sql.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}"))
            .unwrap();
    };
    rename("stop_operations", "stop_operations_away");
    routing::dispatch(&app, &sent, 100).await.unwrap();
    let phase = || {
        let one = app.shared.store.interaction_instruction(&sent, 100);
        one.unwrap().unwrap().phase
    };
    assert_eq!(phase(), crate::interaction::TransportPhase::Queued);
    assert!(given(&driver, B).is_empty());
    let told = shown(&app);
    assert!(told[0].contains("could not read yet"), "{told:?}");
    rename("stop_operations_away", "stop_operations");
    telegram_ingress::release_waiting_choices(&app).await;
    assert_eq!(given(&driver, B).len(), 1);
}

/// Only a proof that the conversation is another one cancels a message for it. An
/// error that nobody listed is none: it waits, marked, and is handed once when that
/// ends. A file that cannot be read is none either: the new core gets the message,
/// which says so, and this engine, which reads the file itself, keeps it unsent.
#[tokio::test]
async fn a_message_is_never_cancelled_for_what_proves_no_change() {
    use sha2::Digest;
    for (of_file, engine) in [
        (true, Engine::New),
        (true, Engine::Old),
        (false, Engine::New),
    ] {
        let (app, db, _dir, driver) = general_with_bee(engine);
        let sent = given_to(&app, B, "look at this");
        let sql = rusqlite::Connection::open(db.path()).unwrap();
        let bytes = b"what they sent with it";
        let sha = format!("{:x}", sha2::Sha256::digest(bytes));
        let files = std::path::PathBuf::from(format!("{}.files", db.path().display()));
        let (kept, away) = (files.join(&sha), files.join("away"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            if !files.exists() {
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&files)
                    .unwrap();
            }
            std::fs::write(&kept, bytes).unwrap();
            std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let file = json!([{"file_id": uuid::Uuid::now_v7(), "sha256": sha, "name": "a.txt",
            "mime": "text/plain", "size": bytes.len()}]);
        let changed = sql.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.files',json(?1))",
            [file.to_string()],
        );
        assert_eq!(changed.unwrap(), 1);
        // An error of a kind that nobody listed: it is not known whose it is.
        let routed_to = |instruction: &str| {
            let changed = sql.execute(
                "UPDATE conversation_inputs SET doc=json_set(doc,'$.routing.instruction',?1)",
                [instruction],
            );
            assert_eq!(changed.unwrap(), 1);
        };
        if of_file {
            std::fs::rename(&kept, &away).unwrap();
        } else {
            routed_to("another");
        }
        let phase = || {
            let one = app.shared.store.interaction_instruction(&sent, 100);
            one.unwrap().unwrap().phase
        };
        if of_file {
            for _ in 0..2 {
                routing::dispatch(&app, &sent, 100).await.unwrap();
                telegram_ingress::release_waiting_choices(&app).await;
            }
            assert!(shown(&app).is_empty());
            if engine == Engine::Old {
                let kept = crate::interaction::TransportPhase::RetainedUnsent;
                assert_eq!(phase(), kept);
                continue;
            }
            let [item] = &given(&driver, B)[..] else {
                panic!("not handed once");
            };
            let file = &item.payload["files"][0];
            assert!(
                file["unread"].is_string() && file["name"] == "a.txt",
                "{file}"
            );
            continue;
        }
        for _ in 0..2 {
            routing::dispatch(&app, &sent, 100).await.unwrap();
            telegram_ingress::release_waiting_choices(&app).await;
            assert_eq!(phase(), crate::interaction::TransportPhase::Queued);
            assert!(given(&driver, B).is_empty());
        }
        let told = shown(&app);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("could not read yet") && told[0].contains("/cancel"));
        routed_to(&sent);
        for _ in 0..2 {
            telegram_ingress::release_waiting_choices(&app).await;
        }
        let [item] = &given(&driver, B)[..] else {
            panic!("not handed once");
        };
        assert_eq!(item.payload["files"][0]["sha256"], sha);
    }
}

/// The decision sees one state of the store: a maintenance neither begins nor
/// ends while it looks. One that is there makes the message wait.
#[tokio::test]
async fn nothing_begins_to_hold_a_conversation_while_it_is_decided() {
    let (app, db, _dir, driver) = general_with_bee(Engine::New);
    let store = &app.shared.store;
    let sent = given_to(&app, B, "go on with it");
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    sql.busy_timeout(std::time::Duration::ZERO).unwrap();
    let hold = "INSERT INTO bot_state(key,value) VALUES('native_writer_hold:100:7','{}')";
    sql.execute(hold, []).unwrap();
    let asked = std::cell::Cell::new(0);
    let decided = store.conversation_choice_decide(100, &sent, B, &|| {
        asked.set(asked.get() + 1);
        let ends = sql.execute(
            "DELETE FROM bot_state WHERE key LIKE 'native_writer_hold:%'",
            [],
        );
        assert!(ends.is_err(), "the hold ended while it was decided");
        Ok(false)
    });
    use crate::store::ChoiceDecision::Waits;
    assert!(matches!(decided, Ok(Waits(None))), "{decided:?}");
    assert_eq!(asked.get(), 1);
    telegram_ingress::release_waiting_choices(&app).await;
    assert!(given(&driver, B).is_empty());
    sql.execute(
        "DELETE FROM bot_state WHERE key LIKE 'native_writer_hold:%'",
        [],
    )
    .unwrap();
    telegram_ingress::release_waiting_choices(&app).await;
    assert_eq!(given(&driver, B).len(), 1);
}

/// What waits can be withdrawn by its person, also while the conversation takes
/// nothing: it never goes then. Asked again it is the same, and what went is not
/// said to be withdrawn.
#[tokio::test]
async fn a_message_that_waits_is_withdrawn_by_its_person() {
    let (app, db, _dir, driver) = general_with_bee(Engine::New);
    let went = given_to(&app, B, "this one goes");
    routing::dispatch(&app, &went, 100).await.unwrap();
    let (first, second) = (given_to(&app, B, "not this"), given_to(&app, B, "nor this"));
    let elsewhere = json!({"source": selected(&app, B)["source"], "revision": "0".repeat(64)});
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    let hold = "INSERT INTO bot_state(key,value) VALUES('native_writer_hold:100:7','{}')";
    sql.execute(hold, []).unwrap();
    routing::dispatch(&app, &first, 100).await.unwrap();
    routing::dispatch(&app, &second, 100).await.unwrap();

    // from the page of that conversation, whatever its selection is worth now
    let line = web_submit(&app, "/cancel", elsewhere);
    for _ in 0..2 {
        let taken = conversation_inputs::command_input(&app, 100, &line).await;
        assert_eq!(taken.unwrap()["phase"], "journaled");
    }
    let told = shown(&app);
    let withdrawn: Vec<_> = told.iter().filter(|t| t.contains("Withdrawn")).collect();
    let [said] = withdrawn[..] else {
        panic!("{told:?}");
    };
    assert!(
        said.contains("«not this»") && said.contains("«nor this»"),
        "{said}"
    );
    assert!(!said.contains("this one goes"), "{said}");

    sql.execute(
        "DELETE FROM bot_state WHERE key LIKE 'native_writer_hold:%'",
        [],
    )
    .unwrap();
    for id in [&first, &second] {
        telegram_ingress::release_waiting_choices(&app).await;
        routing::dispatch(&app, id, 100).await.unwrap();
    }
    assert_eq!(given(&driver, B).len(), 1);
    let line = web_submit(&app, "/cancel", Value::Null);
    conversation_inputs::command_input(&app, 100, &line)
        .await
        .unwrap();
    assert!(
        shown(&app)
            .iter()
            .any(|t| t.contains("No message of yours"))
    );
}

/// `/cancel` withdraws of the selected conversation only. A selection that names
/// none is not every conversation: nothing is withdrawn, and they are told.
#[tokio::test]
async fn a_cancel_withdraws_only_of_the_conversation_it_selects() {
    let (app, db, _dir, driver) = general_with_bee(Engine::New);
    let store = &app.shared.store;
    let defaults = &app.shared.session_defaults;
    let other = store.ensure_session(C, 100, defaults).unwrap().id;
    let source = |source: String| json!({"source": source, "revision": "0".repeat(64)});
    let other = source(format!("session:{other}"));
    let card = source(format!("input:{}", uuid::Uuid::now_v7()));
    let question = source(format!("request:{}", "a".repeat(32)));
    let waiting = [given_to(&app, B, "one"), given_to(&app, B, "two")];
    let sql = rusqlite::Connection::open(db.path()).unwrap();
    let hold = "INSERT INTO bot_state(key,value) VALUES('native_writer_hold:100:7','{}')";
    sql.execute(hold, []).unwrap();
    for id in &waiting {
        routing::dispatch(&app, id, 100).await.unwrap();
    }
    let still = || -> i64 {
        let marked = "SELECT COUNT(*) FROM bot_state b JOIN interaction_instructions i
            ON b.key='choice_waits:'||i.id WHERE i.phase='queued'";
        sql.query_row(marked, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(still(), 2);

    let line = web_submit(&app, "/cancel", other.clone());
    conversation_inputs::command_input(&app, 100, &line)
        .await
        .unwrap();
    assert_eq!(still(), 2);
    let told = shown(&app);
    assert!(
        told.iter().any(|t| t.contains("to this conversation")),
        "{told:?}"
    );

    let gone = sql.execute("DELETE FROM sessions WHERE thread_id=?1", [C.thread_id]);
    assert_eq!(gone.unwrap(), 1);
    for selection in [other, card] {
        let line = web_submit(&app, "/cancel", selection);
        let refused = conversation_inputs::command_input(&app, 100, &line).await;
        let refused = format!("{:#}", refused.unwrap_err());
        assert!(refused.contains("nothing was withdrawn"), "{refused}");
        assert_eq!(still(), 2);
    }
    // To a question it is an answer, whatever becomes of it, and no command.
    let line = web_submit(&app, "/cancel", question);
    let _ = conversation_inputs::command_input(&app, 100, &line).await;
    assert_eq!(still(), 2);

    sql.execute(
        "DELETE FROM bot_state WHERE key LIKE 'native_writer_hold:%'",
        [],
    )
    .unwrap();
    for _ in 0..2 {
        telegram_ingress::release_waiting_choices(&app).await;
    }
    assert_eq!(given(&driver, B).len(), 2);
}

/// A goal for the selected topic is a command as any other: it moves nothing.
#[tokio::test]
async fn a_goal_of_the_selected_topic_does_not_begin_its_move() {
    let (mut app, _db, dir, mut driver) = general_with_bee(Engine::Old);
    with_door(&mut app, &dir, false);
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    let cfg = shared.config.interaction.as_mut().unwrap();
    cfg.targets[0].harness = Some(crate::execution::Harness::Claude);
    let being = format!("dm:being:v1:{}", "A".repeat(43));
    cfg.claude_foreground = Some(
        serde_json::from_value(
            json!({"worker_command": ["/bin/false"], "interaction_direct": true,
            "transport": {"command": ["/bin/false"], "timeout_seconds": 5,
                "source": {"kind": "body", "being_ref": being, "embodiment_id": "fixture"}}}),
        )
        .unwrap(),
    );
    driver.may_move(&[key(B)], now() + 60_000).unwrap();
    let send = |text: &str| {
        let line = web_submit(&app, text, selected(&app, B));
        let line = line.replacen("submit ", "submit-human ", 1);
        let app = app.clone();
        async move { conversation_inputs::command_input(&app, 100, &line).await }
    };
    let sent = send("/goal ship it").await.unwrap();
    assert!(sent["routing"]["instruction"].is_string(), "{sent}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(driver.handover(&key(B)).unwrap(), None);
    // A topic moves only at rest, and the goal may still be ending in a slow run.
    let flag = rusqlite::Connection::open(dir.path().join("flag.sqlite")).unwrap();
    let ending = || -> i64 {
        flag.query_row("SELECT COUNT(*) FROM admissions", [], |r| r.get(0))
            .unwrap()
    };
    for _ in 0..200 {
        if app.shared.store.topic_at_rest(B, 100).unwrap() && ending() == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(app.shared.store.topic_at_rest(B, 100).unwrap() && ending() == 0);
    // What they write to it there does.
    send("ship it").await.unwrap();
    assert!(driver.handover(&key(B)).unwrap().is_some());
}

/// `#Topic ...` typed to the general is that topic's, also where the general may
/// move by its next message, and while it moves: it never begins that move, nor
/// waits in its journal.
#[tokio::test]
async fn a_message_for_a_topic_does_not_move_the_general() {
    for (telegram, moving) in [(true, false), (false, false), (true, true), (false, true)] {
        let (mut app, _db, dir, mut driver) = general_on(Engine::Old);
        with_door(&mut app, &dir, telegram);
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        shared.config.interaction.as_mut().unwrap().targets =
            serde_json::from_value(json!([{"name": "Bee", "topic_id": B.thread_id}])).unwrap();
        let store = &app.shared.store;
        let defaults = &app.shared.session_defaults;
        store.ensure_session(B, 100, defaults).unwrap();
        store.set_session_codex_thread(B, "native-bee").unwrap();
        if moving {
            driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
        } else {
            driver.may_move(&[key(A), key(B)], now() + 60_000).unwrap();
        }
        let line = web_submit(&app, "#Bee continue", Value::Null);
        let sent = conversation_inputs::command_input(&app, 100, &line)
            .await
            .unwrap();
        assert_eq!(sent["routing"]["target"], json!(B), "{sent}");
        assert_eq!(driver.journal(&key(A)).unwrap().len(), 0, "{telegram}");
        assert_eq!(driver.handover(&key(A)).unwrap().is_some(), moving);
        assert_eq!(driver.handover(&key(B)).unwrap().is_some(), !moving);
        let of_bee = driver.journal(&key(B)).unwrap();
        assert_eq!(of_bee.len(), usize::from(!moving), "{of_bee:?}");
    }
}

/// A turn that runs here in `A`, and a Codex that writes down which one it was
/// asked to interrupt: where it does.
#[cfg(unix)]
async fn a_turn_runs(f: &mut FailedClip) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let (binary, asked) = (f.dir.path().join("codex"), f.dir.path().join("interrupted"));
    std::fs::write(
        &binary,
        format!(
            r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    said = json.loads(line)
    if said.get("method") == "turn/interrupt":
        open({:?}, "a").write(said["params"]["turnId"])
    if "id" in said:
        print(json.dumps({{"id": said["id"], "result": {{}}}}), flush=True)
"#,
            asked.display().to_string()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::get_mut(&mut f.app.shared).unwrap().codex = CodexRunner::new(binary);
    let store = &f.app.shared.store;
    let request = TurnRequest {
        session_key: A,
        from_user_id: 100,
        prompt: "running".into(),
        runtime_instructions: None,
        attachments: vec![],
        review_mode: None,
        override_search_mode: None,
    };
    let session = store.get_session(A).unwrap().unwrap().id;
    let turn_id = store.record_turn_started(session, &request).unwrap();
    store
        .record_turn_native_thread(turn_id, "native-entry")
        .unwrap();
    let steer = ActiveTurnSteerHandle {
        harness: crate::execution::Harness::Codex,
        turn_id,
        attributed_root: false,
        claude_goal_clear: Default::default(),
        physical_turn: Arc::new(StdMutex::new(Some("this-turn".into()))),
        sender: mpsc::unbounded_channel().0,
        attachments: Arc::new(SteeredFiles::default()),
        controller_hint: None,
        steer_gate: Default::default(),
        steer_modes: Default::default(),
    };
    let workers = f.app.workers.lock().await;
    *workers[&A].steer.lock().unwrap() = Some(steer);
    asked
}

/// A recorded message whose words come while the general moves waits behind what
/// was typed before, for the engine that has the general in the end: also this
/// one again, which then goes on with it. One for a topic that was selected goes
/// there, and an interruption stays one, that ends the turn that runs.
#[cfg(unix)]
#[tokio::test]
async fn a_voice_that_comes_while_the_general_moves_waits_its_turn() {
    #[derive(Debug, PartialEq)]
    enum Says {
        ToTheGeneral,
        ToAGeneralOnClaude,
        ToBee,
        Interrupt,
        InterruptOnClaude,
    }
    let interrupts = |says: &Says| matches!(says, Says::Interrupt | Says::InterruptOnClaude);
    let on_claude =
        |says: &Says| matches!(says, Says::ToAGeneralOnClaude | Says::InterruptOnClaude);
    for says in [
        Says::ToTheGeneral,
        Says::ToAGeneralOnClaude,
        Says::ToBee,
        Says::Interrupt,
        Says::InterruptOnClaude,
    ] {
        let mut f = FailedClip::new(None).await;
        let (go, words) = (
            f.dir.path().join("go"),
            if interrupts(&says) {
                "/interrupt and say this"
            } else {
                "said aloud"
            },
        );
        let script = format!(
            r#"while [ ! -e '{}' ]; do sleep 0.02; done; echo '{{"text":"{words}","final":true}}'"#,
            go.display()
        );
        let shared = Arc::get_mut(&mut f.app.shared).unwrap();
        shared.config.voice = Some(
            serde_json::from_value(json!({"transcriber_label": "fixture",
                "transcription_command": ["/bin/sh", "-c", script, "voice"],
                "transcription_profiles": {"openai-live": {"transcriber_label": "live",
                    "transcription_command": ["/bin/sh", "-c", script, "voice"]}}}))
            .unwrap(),
        );
        let interaction = shared.config.interaction.as_mut().unwrap();
        interaction.targets =
            serde_json::from_value(json!([{"name": "Bee", "topic_id": B.thread_id}])).unwrap();
        if on_claude(&says) {
            interaction.general_harness = Some(crate::execution::Harness::Claude);
            interaction.claude_foreground = Some(
                serde_json::from_value(json!({"interaction_direct": true,
                    "worker_command": ["/bin/false"], "transport": {"command": ["/bin/false"],
                        "source": {"kind": "body", "embodiment_id": "fixture",
                            "being_ref": format!("dm:being:v1:{}", "A".repeat(43))},
                        "timeout_seconds": 5}}))
                .unwrap(),
            );
        }
        let store = &f.app.shared.store;
        let defaults = &f.app.shared.session_defaults;
        store.ensure_session(B, 100, defaults).unwrap();
        store.set_session_codex_thread(B, "native-bee").unwrap();
        let mut here = worker(&f.app, A, true).await.unwrap();
        let interrupted = a_turn_runs(&mut f).await;
        let id = uuid::Uuid::now_v7().to_string();
        std::fs::copy(&f.clip, f.clip.with_file_name(&id)).unwrap();
        let mut clip = json!({"binding": page_binding(&f.app), "id": id, "mime": "audio/wav",
            "audio_sha256": f.request["audio_sha256"]});
        match says {
            Says::ToTheGeneral | Says::ToAGeneralOnClaude => {}
            Says::ToBee => clip["reply"] = selected(&f.app, B),
            Says::Interrupt | Says::InterruptOnClaude => {
                clip["avatar_interrupt"] = json!(true);
                clip["transcription_profile"] = json!("openai-live");
            }
        }
        f.request["id"] = json!(id);
        // Claude has the general for the paired person themself.
        let by = if on_claude(&says) {
            "submit-human"
        } else {
            "submit"
        };
        f.command(format!("voice {by} {clip}")).await.unwrap();
        let move_ = f.driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
        let typed = web_submit(&f.app, "typed first", Value::Null);
        f.command(typed.replacen("submit", by, 1)).await.unwrap();
        std::fs::write(&go, "").unwrap();
        let heard = f.settled().await;
        let journal = f.driver.journal(&key(A)).unwrap();
        let waits: Vec<_> = (journal.iter())
            .map(|i| i.payload["text"].as_str().or(i.payload["op"].as_str()))
            .map(Option::unwrap)
            .collect();
        match says {
            Says::ToTheGeneral | Says::ToAGeneralOnClaude => {
                assert_eq!(waits, ["typed first", words], "{heard}");
            }
            Says::ToBee => assert_eq!(waits, ["typed first"], "{heard}"),
            Says::Interrupt | Says::InterruptOnClaude => {
                assert_eq!(waits, ["typed first", "interrupt", words], "{heard}");
                let mut ended = String::new();
                for _ in 0..200 {
                    ended = std::fs::read_to_string(&interrupted).unwrap_or_default();
                    if !ended.is_empty() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                assert_eq!(ended, "this-turn", "The turn that runs here ends");
            }
        }
        if says == Says::ToBee {
            assert_eq!(heard["routing"]["target"], json!(B), "{heard}");
            continue;
        }
        assert_eq!(heard["phase"], "journaled", "{heard}");
        assert!(queued(&mut here).is_empty(), "Nothing of it begins here");
        f.driver.abort(&move_.id, "test", now()).unwrap();
        telegram_ingress::engine_flag_pass(&f.app).await;
        let after = f.settled().await;
        assert_ne!(after["phase"], "journaled", "It goes on here: {after}");
        let went = queued(&mut here);
        assert!(
            matches!(&went[..], [first, second]
                if first.contains("typed first") && second.contains(words)),
            "{says:?}, each once and in their order: {went:?}, {after}"
        );
        // Given back again, as after a cut, it is not sent twice; and no turn
        // but the one that ran when the person spoke is ever ended.
        telegram_ingress::engine_flag_pass(&f.app).await;
        assert!(queued(&mut here).is_empty());
        let ended = std::fs::read_to_string(&interrupted).unwrap_or_default();
        assert_eq!(ended, if interrupts(&says) { "this-turn" } else { "" });
        assert_eq!(after["voice"], heard["voice"]);
        let left = f.driver.unapplied(Engine::Old).unwrap();
        assert!(left.is_empty(), "{left:?}");
    }
}

/// One that this engine does not admit when it is given back is no return that
/// is done: the person reads once that it was not, and what to do. A cut before
/// that is told gives it back again.
#[cfg(unix)]
#[tokio::test]
async fn a_voice_given_back_that_does_not_go_in_is_told_once() {
    let mut f = FailedClip::new(None).await;
    let script = r#"echo '{"text":"said aloud","final":true}'"#;
    Arc::get_mut(&mut f.app.shared).unwrap().config.voice = Some(
        serde_json::from_value(json!({"transcriber_label": "fixture",
            "transcription_command": ["/bin/sh", "-c", script, "voice"]}))
        .unwrap(),
    );
    let mut here = worker(&f.app, A, true).await.unwrap();
    let id = uuid::Uuid::now_v7().to_string();
    std::fs::copy(&f.clip, f.clip.with_file_name(&id)).unwrap();
    f.request["id"] = json!(id);
    let move_ = f.driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
    let clip = json!({"binding": page_binding(&f.app), "id": id, "mime": "audio/wav",
        "audio_sha256": f.request["audio_sha256"]});
    f.command(format!("voice submit {clip}")).await.unwrap();
    assert_eq!(f.settled().await["phase"], "journaled");
    let conn = rusqlite::Connection::open(f._db.path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER no_queue BEFORE UPDATE ON conversation_inputs WHEN NEW.phase='queued'
         BEGIN SELECT RAISE(ABORT, 'refused'); END;
         CREATE TRIGGER no_answer BEFORE INSERT ON turns
         BEGIN SELECT RAISE(ABORT, 'cut'); END;",
    )
    .unwrap();
    f.driver.abort(&move_.id, "test", now()).unwrap();
    telegram_ingress::engine_flag_pass(&f.app).await;
    let left = f.driver.unapplied(Engine::Old).unwrap();
    assert_eq!(left.len(), 1, "Not told yet, so not done");
    conn.execute_batch("DROP TRIGGER no_answer").unwrap();
    for _ in 0..2 {
        telegram_ingress::engine_flag_pass(&f.app).await;
    }
    assert!(f.driver.unapplied(Engine::Old).unwrap().is_empty());
    let told = shown(&f.app);
    assert!(
        matches!(&told[..], [one] if one.contains("Tell me again")),
        "{told:?}"
    );
    assert!(queued(&mut here).is_empty());
    assert_eq!(f.settled().await["phase"], "retained_unsent");
}

/// With this engine off, one who was told that their topic opens is told once in
/// the app that it does not, when who opens it stopped meanwhile.
#[tokio::test]
async fn who_waits_is_told_in_the_app_that_nobody_opens_the_topic() {
    let (mut app, db, dir, driver) = general_on(Engine::New);
    let store = &app.shared.store;
    let defaults = &app.shared.session_defaults;
    store.ensure_session(B, 100, defaults).unwrap();
    store.set_explicit_session_title(B, "Garden").unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("flag.sqlite")).unwrap();
    // It speaks for itself some moments more.
    let looked = |at: u64| {
        conn.execute(
            "INSERT OR REPLACE INTO meta VALUES('mover_looked_at', ?1)",
            [at.to_string()],
        )
        .unwrap();
    };
    looked(0);
    let lasts = driver.mover_until().unwrap().unwrap();
    looked(now() + 400 - lasts);
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.config.telegram.enabled = false;
    shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
        store: dir.path().join("flag.sqlite"),
        topics: vec!["*".into()],
        cross_engine: false,
        doors: Default::default(),
        new_topic_door: Some("/run/t{thread}/door.sock".into()),
        old_engine_off: true,
        global_stop: None,
        goes_on: Default::default(),
    }))
    .unwrap()
    .into();
    let flag = &app.shared.engine_flag;
    let payload = || json!({"text": "Hello", "author": 100, "client_id": "one"});
    flag.admit(B, EntryPoint::Web, IngressKind::Human, "web:one", payload)
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    // Cut before the app has it, with a mark that it was told: that is no word
    // on it, and it is told when this runs again.
    let marks = rusqlite::Connection::open(db.path()).unwrap();
    let since = flag.nobody_opens_since().unwrap().unwrap();
    marks
        .execute(
            "INSERT INTO unopened_told VALUES(?1,'100:8')",
            [since as i64],
        )
        .unwrap();
    let long_ago = tokio::time::Instant::now().checked_sub(std::time::Duration::from_secs(91));
    for _ in 0..2 {
        unopened::run(&app, 100, None, &mut long_ago.clone())
            .await
            .unwrap();
    }
    let told = shown(&app);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("#Garden: "), "{told:?}");
    assert!(told[0].contains("could not open this Topic"), "{told:?}");
    // Cut after: it was told, whatever else is written down or is not.
    marks.execute("DELETE FROM unopened_told", []).unwrap();
    unopened::run(&app, 100, None, &mut long_ago.clone())
        .await
        .unwrap();
    assert_eq!(shown(&app), told);
}

/// Where nobody answers any more the person is told that and what becomes of
/// what they wrote, in their language and with no promise, once for each
/// message, and no other conversation is named, also where the new engine serves
/// the one it goes on in. What they wrote is kept and never runs.
#[tokio::test]
async fn a_conversation_that_stays_tells_the_truth_and_nothing_of_it_runs_later() {
    use crate::config::HumanRequestLanguage::{En, Es};
    use crate::engine_flag::Route;
    let english = [
        "Nobody answers in this conversation any more. ",
        "it will not be answered",
        "can still be read",
        "write in another of your conversations",
    ];
    let spanish = [
        "ya no contesta nadie. ",
        "no se va a contestar",
        "se puede seguir leyendo",
        "escribí en otra de tus conversaciones",
    ];
    for (language, goes_on, says) in [
        (En, true, english),
        (En, false, english),
        (Es, true, spanish),
        (Es, false, spanish),
    ] {
        let (mut app, db, dir, mut driver) = general_on(Engine::New);
        let store = &app.shared.store;
        let defaults = &app.shared.session_defaults;
        let orchard = SessionKey::new(100, Some(9));
        for (k, title) in [(B, "Garden"), (orchard, "Orchard")] {
            store.ensure_session(k, 100, defaults).unwrap();
            store.set_explicit_session_title(k, title).unwrap();
        }
        let old = key(B).as_str().to_owned();
        driver.say_stays(std::slice::from_ref(&old)).unwrap();
        driver.assign(&key(orchard), Engine::New, now()).unwrap();
        let open = |off: bool| {
            let config = EngineFlagConfig {
                store: dir.path().join("flag.sqlite"),
                topics: vec!["*".into()],
                cross_engine: false,
                doors: Default::default(),
                new_topic_door: Some("/run/t{thread}/door.sock".into()),
                old_engine_off: off,
                global_stop: None,
                goes_on: (goes_on.then(|| (old.clone(), "100:9".to_owned())))
                    .into_iter()
                    .collect(),
            };
            let flag = EngineFlag::open(Some(&config)).unwrap();
            flag.name_store(db.path()).unwrap();
            flag.into()
        };
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        shared.config.telegram.human_request_language = language;
        shared.engine_flag = open(true);
        let writes = |app: &App, id: &str| {
            let payload = || json!({"text": "Hello", "author": 100, "client_id": id});
            let kind = IngressKind::Human;
            let dedup = format!("web:{id}");
            let flag = &app.shared.engine_flag;
            flag.admit(B, EntryPoint::Web, kind, &dedup, payload)
                .unwrap()
        };
        for id in ["one", "two"] {
            assert_eq!(writes(&app, id), Route::Journaled);
            new_core::say_asleep(&app, B, id, None);
        }
        let told = shown(&app);
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told.iter().all(|t| t.contains("#Garden: ")), "{told:?}");
        // All of it, which the list cuts.
        let whole = "SELECT assistant_text FROM turns WHERE prompt LIKE '[answer of the new core%'";
        let conn = rusqlite::Connection::open(db.path()).unwrap();
        let whole: String = conn.query_row(whole, [], |r| r.get(0)).unwrap();
        for part in says {
            assert!(whole.contains(part), "{part}: {whole}");
        }
        for promise in [
            "opening",
            "abriendo",
            "when it opens",
            "cuando abra",
            "new conversation",
            "conversación nueva",
            "Orchard",
        ] {
            assert!(!whole.contains(promise), "{whole}");
        }
        // Both are closed, and nothing of it is opened.
        assert!(driver.journal(&key(B)).unwrap().is_empty());
        for id in ["web:one", "web:two"] {
            assert!(driver.admitted(id).unwrap().is_some(), "and kept");
        }
        // The same one sent again is no other.
        assert_eq!(writes(&app, "two"), Route::Journaled);
        new_core::say_asleep(&app, B, "two", None);
        assert_eq!(shown(&app), told);
        // A Stop has its own answer.
        let order = || json!({"op": "stop", "author": 100, "client_id": "stop"});
        let (flag, kind) = (&app.shared.engine_flag, IngressKind::Control);
        flag.admit(B, EntryPoint::Web, kind, "web:stop", order)
            .unwrap();
        new_core::say_asleep(&app, B, "stop", None);
        let told = shown(&app);
        assert_eq!(told.len(), 3, "{told:?}");
        let stop = told.iter().find_map(|t| {
            t.strip_prefix("#Garden: ")
                .filter(|t| t.contains("mar") || t.starts_with("Nothing"))
        });
        let stop = stop.unwrap_or_else(|| panic!("{told:?}"));
        let nothing = if matches!(language, Es) {
            "Acá no hay nada en marcha"
        } else {
            "Nothing is running here"
        };
        assert!(stop.starts_with(nothing), "{stop}");
        // One that this engine would not say is not one that stays.
        assert!(
            new_core::untold(&app.shared, orchard, 100, |_| true)
                .unwrap()
                .is_none()
        );

        // The old engine again: it answers what comes now, and none of that.
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        shared.engine_flag = open(false);
        assert!(
            new_core::untold(&app.shared, B, 100, |_| true)
                .unwrap()
                .is_none()
        );
        assert!(matches!(writes(&app, "three"), Route::Here(_)));
        assert!(driver.claim(Engine::Old, now(), 9).unwrap().is_empty());
    }
}

/// What the app could not show is not closed: the person is told when this runs
/// again, and then it is.
#[tokio::test]
async fn what_they_wrote_is_closed_only_once_they_were_told() {
    let (mut app, db, dir, driver) = general_on(Engine::New);
    let store = &app.shared.store;
    let defaults = &app.shared.session_defaults;
    store.ensure_session(B, 100, defaults).unwrap();
    driver.say_stays(&[key(B).as_str().to_owned()]).unwrap();
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.config.telegram.enabled = false;
    shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
        store: dir.path().join("flag.sqlite"),
        topics: vec!["*".into()],
        cross_engine: false,
        doors: Default::default(),
        new_topic_door: Some("/run/t{thread}/door.sock".into()),
        old_engine_off: true,
        global_stop: None,
        goes_on: Default::default(),
    }))
    .unwrap()
    .into();
    let payload = || json!({"text": "Hello", "author": 100, "client_id": "one"});
    let flag = &app.shared.engine_flag;
    flag.name_store(db.path()).unwrap();
    flag.admit(B, EntryPoint::Web, IngressKind::Human, "web:one", payload)
        .unwrap();
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON integrator_stream BEGIN SELECT RAISE(FAIL, 'full'); END",
    )
    .unwrap();
    new_core::say_asleep(&app, B, "one", None);
    assert_eq!(driver.held(100).unwrap().len(), 1, "nobody told them");
    conn.execute_batch("DROP TRIGGER full").unwrap();
    // It came long ago: whoever took it is not about to say it.
    rusqlite::Connection::open(dir.path().join("flag.sqlite"))
        .unwrap()
        .execute("UPDATE journal SET at = at - 61000", [])
        .unwrap();
    for _ in 0..2 {
        telegram_ingress::tell_those_that_stay(&app).await.unwrap();
    }
    let told = shown(&app);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Nobody answers"), "{told:?}");
    assert!(driver.held(100).unwrap().is_empty());
}

/// A file of a message of the app, as the Gateway keeps it.
fn kept_file(app: &App, dir: &TempDir) -> crate::files::FileReference {
    let download = dir.path().join("plan.pdf");
    std::fs::write(&download, b"%PDF-1.4\nfixture\n%%EOF").unwrap();
    crate::files::retain_downloads(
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
    .remove(0)
}

/// Bee, that stays, and Cow too, on a host with Telegram and the app.
struct Staying {
    app: App,
    db: NamedTempFile,
    dir: TempDir,
    driver: FlagStore,
    api: (String, Arc<StdMutex<Vec<String>>>),
}

const COW: SessionKey = SessionKey {
    chat_id: 100,
    thread_id: 9,
};

impl Staying {
    async fn new() -> Self {
        let (app, db, dir, driver) = general_with_bee(Engine::Old);
        app.shared
            .store
            .ensure_session(COW, 100, &app.shared.session_defaults)
            .unwrap();
        driver
            .say_stays(&[B, COW].map(|k| key(k).as_str().to_owned()))
            .unwrap();
        let api = telegram_stub().await;
        let mut one = Self {
            app,
            db,
            dir,
            driver,
            api,
        };
        one.starts(true);
        one
    }

    /// The Gateway starts again, and each surface works or does not.
    fn starts(&mut self, serves: bool) {
        let shared = Arc::get_mut(&mut self.app.shared).unwrap();
        shared.config.telegram.human_request_language = crate::config::HumanRequestLanguage::En;
        let nowhere = "http://127.0.0.1:1".to_owned();
        let api = if serves { self.api.0.clone() } else { nowhere };
        shared.telegram = crate::telegram::TelegramClient::new("t".into(), api);
        shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
            store: self.dir.path().join("flag.sqlite"),
            topics: vec!["*".into()],
            cross_engine: false,
            doors: Default::default(),
            new_topic_door: None,
            old_engine_off: true,
            global_stop: None,
            goes_on: Default::default(),
        }))
        .unwrap()
        .into();
        shared.engine_flag.name_store(self.db.path()).unwrap();
        self.app_serves(serves);
    }

    fn app_serves(&self, serves: bool) {
        let sql = if serves {
            "DROP TRIGGER IF EXISTS full"
        } else {
            "CREATE TRIGGER IF NOT EXISTS full BEFORE INSERT ON turns WHEN NEW.prompt LIKE '[answer of the new core%' BEGIN SELECT RAISE(FAIL, 'full'); END"
        };
        let conn = rusqlite::Connection::open(self.db.path()).unwrap();
        conn.execute_batch(sql).unwrap();
    }

    fn flag_sql(&self, sql: &str) {
        flag_db(&self.dir).execute_batch(sql).unwrap();
    }

    async fn telegram(&self, k: SessionKey, id: i64, text: &str) {
        let update = serde_json::from_value(tg_update(k, id, text)).unwrap();
        telegram_ingress::run_journaled_update(&self.app, update).await;
    }

    async fn in_app(&self, text: &str) {
        let line = web_submit(&self.app, &format!("#Bee {text}"), Value::Null);
        conversation_inputs::command_input(&self.app, 100, &line)
            .await
            .unwrap();
        // Words go to the topic on a task of their own.
        for _ in 0..100 {
            if flag_db(&self.dir)
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM journal UNION ALL SELECT 1 FROM told)",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    /// What was said in Telegram, and in the app.
    fn said(&self) -> (Vec<String>, Vec<String>) {
        let calls = self.api.1.lock().unwrap();
        let sent = calls.iter().filter_map(|c| c.strip_prefix("sendMessage "));
        let text = |c: &str| serde_json::from_str::<Value>(c).unwrap()["text"].to_string();
        (sent.map(text).collect(), shown(&self.app))
    }

    fn counts(&self) -> (usize, usize) {
        let (telegram, app) = self.said();
        (telegram.len(), app.len())
    }

    /// Where it says that each one was told, and the id of its notice.
    fn closed(&self) -> Vec<(String, String)> {
        let conn = flag_db(&self.dir);
        let mut read = conn
            .prepare("SELECT address, 'stays-' || seq FROM told ORDER BY address, seq")
            .unwrap();
        let rows = read.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.map(Result::unwrap).collect()
    }

    fn surfaces(&self) -> Vec<String> {
        self.closed().into_iter().map(|(at, _)| at).collect()
    }

    /// The ids of the notices that the app shows.
    fn notices(&self) -> Vec<String> {
        let conn = rusqlite::Connection::open(self.db.path()).unwrap();
        let mut read = conn
            .prepare(
                "SELECT substr(item_id, instr(item_id, 'stays-')) FROM interaction_native_messages
                 WHERE item_id LIKE 'newcore:%:stays-%'",
            )
            .unwrap();
        let rows = read.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    fn waits(&self, k: SessionKey) -> usize {
        self.driver.journal(&key(k)).unwrap().len()
    }

    /// The pass that tells who was not told, once whoever took it is not about to.
    async fn pass(&self) {
        self.flag_sql("UPDATE journal SET at = at - 61000");
        self.tells().await;
    }

    async fn tells(&self) {
        telegram_ingress::tell_those_that_stay(&self.app)
            .await
            .unwrap();
    }
}

/// How long the limiter holds after a refusal that says one second.
const REFUSED: std::time::Duration = std::time::Duration::from_millis(2_100);

/// SabioAstra on #2147, 1: a notice that Telegram did not take was not told. It
/// waits, is offered again once the time that Telegram gave is over, so many
/// times, and then it stays where whoever operates sees it. Once Telegram took
/// it, it is not said again while its record cannot be written.
#[tokio::test]
async fn a_notice_that_telegram_refuses_waits_and_is_offered_again_so_many_times() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let refuses = Arc::new(AtomicUsize::new(1));
    let mut x = Staying::new().await;
    x.api = telegram_that_refuses(refuses.clone()).await;
    x.starts(true);
    let refused = |x: &Staying| {
        let calls = x.api.1.lock().unwrap();
        calls.iter().filter(|c| c.starts_with("refused ")).count()
    };
    x.telegram(B, 5, "Hello").await;
    x.tells().await;
    assert_eq!((refused(&x), x.waits(B), x.counts()), (1, 1, (0, 0)));
    // Not before its time.
    x.tells().await;
    assert_eq!((refused(&x), x.waits(B), x.counts()), (1, 1, (0, 0)));
    tokio::time::sleep(REFUSED).await;
    x.tells().await;
    assert_eq!((refused(&x), x.waits(B), x.counts()), (1, 0, (1, 0)));

    refuses.store(99, SeqCst);
    x.telegram(B, 6, "And now?").await;
    for _ in 0..5 {
        x.tells().await;
        tokio::time::sleep(REFUSED).await;
    }
    assert_eq!((refused(&x), x.waits(B), x.counts()), (4, 1, (1, 0)));
    assert_eq!(x.driver.held(100).unwrap().len(), 1, "it is seen");
    // Another one is offered, and a restart offers this one too.
    refuses.store(0, SeqCst);
    x.telegram(COW, 7, "Hi").await;
    x.tells().await;
    assert_eq!((x.waits(COW), x.waits(B), x.counts()), (0, 1, (2, 0)));
    x.starts(true);
    x.flag_sql("CREATE TRIGGER cut BEFORE INSERT ON told BEGIN SELECT RAISE(FAIL, 'cut'); END");
    let id = format!("stays-{}", x.driver.journal(&key(B)).unwrap()[0].seq);
    let flag = &x.app.shared.engine_flag;
    for _ in 0..2 {
        x.tells().await;
        assert_eq!((x.waits(B), x.counts()), (1, (3, 0)), "said once");
        flag.tried_to_tell(&id, Some(Default::default()));
    }
    x.flag_sql("DROP TRIGGER cut");
    x.tells().await;
    assert_eq!((x.waits(B), x.counts()), (0, (3, 0)));
}

/// SabioAstra on #2147, 2: while Telegram takes nothing for some time, whoever
/// receives a message and the pass do not both wait to say the same.
#[tokio::test]
async fn a_notice_that_waits_for_telegram_is_said_once() {
    let mut x = Staying::new().await;
    x.api = telegram_that_refuses(Arc::new(1.into())).await;
    x.starts(true);
    // Something else of this Gateway is refused: nothing goes for a while.
    x.app.send_plain_status(100, None, "Other").await.unwrap();
    let recovers = async {
        while x.waits(B) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        x.pass().await;
    };
    tokio::join!(x.telegram(B, 5, "Hello"), recovers);
    tokio::time::sleep(REFUSED).await;
    x.pass().await;
    assert_eq!((x.waits(B), x.counts()), (0, (1, 0)));
}

/// Each thing they sent, words and controls, is told where they sent it. If it
/// cannot be, it waits, holds no other one, and is told after a restart.
#[tokio::test]
async fn whatever_they_sent_is_told_after_a_failure_and_a_restart() {
    let (words, stop) = ("Nobody answers in this conversation", "Nothing is running");
    for (telegram, text, says) in [
        (true, "Hello", words),
        (true, "/resume", words),
        (true, "/status", words),
        (true, "a button", words),
        (true, "/stop", stop),
        (false, "Hello", words),
        (false, "/resume", words),
        (false, "/stop", stop),
    ] {
        let case = format!("{telegram} {text}");
        let mut x = Staying::new().await;
        x.starts(false);
        if text == "a button" {
            let mut press = tg_update(B, 5, "Which?");
            let message = press["message"].take();
            press["callback_query"] =
                json!({"id": "p", "from": message["from"], "message": message, "data": "x"});
            let press = serde_json::from_value(press).unwrap();
            telegram_ingress::run_journaled_update(&x.app, press).await;
        } else if telegram {
            x.telegram(B, 5, text).await;
        } else {
            x.in_app(text).await;
        }
        assert_eq!((x.waits(B), x.counts()), (1, (0, 0)), "{case}");
        x.pass().await;
        assert_eq!((x.waits(B), x.counts()), (1, (0, 0)), "{case}");
        let id = format!("stays-{}", x.driver.journal(&key(B)).unwrap()[0].seq);
        let flag = &x.app.shared.engine_flag;
        assert!(!flag.may_tell_again(&id), "{case}: not at each pass");
        flag.tried_to_tell(&id, None);
        // Another conversation, on the surface that works, is told meanwhile.
        let other = json!({"text": "Hi", "author": 100, "client_id": "cow"});
        let (flag, tg) = (&x.app.shared.engine_flag, tg_update(COW, 6, "Hi"));
        if telegram {
            x.app_serves(true);
            flag.admit(COW, EntryPoint::Web, IngressKind::Human, "web:cow", || {
                other
            })
        } else {
            let api = x.api.0.clone();
            let shared = Arc::get_mut(&mut x.app.shared).unwrap();
            shared.telegram = crate::telegram::TelegramClient::new("t".into(), api);
            let flag = &shared.engine_flag;
            flag.admit(COW, EntryPoint::Telegram, IngressKind::Human, "tg:6", || tg)
        }
        .unwrap();
        // Bee is due again too, and fails again before Cow.
        x.pass().await;
        let one = if telegram { (0, 1) } else { (1, 0) };
        assert_eq!(
            (x.waits(B), x.waits(COW), x.counts()),
            (1, 0, one),
            "{case}"
        );

        x.starts(true);
        for _ in 0..2 {
            x.pass().await;
        }
        assert_eq!((x.waits(B), x.counts()), (0, (1, 1)), "{case}");
        let (there, here) = x.said();
        let told = if telegram { &there } else { &here };
        assert!(told[0].contains(says), "{case}: {told:?}");
        // The old engine again: none of it.
        x.driver.old_engine_off(false).unwrap();
        assert!(x.driver.claim(Engine::Old, now(), 9).unwrap().is_empty());
    }
}

/// Each message has its own notice, where it was written, however close they come.
#[tokio::test]
async fn each_message_has_its_own_notice_where_it_was_written() {
    let x = Staying::new().await;
    for n in 1..=2 {
        x.telegram(B, 10 + n as i64, "Hello").await;
        assert_eq!(x.waits(B), 1, "whoever receives it says nothing");
        // At once: it did not wait for a while.
        x.tells().await;
        x.in_app("Hello").await;
        assert_eq!((x.waits(B), x.counts()), (0, (n, n)));
    }
    let (telegram, app) = ("telegram", "web:100:7");
    assert_eq!(x.surfaces(), [telegram, telegram, app, app]);
}

/// Whatever was cut of the first notice, and whether the second message comes
/// before the recovery or after it, each message has its own notice, and one.
/// Only what Telegram has and is not recorded is said again there.
#[tokio::test]
async fn a_cut_leaves_each_message_with_its_own_notice() {
    for telegram in [true, false] {
        for cut in ["before it is shown", "before it is recorded", "after"] {
            for recovers_first in [true, false] {
                let case = format!("{telegram} {cut} {recovers_first}");
                let mut x = Staying::new().await;
                match cut {
                    "before it is shown" => x.starts(false),
                    "before it is recorded" => x.flag_sql(
                        "CREATE TRIGGER cut BEFORE INSERT ON told BEGIN SELECT RAISE(FAIL, 'cut'); END",
                    ),
                    _ => {}
                }
                let says = async |x: &Staying, id: i64| {
                    if telegram {
                        x.telegram(B, id, "Hello").await;
                        x.pass().await;
                    } else {
                        x.in_app("Hello").await;
                    }
                };
                says(&x, 5).await;
                assert_eq!(x.waits(B), usize::from(cut != "after"), "{case}");
                x.flag_sql("DROP TRIGGER IF EXISTS cut");
                x.starts(true);
                if recovers_first {
                    x.pass().await;
                }
                says(&x, 6).await;
                for _ in 0..2 {
                    x.pass().await;
                }
                let said = if telegram {
                    let again = usize::from(cut == "before it is recorded");
                    (2 + again, 0)
                } else {
                    let ids: Vec<_> = x.closed().into_iter().map(|(_, id)| id).collect();
                    let mut shown = x.notices();
                    shown.sort();
                    assert_eq!(shown, ids, "{case}");
                    (0, 2)
                };
                assert_eq!((x.waits(B), x.counts()), (0, said), "{case}");
                assert_eq!(x.surfaces().len(), 2, "{case}");
            }
        }
    }
}

/// What they wrote in Telegram is told in the app when Telegram is switched off
/// at the restart, and it is recorded as the app's: also after a cut, and with
/// Telegram on again, which does not say it a second time.
#[tokio::test]
async fn a_notice_is_of_the_surface_that_showed_it() {
    for cut in [false, true] {
        let mut x = Staying::new().await;
        x.starts(false);
        x.telegram(B, 5, "Hello").await;
        assert_eq!((x.waits(B), x.counts()), (1, (0, 0)));
        x.starts(true);
        let telegram = |x: &mut Staying, on: bool| {
            let shared = Arc::get_mut(&mut x.app.shared).unwrap();
            shared.config.telegram.enabled = on;
        };
        telegram(&mut x, false);
        if cut {
            x.flag_sql(
                "CREATE TRIGGER cut BEFORE INSERT ON told BEGIN SELECT RAISE(FAIL, 'cut'); END",
            );
        }
        x.pass().await;
        assert_eq!((x.waits(B), x.counts()), (usize::from(cut), (0, 1)));
        x.flag_sql("DROP TRIGGER IF EXISTS cut");
        x.starts(true);
        telegram(&mut x, true);
        x.pass().await;
        assert_eq!((x.waits(B), x.counts()), (0, (0, 1)), "{cut}");
        assert_eq!(x.surfaces(), ["web:"], "{cut}");
    }
}

/// What they wrote for a conversation that a Stop holds waits for its end. Once
/// nobody answers there that never comes: they are told so, also of what waited
/// from before, and are promised nothing.
#[tokio::test]
async fn what_waits_for_a_conversation_that_stays_is_told_the_truth() {
    let x = Staying::new().await;
    // Both chosen before the Stop: one that is held cannot be chosen.
    let [before, after] = ["before", "after"].map(|text| given_to(&x.app, B, text));
    let sql = rusqlite::Connection::open(x.db.path()).unwrap();
    let target = json!({"scope": "topic", "targets": [{"key": B}]});
    sql.execute(
        "INSERT INTO stop_operations(id,human,nonce,phase,document)
         VALUES('stop',100,'one','stopped',?1)",
        [target.to_string()],
    )
    .unwrap();
    let said = |of: &str| {
        let told = shown(&x.app);
        told.iter().filter(|t| t.contains(of)).count()
    };
    // It does not stay yet.
    x.driver.say_stays(&[]).unwrap();
    routing::dispatch(&x.app, &before, 100).await.unwrap();
    assert_eq!((said("is held for now"), x.waits(B)), (1, 0));

    x.driver.say_stays(&[key(B).as_str().to_owned()]).unwrap();
    routing::dispatch(&x.app, &after, 100).await.unwrap();
    telegram_ingress::release_waiting_choices(&x.app).await;
    // Each has its own notice.
    assert_eq!((said("is held for now"), said("Nobody answers")), (1, 2));
    assert_eq!(x.waits(B), 0);
    for id in [&before, &after] {
        let dedup = format!("instruction:{id}");
        assert!(x.driver.admitted(&dedup).unwrap().is_some(), "it is kept");
    }
    telegram_ingress::release_waiting_choices(&x.app).await;
    let store = &x.app.shared.store;
    let none = store.conversation_choices_freed(&|_| Ok(true)).unwrap();
    assert!(none.is_empty(), "{none:?}");
}

/// A cut after they were told and before it is closed: it is closed later, and
/// never without a word. In the app it is not said again.
#[tokio::test]
async fn a_cut_after_the_notice_closes_nothing_in_silence() {
    let mut x = Staying::new().await;
    x.flag_sql("CREATE TRIGGER cut BEFORE INSERT ON told BEGIN SELECT RAISE(FAIL, 'cut'); END");
    x.telegram(B, 5, "Hello").await;
    x.tells().await;
    x.in_app("Hello").await;
    assert_eq!((x.waits(B), x.counts()), (2, (1, 1)));
    x.flag_sql("DROP TRIGGER cut");
    x.starts(true);
    // Also if it would say it in other words now.
    let shared = Arc::get_mut(&mut x.app.shared).unwrap();
    shared.config.telegram.human_request_language = crate::config::HumanRequestLanguage::Es;
    for _ in 0..2 {
        x.pass().await;
    }
    assert_eq!((x.waits(B), x.counts()), (0, (2, 1)));
    // Their words are where they always were, whatever becomes of that row.
    x.flag_sql("DELETE FROM told");
    let conn = rusqlite::Connection::open(x.db.path()).unwrap();
    let read = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        read("SELECT count(*) FROM interaction_sources WHERE doc LIKE '%Hello%'"),
        1
    );
}

/// The general, too, with the files of the message as the new engine reads them.
#[tokio::test]
async fn a_message_from_the_app_begins_the_move_of_the_general() {
    let (mut app, _db, dir, mut driver) = general_on(Engine::Old);
    with_door(&mut app, &dir, false);
    let file = kept_file(&app, &dir);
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

/// SabioAstra on #1788: what comes with a file is content, whatever it says and
/// whoever has the general by then. It waits in the journal with its file: words
/// alone would be an order there.
#[tokio::test]
async fn words_like_an_order_keep_their_file_when_they_wait_in_the_journal() {
    for asleep in [false, true] {
        let (mut app, _db, dir, mut driver) = general_on(Engine::Old);
        with_door(&mut app, &dir, true);
        let file = kept_file(&app, &dir);
        if asleep {
            let shared = Arc::get_mut(&mut app.shared).unwrap();
            shared.engine_flag = EngineFlag::open(Some(&EngineFlagConfig {
                store: dir.path().join("flag.sqlite"),
                topics: vec!["*".into()],
                cross_engine: false,
                doors: Default::default(),
                new_topic_door: None,
                old_engine_off: true,
                global_stop: None,
                goes_on: Default::default(),
            }))
            .unwrap()
            .into();
        } else {
            driver.begin(&key(A), Engine::New, now(), 60_000).unwrap();
        }
        let id = uuid::Uuid::now_v7().to_string();
        let request = json!({"binding": page_binding(&app), "id": id, "text": "/interrupt",
            "files": [file], "given_ago_ms": 60_000});
        let answer = conversation_inputs::command_input(&app, 100, &format!("submit {request}"))
            .await
            .unwrap();
        assert_eq!(answer["phase"], "journaled", "{answer}");
        let [item] = &driver.journal(&key(A)).unwrap()[..] else {
            panic!("not journaled once");
        };
        assert_eq!(item.kind, IngressKind::Human);
        assert_eq!(
            item.payload["files"][0]["name"], "plan.pdf",
            "asleep: {asleep}"
        );
        assert!(item.payload["files"][0]["sha256"].is_string());
    }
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
