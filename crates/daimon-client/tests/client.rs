//! What the client makes of answers that the conformance test cannot force.

use daimon_client::{Client, Device, Error, v1};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A server that gives one answer to its only request, and that request.
async fn served(answer: String) -> (Client, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut read = vec![0; 65536];
        let size = stream.read(&mut read).await.unwrap();
        stream.write_all(answer.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&read[..size]).into_owned()
    });
    (Client::at(&base, device()).unwrap(), asked)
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
    }
}

#[tokio::test]
async fn a_submission_without_an_answer_is_unconfirmed() {
    for answer in [
        String::new(),
        http("200 OK", "{\"half\":"),
        http("503 Service Unavailable", r#"{"detail":"Unconfirmed"}"#),
        http("502 Bad Gateway", "<html>"),
    ] {
        let (client, asked) = served(answer.clone()).await;
        let error = client.submit(&original()).await.unwrap_err();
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

#[test]
fn the_credential_is_not_shown() {
    let shown = format!("{:?}", Client::new(device()).unwrap());
    assert!(shown.contains("example.test") && !shown.contains("fixture-"));
}
