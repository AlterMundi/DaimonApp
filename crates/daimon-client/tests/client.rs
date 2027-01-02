//! What the client makes of answers that the conformance test cannot force.

use std::time::Duration;

use daimon_client::{Client, Device, Error, Press, v1};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A server that gives one answer to its only request, and that request.
async fn served(answer: String) -> (Client, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut asked = String::new();
        while !whole(&asked) {
            let mut read = vec![0; 65536];
            let size = stream.read(&mut read).await.unwrap();
            assert_ne!(size, 0, "{asked}");
            asked.push_str(std::str::from_utf8(&read[..size]).unwrap());
        }
        stream.write_all(answer.as_bytes()).await.unwrap();
        asked
    });
    (Client::at(&base, device()).unwrap(), asked)
}

/// Whether a request is here with all of its body.
fn whole(request: &str) -> bool {
    let Some((head, body)) = request.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse().unwrap())
    });
    body.len() >= length.unwrap_or(0)
}

fn device() -> Device {
    serde_json::from_value(
        json!({"schema": "telecodex.companion-device/v1", "origin": "https://example.test",
        "prefix": "/sessions", "authorization": "Companion fixture-token", "csrf": "fixture-csrf",
        "expires": 1, "grant_id": "0"}),
    )
    .unwrap()
}

