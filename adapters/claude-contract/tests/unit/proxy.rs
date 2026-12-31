use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Instant;

use serde_json::json;

use super::{Proxy, WAIT, digest, held};
use daimon_adapter_kit::Args;

fn args(options: &[(&str, &str)], env: &[(&str, &str)]) -> Args {
    let own = |all: &[(&str, &str)]| {
        let all = all.iter();
        all.map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    };
    Args {
        options: own(options),
        env: own(env),
        ..Args::default()
    }
}

const ON: (&str, &str) = ("seat-proxy", "on");
const SOCKET: (&str, &str) = ("ANTHROPIC_UNIX_SOCKET", "/run/x/claude.sock");
const URL: (&str, &str) = ("ANTHROPIC_BASE_URL", "http://localhost");
const PLAN: (&str, &str) = ("CLAUDE_CODE_SUBSCRIPTION_TYPE", "team");

#[test]
fn it_is_an_explicit_choice_and_never_beside_the_local_pool() {
    let pool = ("account-pool", "/p.json");
    assert_eq!(Proxy::configured(&args(&[], &[URL])), Ok(None));
    assert_eq!(Proxy::configured(&args(&[pool], &[URL])), Ok(None));
    let on = Proxy::configured(&args(&[ON], &[SOCKET, URL, PLAN]));
    assert!(on.unwrap().is_some());
    let all = [SOCKET, URL, PLAN];
    let token = ("CLAUDE_CODE_OAUTH_TOKEN", "sk-secret");
    for (options, env, says) in [
        (vec![ON, pool], all.to_vec(), "exclude each other"),
        (
            vec![ON, ("account-pool-broker", "/b.py")],
            all.to_vec(),
            "exclude each other",
        ),
        (vec![pool], all.to_vec(), "exclude each other"),
        (vec![], all.to_vec(), "needs the option seat-proxy=on"),
        (vec![("seat-proxy", "/s.sock")], all.to_vec(), "is on"),
        (vec![ON], vec![URL, PLAN], "ANTHROPIC_UNIX_SOCKET"),
        (
            vec![ON],
            vec![("ANTHROPIC_UNIX_SOCKET", "claude.sock"), URL, PLAN],
            "absolute path",
        ),
        (vec![ON], vec![SOCKET, PLAN], "ANTHROPIC_BASE_URL"),
        (
            vec![ON],
            vec![SOCKET, ("ANTHROPIC_BASE_URL", "https://u:p@else"), PLAN],
            "ANTHROPIC_BASE_URL",
        ),
        (vec![ON], vec![SOCKET, URL], "one of pro"),
        (vec![ON], vec![SOCKET, URL, PLAN, token], "holds no login"),
    ] {
        let e = Proxy::configured(&args(&options, &env)).unwrap_err();
        assert!(e.contains(says), "{e}");
        for given in ["sk-secret", "/p.json", ".sock", "u:p"] {
            assert!(!e.contains(given), "it repeats what was given: {e}");
        }
    }
}

#[test]
fn claude_gets_the_four_variables_and_no_other_way_to_pay() {
    let mut a = args(&[ON], &[SOCKET, URL, PLAN, ("LANG", "given")]);
    for name in ["ANTHROPIC_API_KEY", "CLAUDE_CODE_USE_BEDROCK"] {
        a.env.push((name.into(), "given".into()));
    }
    Proxy::configured(&a).unwrap().unwrap().route(&mut a);
    a.env.sort();
    let env: Vec<_> = a.env.iter().map(|(k, v)| (&**k, &**v)).collect();
    let token = (
        "CLAUDE_CODE_OAUTH_TOKEN",
        "seat-proxy-placeholder-not-a-credential",
    );
    assert_eq!(env, [URL, SOCKET, token, PLAN, ("LANG", "given")]);
}

