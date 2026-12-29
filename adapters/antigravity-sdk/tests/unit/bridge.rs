use super::*;
use crate::token::{OAuthClient, TokenSource, token_file};

#[allow(clippy::duplicate_mod)] // shared with the token tests
#[path = "fake.rs"]
mod fake;

const AGY_UA: &str = "antigravity/cli/1.6.1 (aidev_client; os_type=linux; arch=amd64; cl=1048171266; auth_method=consumer)";

fn token_at(dir: &std::path::Path, access: &str, expiry: &str) {
    let file = token_file(dir);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        json!({ "token": { "access_token": access,
        "refresh_token": "1//r", "expiry": expiry } })
        .to_string(),
    )
    .unwrap();
}

/// Runs a bridge on the loopback; its base URL and what it told.
fn bridge(
    home: &std::path::Path,
    upstream: &str,
    token_url: &str,
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let client = OAuthClient {
        id: "cid".into(),
        secret: "sec".into(),
    };
    let source = TokenSource::new(token_file(home), Some(client), token_url).unwrap();
    let told: Arc<Mutex<Vec<Value>>> = Arc::default();
    let t = Arc::clone(&told);
    let b = Arc::new(
        Bridge::new(
            source,
            upstream,
            None,
            AGY_UA,
            Arc::new(move |v| t.lock().unwrap().push(v)),
        )
        .unwrap(),
    );
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    b.serve(l);
    (url, told)
}

fn post(base: &str, path: &str, body: &str) -> (u16, String) {
    let addr = base.trim_start_matches("http://");
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(s, "POST {path} HTTP/1.1\r\nHost: x\r\nx-goog-api-key: dummy\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut out = String::new();
    std::io::Read::read_to_string(&mut s, &mut out).unwrap();
    let status = out.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, out.split_once("\r\n\r\n").unwrap().1.to_string())
}

#[test]
fn wrapping_and_unwrapping() {
    let w = wrap(
        "aicode-consumers",
        "gemini-3-flash",
        "id-1",
        &json!({ "contents": [] }),
    );
    assert_eq!(
        w,
        json!({ "project": "aicode-consumers", "model": "gemini-3-flash",
        "userAgent": "antigravity", "requestId": "id-1", "request": { "contents": [] } })
    );
    let e = json!({ "response": { "candidates": [{ "content": { "parts": [{ "text": "po" }] } }] }, "traceId": "t" });
    assert_eq!(
        unwrap(e)["candidates"][0]["content"]["parts"][0]["text"],
        "po"
    );
    assert_eq!(
        unwrap(json!({ "candidates": [] })),
        json!({ "candidates": [] })
    );
}

#[test]
fn routes_and_urls() {
    assert_eq!(
        route("/v1beta/models/gemini-3-flash:streamGenerateContent?alt=sse"),
        Some(("gemini-3-flash".into(), "streamGenerateContent".into()))
    );
    assert_eq!(route("/v1beta/models/../x:y"), None);
    assert_eq!(route("/v1beta/files"), None);
    assert!(allowed_url(CODE_ASSIST, CODE_ASSIST).is_ok());
    assert!(allowed_url("http://127.0.0.1:8080", CODE_ASSIST).is_ok());
    for bad in [
        "https://generativelanguage.googleapis.com",
        "https://us-central1-aiplatform.googleapis.com",
        "http://127.0.0.1.evil:1",
        "https://cloudcode-pa.googleapis.com",
    ] {
        assert!(allowed_url(bad, CODE_ASSIST).is_err(), "{bad}");
    }
}

#[test]
fn a_request_with_a_chunked_body_is_read_whole() {
    let raw =
        "POST /p HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
    let r = read_request(&mut raw.as_bytes()).unwrap();
    assert_eq!(
        r,
        Request {
            method: "POST".into(),
            path: "/p".into(),
            body: b"abcde".to_vec()
        }
    );
}

#[test]
fn the_oldest_files_are_left_out_until_the_request_fits() {
    let file =
        |c: &str| json!({ "inlineData": { "mimeType": "video/mp4", "data": c.repeat(4000) } });
    let looked = |c: &str| {
        json!({ "role": "model", "parts": [
            { "functionCall": { "name": "view_file", "args": {} }, "thoughtSignature": "c2ln" },
            { "functionResponse": { "id": c, "name": "view_file",
                "parts": [file(c)], "response": { "output": "the file" } } }] })
    };
    let mut signed = file("s");
    signed["thoughtSignature"] = json!("c2ln");
    let body = json!({ "contents": [
        { "role": "user", "parts": [{ "text": "look" }, file("p"), signed] },
        looked("a"), looked("b")] });
    let fitted = |limit| {
        let sent = fit(json!({ "request": body }), limit)?;
        assert!(sent.len() <= limit);
        Some(serde_json::from_str::<Value>(&sent).unwrap()["request"].take())
    };
    assert_eq!(fitted(20_000).unwrap(), body);
    let mut expected = body.clone();
    expected["contents"][0]["parts"][1] = json!({ "text": LEFT_OUT });
    assert_eq!(fitted(13_500).unwrap(), expected);
    // A tool's result takes no text part: its response says it, beside its own words.
    let result = &mut expected["contents"][1]["parts"][1]["functionResponse"];
    result["parts"] = json!([]);
    result["response"]["left_out"] = json!(LEFT_OUT);
    assert_eq!(fitted(10_000).unwrap(), expected);
    // What is signed stays, and what still does not fit is refused.
    assert_eq!(fitted(4_000), None);
}

