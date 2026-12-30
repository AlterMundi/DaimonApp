//! Telegram takes what a conversation owes through the owner socket, with the
//! Bot API played by a local server.
use super::*;
use crate::{
    app::engine_flag_admission_tests::flagged_app,
    engine_flag::now,
    tele_daimon::delivery::Receiver,
    telegram::{TelegramClient, tests::serve_api},
};
use daimon_client::delivery::{File, Message, Stage};
use daimon_engine_flag::{FlagStore, OutState};
use std::path::PathBuf;

const HERE: &str = "100:7";

/// The Gateway's owner socket, and the store as an entry has it.
async fn served() -> (tempfile::TempDir, PathBuf, FlagStore, impl Drop) {
    let (mut app, db, dir, store) = flagged_app();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = dir.path().join("owner.sock");
    Arc::get_mut(&mut app.shared)
        .unwrap()
        .config
        .session_control = Some(crate::config::SessionControlConfig {
        socket_path: socket.clone(),
        human_id: 100,
    });
    super::super::stopping::start_control_socket(app, None)
        .await
        .unwrap();
    (dir, socket, store, db.into_temp_path())
}

fn says(id: &str, said: &Said) -> OutItem {
    let latest = matches!(said, Said::Live { .. } | Said::Stage { .. } | Said::Working);
    OutItem {
        conversation: ConversationKey::new(HERE),
        id: id.into(),
        client: "telegram".into(),
        kind: said.kind().into(),
        place: HERE.into(),
        slot: latest.then(|| said.kind().into()),
        expires_at: matches!(said, Said::Working).then(|| now() + 5_000),
        document: serde_json::to_value(said).unwrap(),
    }
}

