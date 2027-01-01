//! Telegram takes what a conversation owes through the owner socket, with the
//! Bot API played by a local server.
use super::*;
use crate::{
    app::engine_flag_admission_tests::flagged_app,
    engine_flag::now,
    tele_daimon::delivery::Receiver,
    telegram::{TelegramClient, tests::serve_api},
};
use daimon_client::delivery::{File, Message, Part, Reads, Stage, Stretch, Words};
use daimon_engine_flag::{ConversationKey, FlagStore, OutState};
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

fn bare(text: &str) -> Words {
    Words {
        text: text.into(),
        made_of: Vec::new(),
    }
}

fn stretch(end: usize, reads: Reads) -> Stretch {
    Stretch { end, reads }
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
        words: bare("<b>as it is</b>"),
        answers: Some("7".into()),
        ..Message::default()
    };
    store
        .put_out(&says("m", &Said::Message(message)), now())
        .unwrap();
    assert_eq!(became(&store, "m").await, published("41"));
    let live = |text: &str| Said::Live {
        receipt: "41".into(),
        words: Some(bare(text)),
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
        words: None,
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
    assert_eq!(ask(operation::NEXT, run("a")).await["reason"], NOT_OPEN);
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

/// A Gateway that answers each request with the next of these: a refusal, or a
/// yes with nothing to show. After the last one it answers nobody. It gives
/// what it was asked.
async fn played(
    socket: &std::path::Path,
    answers: Vec<Option<&'static str>>,
) -> tokio::sync::mpsc::UnboundedReceiver<String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = crate::control_client::bind_owner(socket).await.unwrap();
    let (tell, asked) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let (mut answers, mut open) = (answers.into_iter(), Vec::new());
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            let operation = request["gateway_client"]["operation"].as_str().unwrap();
            tell.send(operation.to_owned()).unwrap();
            let Some(answer) = answers.next() else {
                open.push(stream);
                continue;
            };
            let answer = json!({"schema": GATEWAY_CLIENT_API, "ok": answer.is_none(),
                "reason": answer, "item": null});
            let line = format!("{answer}\n");
            stream.write_all(line.as_bytes()).await.unwrap();
        }
    });
    asked
}

fn private() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

/// The poll of Telegram runs beside this: whatever the Gateway answers, it goes on.
#[tokio::test]
async fn no_refusal_ends_what_takes_deliveries() {
    let dir = private();
    let socket = dir.path().join("owner.sock");
    let earlier = Some("unsupported_operation");
    // A Gateway goes back to a release without deliveries while they are
    // taken, the next one has them, and then another run takes the place.
    let answers = vec![None, None, earlier, earlier, None, None, Some(REPLACED)];
    let mut asked = played(&socket, answers).await;
    let client = TelegramClient::new("token".into(), "http://127.0.0.1:9".into());
    let mut receiver = Receiver::new(&socket, &client);
    let seen = async {
        let mut all = Vec::new();
        while all.len() < 7 {
            all.push(asked.recv().await.unwrap());
        }
        // This run rests now: it asks nothing more, and does not end.
        let more = tokio::time::timeout(Duration::from_secs(2), asked.recv()).await;
        assert!(more.is_err(), "{more:?}");
        all
    };
    let all = tokio::select! {
        never = receiver.run() => match never {},
        all = tokio::time::timeout(Duration::from_secs(60), seen) => all.unwrap(),
    };
    let (open, next) = (operation::OPEN, operation::NEXT);
    assert_eq!(all, [open, next, next, open, open, next, next]);
}

/// It is known, nothing was ever given, and the Gateway answers no more: the
/// stop leaves its word and does not wait.
#[tokio::test]
async fn a_known_one_with_nothing_in_hand_stops_at_once() {
    let dir = private();
    let socket = dir.path().join("owner.sock");
    let mut asked = played(&socket, vec![None]).await;
    let client = TelegramClient::new("token".into(), "http://127.0.0.1:9".into());
    let mut receiver = Receiver::new(&socket, &client);
    let held = async {
        assert_eq!(asked.recv().await.as_deref(), Some(operation::OPEN));
        assert_eq!(asked.recv().await.as_deref(), Some(operation::NEXT));
    };
    tokio::select! {
        never = receiver.run() => match never {},
        held = tokio::time::timeout(Duration::from_secs(20), held) => held.unwrap(),
    }
    let before = std::time::Instant::now();
    receiver.finish().await;
    let took = before.elapsed();
    assert!(took < Duration::from_secs(1), "{took:?}");
    drop(receiver);
    let last = tokio::time::timeout(Duration::from_secs(5), asked.recv()).await;
    assert_eq!(last.unwrap().as_deref(), Some(operation::CLOSE));
}