#[test]
fn the_limit_is_of_the_body_that_goes_out() {
    let d = tempfile::tempdir().unwrap();
    token_at(d.path(), "ya29.file", "2999-01-01T00:00:00Z");
    let (up, seen) = fake::serve(|path, _, _| match path {
        "/v1internal:loadCodeAssist" => (
            200,
            "application/json",
            r#"{"cloudaicompanionProject":"p"}"#.into(),
        ),
        _ => (200, "application/json", r#"{"response":{}}"#.into()),
    });
    let (b, told) = bridge(d.path(), &up, "https://oauth2.googleapis.com/token");
    let of = |n: usize| json!({ "contents": [{ "role": "user", "parts": [{ "text": "x".repeat(n) }] }] });
    let around = wrap("p", "m", &"i".repeat(36), &of(0)).to_string().len();
    let ask = |n: usize| post(&b, "/v1beta/models/m:generateContent", &of(n).to_string()).0;
    assert_eq!(ask(MAX_BODY - around), 200);
    assert_eq!(seen.lock().unwrap().last().unwrap().2.len(), MAX_BODY);
    let asked = seen.lock().unwrap().len();
    assert_eq!(ask(MAX_BODY - around + 1), 400);
    assert_eq!(seen.lock().unwrap().len(), asked, "nothing was sent");
    let told = told.lock().unwrap();
    assert!(told.iter().any(|v| v["not_sent"] == TOO_LARGE), "{told:?}");
}

#[test]
fn a_stream_goes_to_code_assist_wrapped_and_comes_back_unwrapped() {
    let d = tempfile::tempdir().unwrap();
    token_at(d.path(), "ya29.file", "2999-01-01T00:00:00Z");
    let (up, seen) = fake::serve(|path, _, _| {
        match path {
        "/v1internal:loadCodeAssist" => (200, "application/json", r#"{"cloudaicompanionProject":"aicode-consumers"}"#.into()),
        "/v1internal:streamGenerateContent?alt=sse" => (200, "text/event-stream", concat!(
            "data: {\"response\":{\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"po\"}]}}]},\"traceId\":\"a\"}\r\n\r\n",
            "data: {\"response\":{\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ng\"}]},\"finishReason\":\"STOP\"}]}}\r\n\r\n").into()),
        _ => (404, "text/plain", String::new()),
    }
    });
    let (b, _) = bridge(d.path(), &up, "https://oauth2.googleapis.com/token");
    let (status, body) = post(
        &b,
        "/v1beta/models/gemini-3-flash:streamGenerateContent?alt=sse",
        r#"{"contents":[{"role":"user","parts":[{"text":"reply pong"}]}]}"#,
    );
    assert_eq!(status, 200);
    let events: Vec<Value> = body
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0]["candidates"][0]["content"]["parts"][0]["text"],
        "po"
    );
    assert!(events[0].get("response").is_none() && events[0].get("traceId").is_none());
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].0, "/v1internal:loadCodeAssist");
    let (path, auth, sent, agent) = &seen[1];
    assert_eq!(path, "/v1internal:streamGenerateContent?alt=sse");
    assert_eq!(auth, "Bearer ya29.file");
    assert_eq!(agent, AGY_UA, "the model call carries agy's User-Agent");
    assert_eq!(seen[0].3, AGY_UA, "loadCodeAssist carries agy's User-Agent");
    let sent: Value = serde_json::from_str(sent).unwrap();
    assert_eq!(sent["project"], "aicode-consumers");
    assert_eq!(sent["model"], "gemini-3-flash");
    assert_eq!(sent["userAgent"], "antigravity");
    assert_eq!(
        sent["request"]["contents"][0]["parts"][0]["text"],
        "reply pong"
    );
    assert_ne!(sent["requestId"].as_str().unwrap(), "");
}