/// The hashes are what `turn_digest` of `adapters/claude/account-pool.py` gives.
#[test]
fn a_text_has_the_hash_the_proxy_looks_for() {
    for (text, hash) in [
        (
            "hello there",
            "12998c017066eb0d2a70b94e6ed3192985855ce390f321bbdb832022888bd251",
        ),
        (
            " \n hi\u{1f}\n",
            "8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4",
        ),
        (
            "a<system-reminder>x\ny</system-reminder>b ",
            "fb8e20fc2e4c3f248c60c39bd652f3c1347298bb977b8b4d5903b85055620603",
        ),
        (
            "a <system-reminder>open",
            "7facd3dc2d06bc9c9b9ceac3e97dc6f286cd9bcb8b7d5f46a0be50ab6881645c",
        ),
        (
            "¿Señor?\u{a0}",
            "7e0ad9596e5ef9525d11eb6eacdf8fae5b28d34b5e5e64bc8d38bee0792bf005",
        ),
    ] {
        assert_eq!(digest(text), hash, "{text:?}");
    }
}

/// A person's message goes only once the proxy confirmed it; an automatic one
/// also after another answer, and neither where nothing listens.
#[test]
fn a_message_waits_for_what_the_proxy_says() {
    let dir = std::env::temp_dir().join(format!("seat-proxy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("s.sock");
    let _ = std::fs::remove_file(&socket);
    let at = socket.display().to_string();
    let mut proxy = Proxy::configured(&args(&[ON], &[("ANTHROPIC_UNIX_SOCKET", &at), URL, PLAN]))
        .unwrap()
        .unwrap();
    let down: Vec<_> = [true, false]
        .map(|human| proxy.announce("n", "hi", human).is_ok())
        .into();
    let listener = UnixListener::bind(&socket).unwrap();
    let serve = std::thread::spawn(move || {
        let mut asked = Vec::new();
        for answer in [
            "HTTP/1.1 204 No Content\r\n\r\n",
            "HTTP/1.1 403 No\r\n\r\n",
            "",
        ] {
            for _ in 0..2 {
                let (mut line, _) = listener.accept().unwrap();
                let mut said = String::new();
                while !said.ends_with('}') {
                    let mut piece = [0; 1024];
                    let n = line.read(&mut piece).unwrap();
                    said.push_str(std::str::from_utf8(&piece[..n]).unwrap());
                }
                line.write_all(answer.as_bytes()).unwrap();
                asked.push(said);
            }
        }
        asked
    });
    let went: Vec<_> = [true, false, true, false, true, false]
        .map(|human| proxy.announce("n", "hi", human).is_ok())
        .into();
    let asked = serve.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(down, [false, false]);
    assert_eq!(went, [true, true, false, true, false, true]);
    for (said, origin) in asked.iter().zip(["human", "automatic"].iter().cycle()) {
        assert!(said.starts_with("POST /daimon/turn-origin HTTP/1.1\r\n"));
        let body: serde_json::Value =
            serde_json::from_str(said.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            body,
            json!({ "session": "n", "textSha256": digest("hi"), "origin": origin })
        );
    }
}

/// What stands at the socket may name what pays for the turn, by one of its two
/// names, whole and in a head that ends. From then on what is not that is
/// unknown, never the name before; one that never names any says nothing.
#[test]
fn it_may_name_what_pays_for_the_turn() {
    let dir = std::env::temp_dir().join(format!("seat-proxy-route-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let long = |n: usize| {
        format!(
            "204 No\r\nX: {}\r\nX-Daimon-Route: own\r\n\r\n",
            "x".repeat(n)
        )
    };
    let head = |rest: &str| format!("204 No Content\r\n{rest}\r\n\r\n");
    let (none, own) = (head("Content-Length: 0"), head("X-Daimon-Route: own"));
    // "HTTP/1.1 " goes before each: the first ends with the last byte read.
    let most = 4096 - "HTTP/1.1 ".len() - long(0).len();
    let unknown = Some("unknown");
    // Each is one proxy, and what it says to a message and then to another.
    let proxies = [
        vec![(none.clone(), None), (none.clone(), None)],
        vec![(own.clone(), Some("own")), (none.clone(), unknown)],
        vec![
            (head("x-daimon-route:pool"), Some("pool")),
            // Not confirmed: whatever it names, it told nothing of this turn.
            ("529 No\r\nX-Daimon-Route: own\r\n\r\n".into(), unknown),
        ],
        vec![("403 No\r\nX-Daimon-Route: own\r\n\r\n".into(), None)],
        // Cut in the name, after it, and before the head ends.
        vec![("204 No\r\nX-Daimon-Route: po".into(), unknown)],
        vec![("204 No\r\nX-Daimon-Route: pool".into(), unknown)],
        vec![("204 No\r\nX-Daimon-Route: pool\r\n".into(), unknown)],
        vec![("204 No\r\nContent-Le".into(), None)],
        vec![(long(most), Some("own")), (own.clone(), Some("own"))],
        vec![(long(most + 1), unknown), (none, unknown)],
        // Not one of its names, or not one name.
        vec![(head("X-Daimon-Route: slot-1"), unknown)],
        vec![(head("X-Daimon-Route: Own"), unknown)],
        vec![(head("X-Daimon-Route:"), unknown)],
        vec![(head("X-Daimon-Route: own\r\nX-Daimon-Route: pool"), unknown)],
    ];
    for (i, says) in proxies.into_iter().enumerate() {
        let socket = dir.join(format!("{i}.sock"));
        let _ = std::fs::remove_file(&socket);
        let at = socket.display().to_string();
        let env = [("ANTHROPIC_UNIX_SOCKET", &*at), URL, PLAN];
        let mut proxy = Proxy::configured(&args(&[ON], &env)).unwrap().unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        let answers: Vec<String> = says.iter().map(|(a, _)| a.clone()).collect();
        let serve = std::thread::spawn(move || {
            for answer in answers {
                let (mut line, _) = listener.accept().unwrap();
                let mut said = String::new();
                while !said.ends_with('}') {
                    let mut piece = [0; 1024];
                    let n = line.read(&mut piece).unwrap();
                    said.push_str(std::str::from_utf8(&piece[..n]).unwrap());
                }
                // Its status line alone, and the rest a moment later.
                let (first, rest) = answer.split_once("\r\n").unwrap();
                line.write_all(format!("HTTP/1.1 {first}\r\n").as_bytes())
                    .unwrap();
                std::thread::sleep(std::time::Duration::from_millis(20));
                let _ = line.write_all(rest.as_bytes());
            }
        });
        for (answer, named) in says {
            let said = proxy.announce("n", "hi", false);
            assert_eq!(said, Ok(named), "{i}: {:.60}", answer);
        }
        serve.join().unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// One that listens and hangs: with its queue full, where connecting itself
/// waits; with room in it, where nobody answers; and one that says a byte now
/// and then. Each takes one wait in all, and neither message goes.
#[test]
fn one_that_hangs_cannot_be_reached_and_takes_one_wait() {
    let dir = std::env::temp_dir().join(format!("seat-proxy-hung-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let told = |socket: &std::path::Path| {
        let at = socket.display().to_string();
        let env = [("ANTHROPIC_UNIX_SOCKET", &*at), URL, PLAN];
        let mut proxy = Proxy::configured(&args(&[ON], &env)).unwrap().unwrap();
        for human in [true, false] {
            let began = Instant::now();
            let e = proxy.announce("n", "hi", human).unwrap_err();
            assert_eq!(e, "the seat proxy cannot be reached: timed out");
            let took = began.elapsed();
            assert!(took >= WAIT && took < WAIT + WAIT / 2, "{took:?}");
        }
    };
    let full = dir.join("full.sock");
    let listener = UnixListener::bind(&full).unwrap();
    rustix::net::listen(&listener, 0).unwrap();
    let _first = UnixStream::connect(&full).unwrap(); // the one it has room for
    let silent = dir.join("silent.sock");
    let _silent = UnixListener::bind(&silent).unwrap();
    let slow = dir.join("slow.sock");
    let drips = UnixListener::bind(&slow).unwrap();
    std::thread::spawn(move || {
        for line in drips.incoming() {
            let mut line = line.unwrap();
            for byte in b"HTTP/1.1 204" {
                std::thread::sleep(WAIT / 4);
                if line.write_all(&[*byte]).is_err() {
                    break;
                }
            }
        }
    });
    std::thread::scope(|s| {
        for socket in [&full, &silent, &slow] {
            s.spawn(|| told(socket));
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_session_the_proxy_holds_is_told_from_a_login_that_is_refused() {
    let said = |status: u64, text: &str| json!({ "api_error_status": status, "result": text });
    assert!(held(&said(
        403,
        "API Error: 403 claude_pool_session_held: velocity. ..."
    )));
    assert!(!held(&said(
        403,
        "Failed to authenticate. API Error: 403 bad"
    )));
    assert!(!held(&said(400, "claude_pool_session_held")));
}