/// One given to a run that never got it is for the next run, though nobody
/// waited for the answer to the word that says so.
#[tokio::test]
async fn one_on_its_way_at_a_stop_is_for_the_next_run() {
    let (_dir, socket, mut store, _db) = served().await;
    let client = TelegramClient::new("token".into(), "http://127.0.0.1:9".into());
    let mut receiver = Receiver::new(&socket, &client);
    let known = async {
        while store.out_kinds("telegram").unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The receiver sees the answer, and asks for the next one.
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    tokio::select! {
        never = receiver.run() => match never {},
        () = known => {}
    }
    // Its question was cut: the Gateway gives this to a run that will not see it.
    let here = ConversationKey::new(HERE);
    let message = Said::Message(Message::default());
    store.put_out(&says("m", &message), now()).unwrap();
    for _ in 0..200 {
        if store
            .next_out("telegram", receiver.run_id(), &[], now())
            .unwrap()
            .is_some()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(store.out_state(&here, "m").unwrap(), Some(OutState::Taken));
    receiver.finish().await;
    drop(receiver);
    for _ in 0..500 {
        if store.out_state(&here, "m").unwrap() == Some(OutState::Waiting) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{:?}", store.out_state(&here, "m").unwrap());
}

#[tokio::test]
async fn one_that_the_gateway_never_knew_stops_at_once() {
    let dir = private();
    let socket = dir.path().join("owner.sock");
    let mut asked = played(&socket, vec![Some("unsupported_operation")]).await;
    let client = TelegramClient::new("token".into(), "http://127.0.0.1:9".into());
    let mut receiver = Receiver::new(&socket, &client);
    tokio::select! {
        never = receiver.run() => match never {},
        first = asked.recv() => assert_eq!(first.as_deref(), Some(operation::OPEN)),
    }
    receiver.finish().await;
    assert!(asked.try_recv().is_err(), "it says goodbye to nobody");
}

/// Requests that wait for a delivery take no place from the others.
#[tokio::test]
async fn an_order_is_answered_while_deliveries_are_waited_for() {
    let (_dir, socket, _store, _db) = served().await;
    let ask = async |operation: &str, body: Value| {
        let mut frame = body;
        frame["api"] = json!(GATEWAY_CLIENT_API);
        frame["operation"] = json!(operation);
        crate::control_client::request(&socket, json!({"gateway_client": frame}))
            .await
            .unwrap()
    };
    let run = json!({"client": "telegram", "run": "a", "kinds": ["message"],
        "in_hand": [], "wait_ms": 6_000});
    assert_eq!(ask(operation::OPEN, run.clone()).await["ok"], true);
    let waiting =
        futures_util::future::join_all((0..20).map(|_| ask(operation::NEXT, run.clone())));
    let order = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let before = std::time::Instant::now();
        let command = json!({"command": "topics list 1", "nonce": null});
        crate::control_client::request(&socket, command)
            .await
            .unwrap();
        before.elapsed()
    };
    tokio::select! {
        took = order => assert!(took < Duration::from_secs(4), "{took:?}"),
        _ = waiting => panic!("the order waited for the deliveries"),
    }
}

/// A Gateway of an earlier release refuses the word of what was shown. The
/// next one is told, and gives nothing again.
#[tokio::test]
async fn what_was_shown_is_said_to_the_gateway_that_takes_it() {
    let (dir, socket, mut store, _db) = served().await;
    let sent = json!({"ok": true, "result": {"message_id": 41, "date": 0,
        "chat": {"id": 100, "type": "private"}, "message_thread_id": 7}});
    let refused = json!({"ok": false, "error_code": 400,
        "description": "Bad Request: can't parse entities"});
    let (api, telegram) = serve_api(vec![(400, refused), (200, sent)]);
    // The word of what was shown goes back and forth by another socket, which
    // passes everything on, and refuses the first two times it is said.
    let door = private();
    let front = door.path().join("owner.sock");
    let listener = crate::control_client::bind_owner(&front).await.unwrap();
    let words = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let said = words.clone();
    let passes = tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        while let Ok((stream, _)) = listener.accept().await {
            let (socket, said) = (socket.clone(), said.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                let word = request["gateway_client"]["operation"] == operation::RECEIPT;
                let times = std::sync::atomic::Ordering::SeqCst;
                let answer = if word && said.fetch_add(1, times) < 2 {
                    json!({"schema": GATEWAY_CLIENT_API, "ok": false,
                        "reason": "unsupported_operation"})
                } else {
                    crate::control_client::request(&socket, request)
                        .await
                        .unwrap()
                };
                let _ = stream.write_all(format!("{answer}\n").as_bytes()).await;
            });
        }
    });
    let client = TelegramClient::new("token".into(), api);
    let mut receiver = Receiver::new(&front, &client);
    let running = tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(60), receiver.run()).await;
    });
    let message = Message {
        words: Words {
            text: "Ana · app\n**bold** <i>".into(),
            made_of: vec![
                stretch(11, Reads::Heading),
                stretch(23, Reads::Markdown(Part::default())),
            ],
        },
        ..Message::default()
    };
    store
        .put_out(&says("m", &Said::Message(message)), now())
        .unwrap();
    assert_eq!(became(&store, "m").await, published("41"));
    assert_eq!(words.load(std::sync::atomic::Ordering::SeqCst), 3);
    running.abort();
    passes.abort();
    let asked = telegram.join().unwrap();
    assert_eq!(asked.len(), 2, "shown once");
    assert_eq!(asked[0].1["parse_mode"], "HTML");
    assert_eq!(
        asked[0].1["text"],
        "<b>Ana · app\n</b><b>bold</b> &lt;i&gt;"
    );
    assert_eq!(
        asked[1].1["text"], "Ana · app\n**bold** <i>",
        "its format was refused"
    );
    assert!(asked[1].1.get("parse_mode").is_none());
    drop(dir);
}