#[test]
fn a_refused_token_is_refreshed_and_the_call_made_again() {
    let d = tempfile::tempdir().unwrap();
    token_at(d.path(), "ya29.stale", "2999-01-01T00:00:00Z");
    let (tok, refreshes) = fake::serve(|_, _, _| {
        (
            200,
            "application/json",
            r#"{"access_token":"ya29.fresh","expires_in":3599}"#.into(),
        )
    });
    let (up, seen) = fake::serve(|path, _, n| match path {
        "/v1internal:loadCodeAssist" if n == 1 => (
            401,
            "application/json",
            r#"{"error":{"code":401,"message":"expired"}}"#.into(),
        ),
        "/v1internal:loadCodeAssist" => (
            200,
            "application/json",
            r#"{"cloudaicompanionProject":{"id":"p1"}}"#.into(),
        ),
        _ => (
            200,
            "application/json",
            r#"{"response":{"candidates":[]}}"#.into(),
        ),
    });
    let (b, told) = bridge(d.path(), &up, &format!("{tok}/token"));
    let (status, body) = post(&b, "/v1beta/models/m:generateContent", "{}");
    assert_eq!((status, body.as_str()), (200, r#"{"candidates":[]}"#));
    let auths: Vec<String> = seen.lock().unwrap().iter().map(|s| s.1.clone()).collect();
    assert_eq!(
        auths,
        [
            "Bearer ya29.stale",
            "Bearer ya29.fresh",
            "Bearer ya29.fresh"
        ]
    );
    assert_eq!(refreshes.lock().unwrap().len(), 1);
    assert!(
        told.lock()
            .unwrap()
            .iter()
            .any(|v| v["origin"] == "refreshed")
    );
}

#[test]
fn a_quota_refusal_passes_through_and_tells_its_reset() {
    let d = tempfile::tempdir().unwrap();
    token_at(d.path(), "ya29.file", "2999-01-01T00:00:00Z");
    let (up, _) = fake::serve(|path, _, _| {
        match path {
        "/v1internal:loadCodeAssist" => (200, "application/json", r#"{"cloudaicompanionProject":"p"}"#.into()),
        "/v1internal:fetchAvailableModels" => (200, "application/json",
            r#"{"models":{"m":{"quotaInfo":{"remainingFraction":0,"resetTime":"2030-01-01T00:00:00Z"}}}}"#.into()),
        _ => (429, "application/json", r#"{"error":{"code":429,"message":"You have exhausted your capacity on this model.","status":"RESOURCE_EXHAUSTED"}}"#.into()),
    }
    });
    let (b, told) = bridge(d.path(), &up, "https://oauth2.googleapis.com/token");
    let (status, body) = post(&b, "/v1beta/models/m:streamGenerateContent?alt=sse", "{}");
    assert_eq!(status, 429);
    assert!(body.contains("RESOURCE_EXHAUSTED"));
    let told = told.lock().unwrap();
    let u = told.iter().find(|v| v["relay"] == "upstream").unwrap();
    assert_eq!(u["status"], 429);
    assert_eq!(
        u["reset"],
        json!(crate::token::rfc3339_ms("2030-01-01T00:00:00Z").unwrap())
    );
}

#[test]
fn nothing_but_generate_content_is_served() {
    let d = tempfile::tempdir().unwrap();
    token_at(d.path(), "ya29.file", "2999-01-01T00:00:00Z");
    let (up, seen) = fake::serve(|_, _, _| (200, "application/json", "{}".into()));
    let (b, _) = bridge(d.path(), &up, "https://oauth2.googleapis.com/token");
    assert_eq!(post(&b, "/v1beta/models/m:countTokens", "{}").0, 404);
    assert_eq!(post(&b, "/v1beta/files", "{}").0, 404);
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn every_call_carries_the_user_agent_given() {
    let d = tempfile::tempdir().unwrap();
    token_at(d.path(), "ya29.file", "2999-01-01T00:00:00Z");
    let (up, seen) = fake::serve(|path, _, _| match path {
        "/v1internal:loadCodeAssist" => (
            200,
            "application/json",
            r#"{"cloudaicompanionProject":"p"}"#.into(),
        ),
        "/v1internal:fetchAvailableModels" => (200, "application/json", r#"{"models":{}}"#.into()),
        _ => (
            200,
            "application/json",
            r#"{"response":{"candidates":[]}}"#.into(),
        ),
    });
    let (b, _) = bridge(d.path(), &up, "https://oauth2.googleapis.com/token");
    assert_eq!(
        post(&b, "/v1beta/models/gemini-4-neon:generateContent", "{}").0,
        200
    );
    let source = TokenSource::new(
        token_file(d.path()),
        None,
        "https://oauth2.googleapis.com/token",
    )
    .unwrap();
    let direct = Bridge::new(source, &up, None, AGY_UA, Arc::new(|_| {})).unwrap();
    direct.models().unwrap();
    let seen = seen.lock().unwrap();
    let paths: Vec<&str> = seen.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/v1internal:loadCodeAssist",
            "/v1internal:generateContent",
            "/v1internal:loadCodeAssist",
            "/v1internal:fetchAvailableModels",
        ]
    );
    assert!(seen.iter().all(|s| s.3 == AGY_UA), "{seen:?}");
}

#[test]
fn a_user_agent_that_is_no_header_value_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let source = TokenSource::new(
        token_file(d.path()),
        None,
        "https://oauth2.googleapis.com/token",
    )
    .unwrap();
    assert!(Bridge::new(source, "http://127.0.0.1:9", None, "a\nb", Arc::new(|_| {})).is_err());
}