/// What became of an item, once it is known.
async fn became(store: &FlagStore, id: &str) -> Outcome {
    let here = ConversationKey::new(HERE);
    for _ in 0..2_000 {
        if let Some(OutState::Settled(outcome)) = store.out_state(&here, id).unwrap() {
            return outcome;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("nothing is known of {id}");
}

fn published(receipt: &str) -> Outcome {
    Outcome::Published {
        receipt: receipt.into(),
    }
}

fn failure(outcome: &Outcome) -> Option<Failed> {
    match outcome {
        Outcome::Failed { failure, .. } => Some(*failure),
        _ => None,
    }
}

#[tokio::test]
async fn telegram_shows_what_a_conversation_owes_and_answers_for_it() {
    let (dir, socket, mut store, _db) = served().await;
    let ok = |result: Value| (200, json!({"ok": true, "result": result}));
    let sent = |id: i64| {
        ok(
            json!({"message_id": id, "date": 0, "chat": {"id": 100, "type": "private"},
            "message_thread_id": 7}),
        )
    };
    let no = |status: u16, why: &str| {
        let body = json!({"ok": false, "error_code": status, "description": why,
            "parameters": {"retry_after": 1}});
        (status, body)
    };
    let (api, telegram) = serve_api(vec![
        sent(41),
        sent(41),
        no(400, "Bad Request: message is not modified"),
        no(400, "Bad Request: message to edit not found"),
        no(400, "Bad Request: PHOTO_INVALID_DIMENSIONS"),
        sent(42),
        ok(json!(true)),
        no(429, "Too Many Requests: retry after 1"),
        ok(json!(true)),
        no(500, "Internal Server Error"),
    ]);
    let client = TelegramClient::new("token".into(), api);
    let mut receiver = Receiver::new(&socket, &client);
    let running = tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(120), receiver.run()).await;
    });

    let message = Message {
        text: "<b>as it is</b>".into(),
        answers: Some("7".into()),
        ..Message::default()
    };
    store
        .put_out(&says("m", &Said::Message(message)), now())
        .unwrap();
    assert_eq!(became(&store, "m").await, published("41"));
    let live = |text: &str| Said::Live {
        receipt: "41".into(),
        text: Some(text.into()),
    };
    store.put_out(&says("l1", &live("more")), now()).unwrap();
    assert_eq!(became(&store, "l1").await, published("41"));
    store.put_out(&says("l2", &live("more")), now()).unwrap();
    assert_eq!(
        became(&store, "l2").await,
        published("41"),
        "it says so already"
    );
    store.put_out(&says("l3", &live("again")), now()).unwrap();
    assert_eq!(failure(&became(&store, "l3").await), Some(Failed::Gone));
    // One that this conversation did not show here never leaves the Gateway.
    let other = Said::Live {
        receipt: "9".into(),
        text: None,
    };
    store.put_out(&says("l4", &other), now()).unwrap();
    assert_eq!(failure(&became(&store, "l4").await), Some(Failed::Refused));

    let bytes = b"not a picture";
    let sha256 =
        daimon_engine_flag::stage_gateway_file(&dir.path().join("flag.sqlite"), bytes).unwrap();
    let file = File {
        name: "a.png".into(),
        media_type: "image/png".into(),
        bytes: bytes.len() as u64,
        sha256,
        answers: None,
    };
    store
        .put_out(&says("f", &Said::File(file.clone())), now())
        .unwrap();
    assert_eq!(became(&store, "f").await, published("42"), "as a document");
    let lost = File {
        sha256: "0".repeat(64),
        ..file
    };
    store
        .put_out(&says("f2", &Said::File(lost)), now())
        .unwrap();
    assert_eq!(failure(&became(&store, "f2").await), Some(Failed::Refused));

    let stage = Said::Stage {
        original: "7".into(),
        stage: Stage::Received,
    };
    store.put_out(&says("s", &stage), now()).unwrap();
    assert_eq!(became(&store, "s").await, published(""));
    store
        .put_out(&says("m2", &Said::Message(Message::default())), now())
        .unwrap();
    let later = became(&store, "m2").await;
    assert!(
        matches!(
            later,
            Outcome::Failed {
                failure: Failed::Later,
                retry_after_ms: Some(1000),
                ..
            }
        ),
        "{later:?}"
    );
    store.put_out(&says("w", &Said::Working), now()).unwrap();
    store
        .put_out(&says("m3", &Said::Message(Message::default())), now())
        .unwrap();
    assert!(matches!(
        became(&store, "m3").await,
        Outcome::Uncertain { .. }
    ));
    running.abort();

    let asked = telegram.join().unwrap();
    let methods: Vec<&str> = (asked.iter())
        .map(|(line, _)| line.split(['/', ' ']).nth(3).unwrap_or_default())
        .collect();
    let expected = [
        "sendMessage",
        "editMessageText",
        "editMessageText",
        "editMessageText",
        "sendPhoto",
        "sendDocument",
        "setMessageReaction",
        "sendMessage",
        "sendChatAction",
        "sendMessage",
    ];
    assert_eq!(methods, expected);
    let first = &asked[0].1;
    assert_eq!(first["text"], "<b>as it is</b>");
    assert_eq!(first["message_thread_id"], 7);
    assert_eq!(first["reply_parameters"]["message_id"], 7);
    assert!(first.get("parse_mode").is_none(), "no markup of its own");
}

#[tokio::test]
async fn a_run_that_was_replaced_takes_nothing_and_says_why() {
    let (_dir, socket, mut store, _db) = served().await;
    let ask = async |operation: &str, body: Value| {
        let mut frame = body;
        frame["api"] = json!(GATEWAY_CLIENT_API);
        frame["operation"] = json!(operation);
        crate::control_client::request(&socket, json!({"gateway_client": frame}))
            .await
            .unwrap()
    };
    let run =
        |run: &str| json!({"client": "telegram", "run": run, "kinds": ["message"], "in_hand": []});
    assert_eq!(ask(operation::NEXT, run("a")).await["reason"], REPLACED);
    assert_eq!(ask(operation::OPEN, run("a")).await["ok"], true);
    assert_eq!(ask(operation::NEXT, run("a")).await["item"], Value::Null);
    assert_eq!(ask(operation::OPEN, run("b")).await["ok"], true);
    store
        .put_out(&says("m", &Said::Message(Message::default())), now())
        .unwrap();
    assert_eq!(ask(operation::NEXT, run("a")).await["reason"], REPLACED);
    let given = ask(operation::NEXT, run("b")).await;
    assert_eq!(
        (
            given["item"]["id"].as_str(),
            given["item"]["answered"].as_bool()
        ),
        (Some("m"), Some(true))
    );
    let mut other = run("b");
    other["client"] = json!("web");
    assert_eq!(
        ask(operation::OPEN, other).await["reason"],
        "unsupported_client"
    );
    assert_eq!(
        ask("delivery.other", run("b")).await["reason"],
        "unsupported_operation"
    );
}
