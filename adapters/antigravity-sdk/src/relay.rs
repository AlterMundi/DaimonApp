//! The native process the kit runs (`ADAPTER --relay LOCALHARNESS ...`): it
//! starts localharness, makes the handshake, connects to its WebSocket and
//! from then on relays JSON lines, so that the kit's process handling (its
//! supervisor, generations, ends) applies as to any harness: each line on its
//! standard input is a frame to localharness, each frame from localharness a
//! line on its standard output. Its own lines carry `"relay"`. The bridge
//! runs here, one per localharness process, on the loopback.
//!
//! `--relay LOCALHARNESS [--sha256 HEX] [--storage DIR] [--oauth-client FILE]
//! [--agy-home DIR] [--project P] [--agy PATH] [--user-agent UA] [--upstream URL]
//! [--token-url URL]`
//!
//! The account's token is in `--agy-home` (or else `$HOME`). localharness
//! and its commands keep `$HOME` either way.
//!
//! The bridge sends agy's own `User-Agent`: `--user-agent` when given, or
//! else the one read from the installed agy (`--agy`, or `agy` on `PATH`, or
//! `$HOME/.local/bin/agy`). Which one is told in the `ready` line.
//!
//! localharness gets this process's environment, which is exactly the
//! adapter's configured one (F16), without any variable that could route a
//! model call around the subscription: no Gemini API key, no Vertex, no
//! Application Default Credentials.

use std::io::{BufRead, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tungstenite::Message;
use tungstenite::client::IntoClientRequest as _;

use crate::bridge::{Bridge, CODE_ASSIST};
use crate::proto;
use crate::token::{GOOGLE_TOKEN_URL, OAuthClient, TokenSource, token_file};
use crate::ua;

/// Variables that never reach localharness: each could send a model call to
/// a billed route (an API key, Vertex, a service account) instead of the
/// signed-in subscription.
pub fn routes_around(key: &str) -> bool {
    const NAMED: [&str; 6] = [
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_CLOUD_PROJECT",
        "GOOGLE_GENAI_USE_VERTEXAI",
        "GOOGLE_GEMINI_BASE_URL",
    ];
    NAMED.contains(&key)
        || key.starts_with("GEMINI_")
        || key.starts_with("GOOGLE_")
        || key.starts_with("VERTEX")
        || key.starts_with("CLOUDSDK_")
        || key == "ANTIGRAVITY_HARNESS_PATH"
}

/// The relay's configuration.
#[derive(Debug, Default)]
pub struct RelayArgs {
    /// The localharness executable.
    pub program: PathBuf,
    /// Its pinned SHA-256, hexadecimal.
    pub sha256: Option<String>,
    /// Where localharness keeps its sessions.
    pub storage: String,
    /// agy's OAuth client file.
    pub oauth_client: Option<PathBuf>,
    /// The HOME of agy's account, when it is not `$HOME`.
    pub agy_home: Option<PathBuf>,
    /// The Code Assist project, when given.
    pub project: Option<String>,
    /// The installed agy, when given.
    pub agy: Option<PathBuf>,
    /// The whole `User-Agent`, when given instead of agy's.
    pub user_agent: Option<String>,
    /// Code Assist (tests: a loopback server).
    pub upstream: String,
    /// The OAuth token endpoint (tests: a loopback server).
    pub token_url: String,
}

/// Parses `LOCALHARNESS [flags]`.
pub fn parse(argv: &[String]) -> Result<RelayArgs, String> {
    let mut it = argv.iter();
    let mut a = RelayArgs {
        program: PathBuf::from(it.next().ok_or("--relay needs the localharness program")?),
        upstream: CODE_ASSIST.into(),
        token_url: GOOGLE_TOKEN_URL.into(),
        ..RelayArgs::default()
    };
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--sha256" => a.sha256 = Some(value()?.to_ascii_lowercase()),
            "--storage" => a.storage = value()?,
            "--oauth-client" => a.oauth_client = Some(PathBuf::from(value()?)),
            "--agy-home" => a.agy_home = Some(PathBuf::from(value()?)),
            "--project" => a.project = Some(value()?).filter(|p| !p.is_empty()),
            "--agy" => a.agy = Some(PathBuf::from(value()?)),
            "--user-agent" => a.user_agent = Some(value()?).filter(|u| !u.trim().is_empty()),
            "--upstream" => a.upstream = value()?,
            "--token-url" => a.token_url = value()?,
            other => return Err(format!("unknown relay argument {other}")),
        }
    }
    Ok(a)
}

