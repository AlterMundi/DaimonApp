use super::*;
use crate::telegram::tests::serve_api;
use serde_json::Value;

const MINUTE: u64 = 60_000;
const ANA: i64 = 100;

fn sent() -> (u16, Value) {
    let chat = json!({"id": ANA, "type": "private"});
    let result = json!({"message_id": 41, "date": 0, "chat": chat});
    (200, json!({"ok": true, "result": result}))
}

fn later() -> (u16, Value) {
    let wait = json!({"retry_after": 1});
    let refused =
        json!({"ok": false, "error_code": 429, "description": "slow", "parameters": wait});
    (429, refused)
}

fn gateway<'a>(socket: &'a Path, client: &'a TelegramClient) -> Gateway<'a> {
    Gateway {
        socket,
        client,
        person: ANA,
        language: HumanRequestLanguage::Es,
    }
}

#[tokio::test]
async fn an_outage_is_told_once_and_so_is_its_end_whoever_ends_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("owner.sock");
    let (api, telegram) = serve_api(vec![sent(), sent()]);
    let client = TelegramClient::new("token".into(), api);
    // Each look is of another run of this process.
    let look = async |there: bool, at: u64| {
        let one = gateway(&socket, &client);
        one.look(there, at, LASTS).await.unwrap();
    };
    look(true, 1).await;
    // A restart for a release says nothing.
    look(false, MINUTE).await;
    look(false, MINUTE + 40_000).await;
    look(true, MINUTE + 50_000).await;
    // An outage.
    let began = 10 * MINUTE;
    for after in [0, 30_000, MINUTE, MINUTE + 5_000, 4 * MINUTE] {
        look(false, began + after).await;
    }
    look(true, began + 5 * MINUTE).await;
    look(true, began + 6 * MINUTE).await;
    assert!(read(&gateway(&socket, &client).record()).unwrap().is_none());
    let told = telegram.join().unwrap();
    let words: Vec<_> = (told.iter())
        .map(|(_, body)| (body["chat_id"].as_i64(), body["text"].as_str().unwrap()))
        .collect();
    assert_eq!(words.len(), 2);
    assert_eq!(words[0].0, Some(ANA));
    assert!(words[0].1.contains("no responde"), "{words:?}");
    assert!(words[1].1.contains("después de 5 min"), "{words:?}");
}

#[tokio::test]
async fn one_that_telegram_did_not_take_is_told_later() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("owner.sock");
    let (api, telegram) = serve_api(vec![later(), sent(), later(), sent()]);
    let client = TelegramClient::new("token".into(), api);
    let one = gateway(&socket, &client);
    for at in [0, MINUTE, 2 * MINUTE, 3 * MINUTE] {
        one.look(false, at, LASTS).await.unwrap();
    }
    for at in [4, 5, 6] {
        one.look(true, at * MINUTE, LASTS).await.unwrap();
    }
    assert_eq!(telegram.join().unwrap().len(), 4);
}

#[tokio::test]
async fn any_answer_is_of_a_gateway_that_is_there() {
    use std::os::unix::fs::PermissionsExt as _;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = dir.path().join("owner.sock");
    let client = TelegramClient::new("token".into(), "http://127.0.0.1:9".into());
    let one = gateway(&socket, &client);
    assert!(!one.answers().await, "nobody is there");
    let listener = crate::control_client::bind_owner(&socket).await.unwrap();
    let refuses = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        stream.read_line(&mut String::new()).await.unwrap();
        stream.write_all(b"{\"ok\":false}\n").await.unwrap();
    };
    assert!(tokio::join!(one.answers(), refuses).0);
}

/// The service manager hears nothing once one loop stays where it was, and a
/// loop that rests for good holds nobody.
#[tokio::test]
async fn all_is_well_only_while_both_loops_go_round() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notify");
    let manager = tokio::net::UnixDatagram::bind(&path).unwrap();
    let (one, other) = (Round::new(), Round::new());
    other.rests();
    let longest = Duration::from_millis(600);
    let keeps = keep_at([one.clone(), other], longest / 20, &path, longest);
    let hears = async {
        let mut word = [0; 32];
        for _ in 0..40 {
            one.again();
            let heard = timeout(Duration::from_secs(20), manager.recv(&mut word));
            let length = heard.await.unwrap().unwrap();
            assert_eq!(&word[..length], b"WATCHDOG=1");
        }
        // It goes round no more: what was said before is read, and then nothing.
        while let Ok(heard) = timeout(longest * 3, manager.recv(&mut word)).await {
            heard.unwrap();
        }
    };
    tokio::select! {
        never = keeps => match never {},
        heard = timeout(Duration::from_secs(60), hears) => heard.unwrap(),
    }
}