fn http(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn original() -> v1::OriginalSubmit {
    v1::OriginalSubmit {
        binding: v1::Binding("b".repeat(64)),
        id: v1::OriginalId("12345678-1234-4234-8234-123456789012".into()),
        text: "Hello".into(),
        client: None,
        given_ago_ms: None,
        more: serde_json::Map::new(),
    }
}

/// A receipt of [`original`], as the Gateway gives it.
fn receipt() -> serde_json::Value {
    json!({"schema": "telecodex.conversation-input/v1", "id": original().id, "text": "Hello",
        "phase": "accepted", "local_turn": null, "new_input": true, "instructions": {}})
}

#[tokio::test]
async fn a_submission_without_an_answer_is_unconfirmed() {
    for answer in [
        String::new(),
        http("200 OK", "{\"half\":"),
        http("503 Service Unavailable", r#"{"detail":"Unconfirmed"}"#),
        http("502 Bad Gateway", "<html>"),
        // It says no, and not that it wrote nothing.
        http(
            "409 Conflict",
            r#"{"detail":"Why","code":"not_submitted","submission_attempted":true}"#,
        ),
        http("409 Conflict", r#"{"detail":"Why","code":"not_submitted"}"#),
        http("409 Conflict", "{"),
        // The answer is of another original.
        http("200 OK", &{
            let mut other = receipt();
            other["id"] = json!("87654321-1234-4234-8234-123456789012");
            other.to_string()
        }),
    ] {
        let (client, asked) = served(answer.clone()).await;
        let error = client.submit(&original(), Press::new()).await.unwrap_err();
        assert!(
            matches!(error, Error::Unconfirmed(_)),
            "{answer:?}: {error}"
        );
        let asked = asked.await.unwrap().to_lowercase();
        assert!(asked.starts_with("post /api/gateway/v1/originals "));
        assert!(asked.contains("x-dashboard-csrf: fixture-csrf"));
        assert!(asked.contains("origin: https://example.test"));
    }
}

#[tokio::test]
async fn a_submission_that_finds_nobody_did_not_leave() {
    let at = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", at.local_addr().unwrap());
    drop(at);
    let client = Client::at(&base, device()).unwrap();
    let error = client.submit(&original(), Press::new()).await.unwrap_err();
    assert!(matches!(error, Error::Unsent(_)), "{error}");
    let error = client.originals().await.unwrap_err();
    assert!(matches!(error, Error::Unavailable(_)), "{error}");
}

#[tokio::test]
async fn an_original_is_retained_by_either_engine() {
    let mut unread = receipt();
    unread.as_object_mut().unwrap().remove("instructions");
    for answer in [receipt(), unread] {
        let named = answer.get("instructions").is_some();
        let (client, _asked) = served(http("200 OK", &answer.to_string())).await;
        let v1::OriginalSubmitted::Receipt(told) =
            client.submit(&original(), Press::new()).await.unwrap()
        else {
            panic!("{answer}")
        };
        // Where its instructions stand could not be read: that is not none.
        assert_eq!(told.instructions.is_some(), named);
    }
    let journaled = json!({"id": original().id, "binding": "b".repeat(64), "phase": "journaled",
        "entry_binding": [100]});
    let (client, _asked) = served(http("200 OK", &journaled.to_string())).await;
    let told = client.submit(&original(), Press::new()).await.unwrap();
    assert!(matches!(&told, v1::OriginalSubmitted::Journaled(_)));
    assert_eq!(serde_json::to_value(&told).unwrap(), journaled);
}

#[tokio::test]
async fn a_refused_attempt_is_told_as_that() {
    let body =
        r#"{"detail":"Why","code":"not_submitted","reason":"R","submission_attempted":false}"#;
    let (client, _asked) = served(http("409 Conflict", body)).await;
    let error = client.submit(&original(), Press::new()).await.unwrap_err();
    assert!(
        matches!(&error, Error::AttemptRefused(reason) if reason == "R"),
        "{error}"
    );
}

/// What this contract does not describe is sent too: it selects a destination
/// or attaches a file.
#[tokio::test]
async fn a_submission_is_sent_whole() {
    let given = json!({"binding": "b".repeat(64), "id": original().id, "text": "Hello",
        "target": "claude", "files": [{"id": "f", "name": "a.txt"}], "reply": {"kind": "topic"},
        "client": {"surface": "holodeck"}});
    let read: v1::OriginalSubmit = serde_json::from_value(given.clone()).unwrap();
    let (client, asked) = served(http("200 OK", &receipt().to_string())).await;
    client.submit(&read, Press::new()).await.unwrap();
    let asked = asked.await.unwrap();
    let mut sent: serde_json::Value =
        serde_json::from_str(asked.split_once("\r\n\r\n").unwrap().1).unwrap();
    // and when it was given, which only the press says
    let ago = sent.as_object_mut().unwrap().remove("given_ago_ms");
    assert!(ago.unwrap().as_u64().unwrap() < 5000);
    assert_eq!(sent, given);
}

/// What is said of the age is that of the press, also when it is tried again
/// or the document names another.
#[tokio::test]
async fn a_submission_says_how_long_ago_it_was_given() {
    let press = Press::new().earlier(Duration::from_secs(40));
    let mut written = original();
    written.given_ago_ms = Some(0);
    let voice = v1::VoiceOriginal {
        binding: written.binding.clone(),
        id: written.id.clone(),
        media_type: "audio/ogg;codecs=opus".into(),
        reply: None,
    };
    for spoken in [false, true, false] {
        let (client, asked) = served(http("200 OK", &receipt().to_string())).await;
        if spoken {
            client.speak(&voice, vec![1, 2, 3], press).await.unwrap();
        } else {
            client.submit(&written, press).await.unwrap();
        }
        let asked = asked.await.unwrap();
        let (head, body) = asked.split_once("\r\n\r\n").unwrap();
        let ago: u64 = if spoken {
            let line = head.lines().find(|l| l.starts_with("x-given-ago-ms: "));
            line.unwrap()[16..].parse().unwrap()
        } else {
            let sent: serde_json::Value = serde_json::from_str(body).unwrap();
            sent["given_ago_ms"].as_u64().unwrap()
        };
        assert!((40_000..45_000).contains(&ago), "{ago}");
        assert!(head.contains("content-length: "), "{head}");
    }
}

/// A field said twice would be retained with either value.
#[tokio::test]
async fn a_submission_that_says_a_field_twice_is_not_sent() {
    for name in ["binding", "id", "text", "client", "given_ago_ms"] {
        let mut twice = original();
        twice.more.insert(name.into(), json!("Another"));
        let (client, asked) = served(http("200 OK", &receipt().to_string())).await;
        let error = client.submit(&twice, Press::new()).await.unwrap_err();
        assert!(matches!(error, Error::Refused(_)), "{name}: {error}");
        assert!(!asked.is_finished(), "{name}");
        asked.abort();
        assert!(asked.await.unwrap_err().is_cancelled(), "{name} was sent");
    }
}

#[tokio::test]
async fn an_ended_access_is_known_by_its_status() {
    let cut = "HTTP/1.1 401 Unauthorized\r\ncontent-length: 90\r\nconnection: close\r\n\r\n{";
    let (client, _asked) = served(cut.into()).await;
    let error = client.stream_after(0).await.unwrap_err();
    assert!(matches!(error, Error::AccessEnded(_)), "{error}");
    let (client, _asked) = served(cut.into()).await;
    let error = client.submit(&original(), Press::new()).await.unwrap_err();
    assert!(matches!(error, Error::AccessEnded(_)), "{error}");
}

#[tokio::test]
async fn a_receipt_of_another_original_is_not_taken() {
    let other = v1::OriginalId("87654321-1234-4234-8234-123456789012".into());
    let (client, _asked) = served(http("200 OK", &receipt().to_string())).await;
    let error = client.receipt(&other).await.unwrap_err();
    assert!(matches!(error, Error::Unavailable(_)), "{error}");
}

#[tokio::test]
async fn only_the_word_of_the_home_says_that_it_does_not_know_an_original() {
    let id = v1::OriginalId("87654321-1234-4234-8234-123456789012".into());
    let said = |code: &str| json!({"detail": "Why", "code": code}).to_string();
    let read = async |status: &str, body: String| {
        let (client, _asked) = served(http(status, &body)).await;
        client.receipt(&id).await.unwrap_err()
    };
    let error = read("409 Conflict", said("original_not_known")).await;
    assert!(matches!(error, Error::NotKnown(_)), "{error}");
    for (status, body) in [
        ("409 Conflict", said("original_foreign")),
        ("409 Conflict", r#"{"detail":"Why"}"#.into()),
        ("404 Not Found", said("original_not_known")),
        ("404 Not Found", "<html>".into()),
        ("400 Bad Request", r#"{"detail":"Why"}"#.into()),
    ] {
        let error = read(status, body.clone()).await;
        assert!(
            matches!(error, Error::Refused(_)),
            "{status} {body}: {error}"
        );
    }
    let error = read("503 Service Unavailable", said("original_not_known")).await;
    assert!(matches!(error, Error::Unavailable(_)), "{error}");
}

#[tokio::test]
async fn a_read_tells_an_ended_access_from_the_rest() {
    let body = r#"{"detail":"Why"}"#;
    let read = async |status: &str| {
        let (client, _asked) = served(http(status, body)).await;
        client.stream_after(0).await.unwrap_err()
    };
    assert!(matches!(
        read("401 Unauthorized").await,
        Error::AccessEnded(_)
    ));
    assert!(matches!(read("403 Forbidden").await, Error::Denied(_)));
    assert!(matches!(read("400 Bad Request").await, Error::Refused(_)));
    // The credential does not follow a redirect.
    assert!(matches!(read("302 Found").await, Error::Unavailable(_)));
    assert!(matches!(
        read("500 Internal Server Error").await,
        Error::Unavailable(_)
    ));
}

#[tokio::test]
async fn another_voice_reads_only_when_it_is_asked_for() {
    let refused = json!({"detail": "Local voice is unavailable", "speech_provider": "local-command",
        "backup_available": true, "backup_provider": "openai"});
    let (client, asked) = served(http("503 Service Unavailable", &refused.to_string())).await;
    let came = client.listen(7, "Hello", 0, None).await;
    assert!(
        matches!(&came, Err(Error::NoVoice { backup, .. }) if backup == "openai"),
        "{came:?}"
    );
    assert!(!asked.await.unwrap().contains("speech_provider"));
    let none = json!({"detail": "Local voice is unavailable", "backup_available": false});
    let (client, _asked) = served(http("503 Service Unavailable", &none.to_string())).await;
    let came = client.listen(7, "Hello", 0, None).await;
    assert!(matches!(came, Err(Error::Unavailable(_))), "{came:?}");
    let (client, asked) = served(http("200 OK", "sound")).await;
    let part = client.listen(7, "Hello", 3, Some("openai")).await.unwrap();
    assert_eq!(part.audio, b"sound");
    let asked = asked.await.unwrap();
    assert!(asked.contains(r#""speech_provider":"openai""#) && asked.contains(r#""offset":3"#));
}

#[tokio::test]
async fn a_client_says_what_it_understands_and_knows_who_does_not_serve_it() {
    let said = |api: u32| {
        json!({"schema": v1::API, "api": api, "client": {"kind": "device", "person": "a".repeat(64)},
            "operations": {"a.new.one": {"method": "GET", "path": "/api/gateway/v1/new"}},
            "home_publisher": {"credential": "HomePublisher", "operations": {}, "surfaces": []}})
        .to_string()
    };
    let (client, asked) = served(http("200 OK", &said(1))).await;
    assert!(client.is_served().await.unwrap());
    let asked = asked.await.unwrap().to_lowercase();
    let says = format!("{}: {}\r\n", v1::UNDERSTANDS_HEADER, v1::UNDERSTANDS);
    assert!(asked.contains(&says), "{asked}");
    for (status, body) in [
        ("200 OK", said(2)),
        ("200 OK", "<html>".into()),
        ("200 OK", "{}".into()),
        ("404 Not Found", "nothing".into()),
        ("426 Upgrade Required", "{}".into()),
    ] {
        let (client, _asked) = served(http(status, &body)).await;
        assert!(!client.is_served().await.unwrap(), "{status} {body}");
    }
    // nobody knows
    for status in [
        "502 Bad Gateway",
        "503 Service Unavailable",
        "401 Unauthorized",
        "403 Forbidden",
        "400 Bad Request",
        "409 Conflict",
    ] {
        let (client, _asked) = served(http(status, "{}")).await;
        assert!(client.is_served().await.is_err(), "{status}");
    }
}

#[tokio::test]
async fn what_a_later_gateway_adds_is_passed_over() {
    let page = json!({"schema": "daimon.gateway-stream/v1", "after": 7, "more": false, "new": 1,
        "instructions": {"i": {"status": "a_new_word", "local_turn": null, "new": 1}},
        "items": [{"seq": 7, "topic": null, "session_id": null, "kind": "a_new_kind", "source": "s",
            "key": "k", "at": "", "text": null, "doc": {"files": []}, "new": 1}]});
    let (client, _asked) = served(http("200 OK", &page.to_string())).await;
    let page = client.stream_after(6).await.unwrap();
    assert_eq!(page.items[0].kind, "a_new_kind");
    assert_eq!(page.instructions.unwrap().0["i"].status.known(), None);
}

#[tokio::test]
async fn a_file_is_the_one_its_event_names() {
    let event = |files: serde_json::Value| -> v1::StreamEvent {
        serde_json::from_value(json!({"seq": 7, "topic": null, "session_id": null,
            "kind": "original", "source": "s", "key": "k", "at": "", "text": null,
            "doc": {"files": files, "cut": true}}))
        .unwrap()
    };
    let hello = json!({"name": "a.txt", "media_type": "text/plain", "bytes": 5,
        "sha256": "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"});
    // One that is said in another way does not take the event with it.
    let event = event(json!([{"name": "?"}, hello]));
    let [file] = &event.files()[..] else {
        panic!("{:?}", event.files())
    };
    assert!(event.cut());
    let (client, asked) = served(http("200 OK", "hello")).await;
    assert_eq!(client.file(7, file).await.unwrap(), b"hello");
    let asked = asked.await.unwrap();
    let path = format!("/api/gateway/v1/stream/7/files/{}", file.sha256);
    assert!(asked.starts_with(&format!("GET {path} ")), "{asked}");
    for body in ["hallo", "hell", "hello, and more"] {
        let (client, _asked) = served(http("200 OK", body)).await;
        let error = client.file(7, file).await.unwrap_err();
        assert!(matches!(error, Error::Unavailable(_)), "{body}: {error}");
    }
    let (client, _asked) = served(http("410 Gone", r#"{"detail":"No longer kept"}"#)).await;
    let error = client.file(7, file).await.unwrap_err();
    assert!(matches!(error, Error::Refused(_)), "{error}");
    // What an event says is no path of its own.
    let elsewhere = v1::StreamFile {
        sha256: "../../originals".into(),
        ..file.clone()
    };
    let (client, asked) = served(http("200 OK", "hello")).await;
    let error = client.file(7, &elsewhere).await.unwrap_err();
    assert!(matches!(error, Error::Refused(_)), "{error}");
    asked.abort();
    assert!(asked.await.unwrap_err().is_cancelled(), "it was sent");
}

#[tokio::test]
async fn a_whole_text_is_of_the_event_asked_for() {
    let body = json!({"schema": "daimon.gateway-stream/v1", "seq": 7, "text": "All"}).to_string();
    let (client, _asked) = served(http("200 OK", &body)).await;
    assert_eq!(client.event_text(7).await.unwrap(), "All");
    let (client, _asked) = served(http("200 OK", &body)).await;
    let error = client.event_text(8).await.unwrap_err();
    assert!(matches!(error, Error::Unavailable(_)), "{error}");
}

#[test]
fn the_credential_is_not_shown() {
    let shown = format!("{:?}", Client::new(device()).unwrap());
    assert!(shown.contains("example.test") && !shown.contains("fixture-"));
}

#[tokio::test]
async fn what_changes_is_heard_until_it_ends() {
    let said =
        ": keepalive\n\ndata: {\"changes\": [\"conversation\", \"stream\"]}\n\ndata: {\"cut\":";
    let (client, asked) = served(http("200 OK", said)).await;
    let mut changes = client.changes().await.unwrap();
    assert_eq!(changes.next().await.unwrap(), Some(vec![]));
    assert_eq!(
        changes.next().await.unwrap(),
        Some(vec!["conversation".into(), "stream".into()])
    );
    assert_eq!(changes.next().await.unwrap(), None);
    assert!(
        asked
            .await
            .unwrap()
            .starts_with("GET /api/gateway/v1/changes ")
    );

    let (client, _) = served(http("200 OK", "event: expired\ndata: {}\n\n")).await;
    let ended = client.changes().await.unwrap().next().await;
    assert!(matches!(ended, Err(Error::AccessEnded(_))));

    let (client, _) = served(http("401 Unauthorized", r#"{"detail":"Gone"}"#)).await;
    assert!(matches!(client.changes().await, Err(Error::AccessEnded(why)) if why == "Gone"));
}

#[tokio::test]
async fn the_conversations_keep_what_is_not_known() {
    let one = json!({"id": "a".repeat(24), "title": "Tema", "last_activity_at": 1.5,
        "execution": "working", "human_action_pending": null, "engine": "new",
        "destination": {"source": "session:1", "revision": "b".repeat(64)}});
    let (client, _) = served(http("200 OK", &json!({"sessions": [one]}).to_string())).await;
    let all = client.conversations().await.unwrap().sessions;
    assert_eq!(all[0].title, "Tema");
    assert_eq!(all[0].more["engine"], "new");
    assert_eq!(all[0].destination.as_ref().unwrap().source, "session:1");
}

#[tokio::test]
async fn an_app_knows_whose_it_is_without_naming_them() {
    let said = |client: serde_json::Value| {
        json!({"schema": "daimon.gateway-client/v1", "api": 1, "client": client, "operations": {},
            "home_publisher": {"credential": "HomePublisher", "operations": {}, "surfaces": []}})
        .to_string()
    };
    let app = json!({"kind": "device", "person": "c".repeat(64)});
    let (client, asked) = served(http("200 OK", &said(app))).await;
    assert_eq!(client.person().await.unwrap(), Some("c".repeat(64)));
    let asked = asked.await.unwrap();
    assert!(asked.starts_with("GET /api/gateway/v1 "), "{asked}");
    let (client, _asked) = served(http("200 OK", &said(json!({"kind": "device"})))).await;
    assert_eq!(client.person().await.unwrap(), None);
}