/// The SHA-256 of a file, hexadecimal.
pub fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}

type Out = Arc<Mutex<std::io::Stdout>>;

fn line(out: &Out, v: &Value) {
    let mut o = out
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = writeln!(o, "{v}").and_then(|()| o.flush());
}

/// Runs the relay; its exit status.
pub fn main(argv: &[String]) -> i32 {
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    let fail = |reason: String| {
        eprintln!("relay: {reason}");
        line(&out, &json!({ "relay": "failed", "reason": reason }));
        1
    };
    let relay = match parse(argv) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    if let Some(pin) = &relay.sha256 {
        match sha256_of(&relay.program) {
            Ok(h) if &h == pin => {}
            Ok(h) => {
                return fail(format!(
                    "{} is not the pinned localharness (sha256 {h}, pinned {pin})",
                    relay.program.display()
                ));
            }
            Err(e) => return fail(format!("{}: {e}", relay.program.display())),
        }
    }
    let env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| !routes_around(k))
        .collect();
    let Some(home) = relay.agy_home.clone().or_else(|| {
        env.iter()
            .find(|(k, _)| k == "HOME")
            .map(|(_, v)| PathBuf::from(v))
    }) else {
        return fail("no HOME nor --agy-home: the account's token is found by it".into());
    };
    let path = env
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.as_str());
    let (bridge, user_agent) = match start_bridge(&relay, &home, path, &out) {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    let mut child = match Command::new(&relay.program)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return fail(format!("cannot start {}: {e}", relay.program.display())),
    };
    let ws = match handshake(&mut child, &relay.storage) {
        Ok(ws) => ws,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return fail(format!("localharness handshake: {e}"));
        }
    };
    line(
        &out,
        &json!({ "relay": "ready", "bridge": format!("http://127.0.0.1:{bridge}"), "pid": child.id(),
                 "user_agent": user_agent }),
    );
    let code = pump(ws, &mut child, &out);
    end(&mut child);
    code
}

fn start_bridge(
    args: &RelayArgs,
    home: &Path,
    path: Option<&str>,
    out: &Out,
) -> Result<(u16, Value), String> {
    let client = args
        .oauth_client
        .as_deref()
        .map(OAuthClient::load)
        .transpose()?;
    let token = TokenSource::new(token_file(home), client, &args.token_url)?;
    let (user_agent, why_not) =
        ua::resolve(args.user_agent.as_deref(), args.agy.as_deref(), path, home);
    let mut chosen = json!({ "user_agent": user_agent, "given": args.user_agent.is_some() });
    if let Some(e) = &why_not {
        eprintln!(
            "relay: agy's User-Agent could not be read, Gemini 4 models will be refused: {e}"
        );
        chosen["error"] = json!(e);
    }
    let told = Arc::clone(out);
    let tell = Arc::new(move |v: Value| line(&told, &v));
    let bridge = Arc::new(Bridge::new(
        token,
        &args.upstream,
        args.project.clone(),
        &user_agent,
        tell,
    )?);
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("the bridge: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    Arc::clone(&bridge).keep_fresh();
    bridge.serve(listener);
    Ok((port, chosen))
}

type Ws = tungstenite::WebSocket<TcpStream>;

/// The largest frame or message taken from localharness (1 GiB). A resumed
/// session's whole history comes in one frame (`initializeConversationResponse`):
/// past tungstenite's 16 MiB default it was refused and the session never
/// opened.
const MAX_MESSAGE: usize = 1 << 30;

/// The WebSocket client over a connected stream, with the relay's limits.
fn connect(
    request: tungstenite::handshake::client::Request,
    stream: TcpStream,
) -> Result<Ws, String> {
    let config = tungstenite::protocol::WebSocketConfig::default()
        .max_frame_size(Some(MAX_MESSAGE))
        .max_message_size(Some(MAX_MESSAGE));
    let (ws, _) = tungstenite::client::client_with_config(request, stream, Some(config))
        .map_err(|e| format!("the WebSocket: {e}"))?;
    Ok(ws)
}

/// What a read error means: `None` when nothing has come yet (the read
/// timeout), or else why the relay ends, to be told on its standard error.
fn read_ended(e: &tungstenite::Error) -> Option<String> {
    match e {
        tungstenite::Error::Io(io)
            if matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            None
        }
        e => Some(format!("relay: the WebSocket: {e}")),
    }
}

