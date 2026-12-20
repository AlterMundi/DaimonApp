use super::*;

#[test]
fn billed_routes_never_reach_the_harness() {
    for k in [
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_CLOUD_PROJECT",
        "GOOGLE_GENAI_USE_VERTEXAI",
        "GOOGLE_GEMINI_BASE_URL",
        "GEMINI_ANYTHING",
        "CLOUDSDK_CONFIG",
    ] {
        assert!(routes_around(k), "{k}");
    }
    for k in ["HOME", "PATH", "LANG"] {
        assert!(!routes_around(k), "{k}");
    }
}

#[test]
fn relay_arguments() {
    let argv: Vec<String> = [
        "/lh",
        "--sha256",
        "ABC",
        "--storage",
        "/s",
        "--project",
        "p",
        "--agy-home",
        "/acct",
        "--agy",
        "/bin/agy",
        "--user-agent",
        "antigravity/cli/9",
    ]
    .map(String::from)
    .to_vec();
    let a = parse(&argv).unwrap();
    assert_eq!(a.program, PathBuf::from("/lh"));
    assert_eq!(a.sha256.as_deref(), Some("abc"));
    assert_eq!(a.storage, "/s");
    assert_eq!(a.project.as_deref(), Some("p"));
    assert_eq!(a.agy_home, Some(PathBuf::from("/acct")));
    assert_eq!(a.agy, Some(PathBuf::from("/bin/agy")));
    assert_eq!(a.user_agent.as_deref(), Some("antigravity/cli/9"));
    assert_eq!(a.upstream, CODE_ASSIST);
    assert_eq!(a.token_url, GOOGLE_TOKEN_URL);
    assert!(parse(&["/lh".into(), "--what".into()]).is_err());
    assert!(parse(&[]).is_err());
}

/// A loopback server that sends one text message of `size` bytes; the
/// client's request.
fn one_big_message(size: usize) -> (tungstenite::handshake::client::Request, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let config = tungstenite::protocol::WebSocketConfig::default()
            .max_frame_size(None)
            .max_message_size(None);
        let mut ws = tungstenite::accept_with_config(stream, Some(config)).unwrap();
        let body = format!("{{\"pad\":\"{}\"}}", "x".repeat(size));
        let _ = ws.send(Message::text(body));
        // Until the client has read it and gone.
        while ws.read().is_ok() {}
    });
    let request = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .unwrap();
    (request, TcpStream::connect(("127.0.0.1", port)).unwrap())
}

#[test]
fn a_message_past_16_mib_is_taken() {
    // A resumed session's history, over tungstenite's default limit.
    let size = 20 << 20;
    let (request, stream) = one_big_message(size);
    let mut ws = connect(request, stream).unwrap();
    match ws.read().unwrap() {
        Message::Text(t) => assert_eq!(t.len(), size + 10),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_refused_read_is_told_and_ends_the_relay() {
    // The default limits refuse the same message; that end is told.
    let (request, stream) = one_big_message(20 << 20);
    let (mut ws, _) = tungstenite::client::client(request, stream).unwrap();
    let e = ws.read().unwrap_err();
    let why = read_ended(&e).expect("a refused message ends the relay");
    assert!(why.starts_with("relay: the WebSocket: "), "{why}");
    assert!(why.contains("Space limit exceeded"), "{why}");
    // A read timeout is no end.
    let timeout = tungstenite::Error::Io(std::io::ErrorKind::WouldBlock.into());
    assert_eq!(read_ended(&timeout), None);
}

#[test]
fn the_wheel_names_the_version() {
    let d = tempfile::tempdir().unwrap();
    let bin = d.path().join("google/antigravity/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir(d.path().join("google_antigravity-0.1.24.dist-info")).unwrap();
    assert_eq!(
        wheel_version(&bin.join("localharness")).as_deref(),
        Some("0.1.24")
    );
}