/// `InputConfig` in, `OutputConfig` out, then the WebSocket with its key.
fn handshake(child: &mut Child, storage: &str) -> Result<Ws, String> {
    let stdin = child.stdin.as_mut().ok_or("no stdin")?;
    proto::write_framed(stdin, &proto::input_config(storage)).map_err(|e| e.to_string())?;
    let stdout = child.stdout.as_mut().ok_or("no stdout")?;
    let message = proto::read_framed(stdout, 4096).map_err(|e| e.to_string())?;
    let (port, key) = proto::output_config(&message)?;
    let mut request = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .map_err(|e| e.to_string())?;
    request.headers_mut().insert(
        "x-goog-api-key",
        key.parse().map_err(|_| "a key that is no header value")?,
    );
    let started = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => {
                let ws = connect(request, stream)?;
                ws.get_ref()
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .map_err(|e| e.to_string())?;
                return Ok(ws);
            }
            Err(e) if started.elapsed() > Duration::from_secs(10) => {
                return Err(format!("port {port}: {e}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Relays until either side ends.
fn pump(mut ws: Ws, child: &mut Child, out: &Out) -> i32 {
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for l in std::io::stdin().lock().lines() {
            let Ok(l) = l else { break };
            if !l.trim().is_empty() && tx.send(l).is_err() {
                return;
            }
        }
    });
    loop {
        loop {
            match rx.try_recv() {
                Ok(l) => {
                    if ws.send(Message::text(l)).is_err() {
                        return 0;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The adapter is gone: an orderly end.
                    let _ = ws.close(None);
                    let _ = ws.flush();
                    return 0;
                }
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                // One line each, whatever the harness's formatting.
                match serde_json::from_str::<Value>(t.as_str()) {
                    Ok(v) => line(out, &v),
                    Err(e) => eprintln!("relay: not a frame from localharness: {e}"),
                }
            }
            Ok(Message::Close(_)) => return 0,
            Ok(_) => {}
            Err(e) => {
                if let Some(why) = read_ended(&e) {
                    eprintln!("{why}");
                    return 0;
                }
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            eprintln!("relay: localharness ended: {status}");
            return 0;
        }
    }
}

/// localharness ends when its input closes; it is killed if it does not.
fn end(child: &mut Child) {
    drop(child.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// `ADAPTER --relay-version PROGRAM [ARGS...]`: the version of the harness the
/// relay runs. For localharness in its wheel, the wheel's version and the
/// first digits of the binary's SHA-256; for anything else (a fixture), what
/// `PROGRAM ARGS...` prints.
pub fn version(argv: &[String]) -> i32 {
    let Some((program, rest)) = argv.split_first() else {
        eprintln!("--relay-version needs a program");
        return 2;
    };
    let path = Path::new(program);
    if rest.is_empty() {
        let wheel = wheel_version(path).unwrap_or_else(|| "unknown".into());
        return match sha256_of(path) {
            Ok(h) => {
                println!("localharness {wheel} sha256:{}", &h[..16]);
                0
            }
            Err(e) => {
                eprintln!("{program}: {e}");
                1
            }
        };
    }
    match Command::new(program)
        .args(rest)
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => {
            print!("{}", String::from_utf8_lossy(&o.stdout));
            0
        }
        _ => 1,
    }
}

/// `google_antigravity-X.dist-info` beside the package the binary is in
/// (`.../google/antigravity/bin/localharness`).
pub fn wheel_version(binary: &Path) -> Option<String> {
    let root = binary.parent()?.parent()?.parent()?.parent()?;
    std::fs::read_dir(root).ok()?.flatten().find_map(|e| {
        let name = e.file_name().into_string().ok()?;
        let v = name
            .strip_prefix("google_antigravity-")?
            .strip_suffix(".dist-info")?;
        Some(v.to_string())
    })
}

#[cfg(test)]
mod tests {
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
}
