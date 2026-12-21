//! The operator's controls on the status port: authenticated by a secret
//! only the entry's user can read (`control_secret`), never a human's
//! command, for the body's operator acting on the conversation it serves.
//!
//! - `POST /v1/renew` `{reason, seed? | seed_file?, session?}` with
//!   `Authorization: Bearer <secret>`: renews the conversation's native
//!   session on the same harness ([`daimon_core::Core::renew_session`]) when
//!   it is at rest. `session`: the session the operator saw (`/v1/observe`);
//!   another one now is refused, so a request sent again renews once.
//!   `seed_file`: an absolute path the entry reads itself, for a seed larger
//!   than a request body may be ([`http::MAX_BODY`]): a regular file of the
//!   entry's user that nobody else can read or write, not a symlink, UTF-8,
//!   at most [`MAX_SEED_FILE`] bytes ([`seed_file`]).
//! - `daimon-entry renew <config.json> --reason TEXT [--seed-file PATH]
//!   [--session ID]`: the same request to the running entry, found by its
//!   `ready_file`. A seed that fits the request goes in it; a larger one goes
//!   as `seed_file` (so its file must be owner-only).

use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::Duration;

use daimon_core::CoreError;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, SessionId};
use daimon_core::model::Author;
use rustix::fs::OFlags;
use serde_json::{Value, json};

use crate::{Config, call, http, media};

/// Who renews through the operator's control: the body's operator, which the
/// secret authenticates (never a human of the conversation).
pub(crate) fn operator() -> Author {
    Author::Module {
        name: "operator".into(),
    }
}

/// The control secret, when the entry has one.
pub(crate) fn control_secret(config: &Config) -> Result<Option<String>, String> {
    config
        .control_secret
        .as_deref()
        .map(|p| media::owner_secret(p, "the control secret"))
        .transpose()
}

/// The most a seed file may hold.
pub(crate) const MAX_SEED_FILE: u64 = 4 * 1024 * 1024;

/// The text of a seed file the entry reads for the operator: an absolute path
/// to a regular file (not followed through a symlink) of this user that no
/// one else can read or write, UTF-8 without NUL, not blank, at most
/// [`MAX_SEED_FILE`] bytes. Checked on the opened file, not on its name.
pub(crate) fn seed_file(path: &str) -> Result<String, String> {
    let at = Path::new(path);
    if !at.is_absolute() {
        return Err(format!("seed_file {path}: not an absolute path"));
    }
    let unread = |e: std::io::Error| format!("seed_file {path}: it cannot be read ({e})");
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(at)
        .map_err(unread)?;
    let meta = file.metadata().map_err(unread)?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(format!(
            "seed_file {path}: not a regular file of this user that only it can read and write (chmod 600)"
        ));
    }
    let mut body = Vec::new();
    file.take(MAX_SEED_FILE + 1)
        .read_to_end(&mut body)
        .map_err(unread)?;
    if body.len() as u64 > MAX_SEED_FILE {
        return Err(format!(
            "seed_file {path}: over the limit of {MAX_SEED_FILE} bytes"
        ));
    }
    match String::from_utf8(body) {
        Err(_) => Err(format!("seed_file {path}: not UTF-8")),
        Ok(t) if t.contains('\0') => Err(format!("seed_file {path}: it contains a NUL byte")),
        Ok(t) if t.trim().is_empty() => Err(format!("seed_file {path}: it is empty")),
        Ok(t) => Ok(t),
    }
}

/// Whether the header carries the secret (compared in constant time).
fn authorized(secret: &str, header: Option<&str>) -> bool {
    let Some(given) = header.and_then(|h| h.strip_prefix("Bearer ")) else {
        return false;
    };
    let (a, b) = (given.trim().as_bytes(), secret.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// One operator control of the status port; `None`: not one of them.
pub(crate) fn serve(
    handle: &HostHandle,
    conversation: &str,
    secret: Option<&str>,
    req: &http::Request,
) -> Option<(u16, String)> {
    if (req.method.as_str(), req.path.as_str()) != ("POST", "/v1/renew") {
        return None;
    }
    let Some(secret) = secret else {
        return Some(answer(
            404,
            "operator controls are off: the entry has no control_secret",
        ));
    };
    if !authorized(secret, req.authorization.as_deref()) {
        return Some(answer(401, "not authorized"));
    }
    let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
        return Some(answer(400, "the body is not JSON"));
    };
    let Some(reason) = body["reason"].as_str().map(str::to_string) else {
        return Some(answer(400, "a renewal names its reason"));
    };
    let seed = match (body["seed"].as_str(), body["seed_file"].as_str()) {
        (Some(_), Some(_)) => return Some(answer(400, "a seed or a seed_file, not both")),
        (Some(seed), None) => Some(seed.to_string()),
        (None, Some(path)) => match seed_file(path) {
            Ok(seed) => Some(seed),
            Err(e) => return Some(answer(400, &e)),
        },
        (None, None) => None,
    };
    let expected = body["session"].as_str().map(SessionId::new);
    let conv = ConversationId::new(conversation);
    let got = call(handle, move |core, now| {
        renew(core, now, &conv, reason, seed, expected.as_ref())
    });
    Some(match got {
        Some(Ok(renewed)) => (200, renewed.to_string()),
        Some(Err(e)) => answer(status_of(&e), &e.to_string()),
        None => answer(503, "the entry is stopping"),
    })
}

/// Renews the session if it is still the one expected, in one operation of
/// the host's thread: what the core answers, with the sessions.
fn renew(
    core: &mut daimon_core::Core,
    now: daimon_core::ids::Timestamp,
    conv: &ConversationId,
    reason: String,
    seed: Option<String>,
    expected: Option<&SessionId>,
) -> Result<Value, CoreError> {
    let current = core
        .observe()
        .conversations
        .into_iter()
        .find(|c| &c.id == conv)
        .and_then(|c| c.session);
    if let Some(expected) = expected
        && current.as_ref() != Some(expected)
    {
        return Err(CoreError::Rejected(format!(
            "the session is {}, not {expected}: nothing was renewed",
            current.map_or_else(|| "none".into(), |s| s.0)
        )));
    }
    let session = core.renew_session(now, conv, operator(), reason, seed)?;
    Ok(json!({ "previous": current, "session": session }))
}

fn status_of(e: &CoreError) -> u16 {
    match e {
        CoreError::Busy(_) | CoreError::StillStopping(..) | CoreError::Rejected(_) => 409,
        CoreError::NoHarness(_) | CoreError::UnknownConversation(_) => 404,
        _ => 500,
    }
}

fn answer(status: u16, error: &str) -> (u16, String) {
    (status, json!({ "error": error }).to_string())
}

/// `daimon-entry renew <config.json> --reason TEXT [--seed-file PATH]
/// [--session ID]`: asks the running entry; the exit code says how it went
/// (0 renewed, 1 refused or failed, 2 a bad invocation).
pub(crate) fn cli(args: &[String]) -> i32 {
    match cli_inner(args) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry renew: {e}");
            code
        }
    }
}

fn cli_inner(args: &[String]) -> Result<String, (i32, String)> {
    let usage = || {
        (
            2,
            "usage: daimon-entry renew <config.json> --reason TEXT [--seed-file PATH] [--session ID]"
                .to_string(),
        )
    };
    let (path, rest) = args.split_first().ok_or_else(usage)?;
    let mut body = json!({});
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or_else(usage)?;
        match flag.as_str() {
            "--reason" => body["reason"] = json!(value),
            "--session" => body["session"] = json!(value),
            "--seed-file" => {
                let seed = std::fs::read_to_string(value)
                    .map_err(|e| (2, format!("seed {value}: {e}")))?;
                // Room for the rest of the request; a larger seed is read by the entry.
                if seed.len() + 4096 <= http::MAX_BODY {
                    body["seed"] = json!(seed);
                } else {
                    let path = std::fs::canonicalize(value)
                        .map_err(|e| (2, format!("seed {value}: {e}")))?;
                    let path = path.display().to_string();
                    seed_file(&path).map_err(|e| (2, e))?;
                    body["seed_file"] = json!(path);
                }
            }
            _ => return Err(usage()),
        }
    }
    if body["reason"].as_str().is_none_or(|r| r.trim().is_empty()) {
        return Err(usage());
    }
    let config: Config = std::fs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        .map_err(|e| (2, format!("bad config: {e}")))?;
    let secret = control_secret(&config)
        .map_err(|e| (1, e))?
        .ok_or_else(|| (1, "the entry has no control_secret".to_string()))?;
    let status = ready_status(&config.ready_file).map_err(|e| (1, e))?;
    let auth = format!("Bearer {secret}");
    let headers = [
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
    ];
    let sent = http::post(
        &format!("http://{status}/v1/renew"),
        &headers,
        body.to_string().as_bytes(),
        Duration::from_secs(30),
    );
    match sent {
        http::Sent::Answered { status: 200, body } => {
            Ok(String::from_utf8_lossy(&body).into_owned())
        }
        http::Sent::Answered { status, body } => Err((
            1,
            format!("refused ({status}): {}", String::from_utf8_lossy(&body)),
        )),
        http::Sent::Refused => Err((1, format!("the entry at {status} is not running"))),
        http::Sent::Unacknowledged => Err((
            1,
            "sent, and no answer came back: see /v1/observe before asking again".into(),
        )),
    }
}

/// The status port the running entry wrote to its `ready_file`.
fn ready_status(ready: &Path) -> Result<String, String> {
    let text = std::fs::read(ready).map_err(|e| format!("ready file {}: {e}", ready.display()))?;
    let v: Value = serde_json::from_slice(&text)
        .map_err(|e| format!("ready file {}: {e}", ready.display()))?;
    v["status"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("ready file {} names no status port", ready.display()))
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use daimon_core::host::{Host, Launcher};
    use daimon_core::ids::{HarnessName, SystemClock, Timestamp};
    use daimon_core::{Core, Store};

    use super::*;

    struct NoHarness;
    impl Launcher for NoHarness {
        fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
            None
        }
    }

    /// The operator renews the served conversation's session through the
    /// running entry's status port: authenticated, at rest, once.
    #[test]
    fn the_operator_renews_the_session_through_the_running_entry() {
        let dir = std::env::temp_dir().join(format!("operator-renew-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let secret = "k".repeat(40);
        let secret_file = dir.join("control.secret");
        std::fs::write(&secret_file, format!("{secret}\n")).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| panic!("{e}"));
        let config_file = dir.join("config.json");
        let config = json!({
            "dir": dir, "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
            "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
            "human": "100", "being": "b", "embodiment": "e", "control_secret": secret_file,
        });
        std::fs::write(&config_file, config.to_string()).unwrap_or_else(|e| panic!("{e}"));
        let config: Config = serde_json::from_value(config).unwrap_or_else(|e| panic!("{e}"));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let host = {
            let (config, stop) = (config.clone(), stop.clone());
            std::thread::spawn(move || {
                let store =
                    Store::open(&config.dir.join("core.sqlite")).unwrap_or_else(|e| panic!("{e}"));
                let mut core = Core::open(store, crate::core_config(&config), Timestamp::now())
                    .unwrap_or_else(|e| panic!("{e}"));
                crate::prepare(&mut core, &config, None).unwrap_or_else(|e| panic!("{e}"));
                let mut host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
                let _ = tx.send(host.handle());
                let _ = host.run(|| stop.load(Ordering::Relaxed));
            })
        };
        let handle = rx.recv().unwrap_or_else(|e| panic!("{e}"));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        {
            let (handle, control) = (handle.clone(), control_secret(&config));
            let control = control.unwrap_or_else(|e| panic!("{e}"));
            std::thread::spawn(move || {
                http::serve(&listener, move |req| {
                    serve(&handle, "100:8", control.as_deref(), req)
                        .unwrap_or_else(|| answer(404, "not found"))
                });
            });
        }
        std::fs::write(
            &config.ready_file,
            json!({ "status": addr.to_string() }).to_string(),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let post = |auth: &str, body: &Value| match http::post(
            &format!("http://{addr}/v1/renew"),
            &[("Authorization", auth)],
            body.to_string().as_bytes(),
            Duration::from_secs(10),
        ) {
            http::Sent::Answered { status, .. } => status,
            other => panic!("{other:?}"),
        };
        let reason = json!({ "reason": "the provider refuses the thread" });
        assert_eq!(post("Bearer wrong", &reason), 401);
        assert_eq!(post(&format!("Bearer {secret}"), &json!({})), 400);
        let session = || {
            crate::call(&handle, |core, _| core.observe())
                .and_then(|o| o.conversations.into_iter().next())
                .and_then(|c| c.session)
                .map(|s| s.0)
        };
        assert_eq!(session().as_deref(), Some("100:8~1"));
        let args = |a: &[&str]| {
            let mut v = vec![config_file.display().to_string()];
            v.extend(a.iter().map(|s| (*s).to_string()));
            v
        };
        let first = ["--reason", "refused thread", "--session", "100:8~1"];
        let out = cli_inner(&args(&first)).unwrap_or_else(|e| panic!("{e:?}"));
        let out: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(out, json!({ "previous": "100:8~1", "session": "100:8~2" }));
        // Asked again for the session it saw: refused, renewed once.
        let again = cli_inner(&args(&first)).unwrap_err();
        assert!(again.0 == 1 && again.1.contains("409"), "{again:?}");
        assert_eq!(session().as_deref(), Some("100:8~2"));
        let renewed = crate::call(&handle, |core, _| {
            let events = core.store().events_after(0, 10_000);
            events.map(|e| {
                e.into_iter()
                    .filter_map(|(_, e)| match e.kind {
                        daimon_core::events::EventKind::SessionRenewed { by, reason, .. } => {
                            Some((by, reason))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
        });
        let renewed = renewed.and_then(Result::ok).unwrap_or_default();
        assert_eq!(renewed, [(operator(), "refused thread".to_string())]);
        // A seed larger than a request body (130 kB): read by the entry from
        // an owner-only file; one others can read is refused.
        let big = format!(
            "{}\nthe end of the seed\n",
            "seed line of the conversation. ".repeat(4400)
        );
        assert!(big.len() > http::MAX_BODY * 2);
        let seed_path = dir.join("seed.md");
        std::fs::write(&seed_path, &big).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&seed_path, std::fs::Permissions::from_mode(0o644))
            .unwrap_or_else(|e| panic!("{e}"));
        let seed_arg = seed_path.display().to_string();
        let open = cli_inner(&args(&[
            "--reason",
            "a large seed",
            "--seed-file",
            &seed_arg,
        ]));
        let open = open.unwrap_err();
        assert!(open.0 == 2 && open.1.contains("chmod 600"), "{open:?}");
        std::fs::set_permissions(&seed_path, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| panic!("{e}"));
        let out = cli_inner(&args(&[
            "--reason",
            "a large seed",
            "--seed-file",
            &seed_arg,
        ]))
        .unwrap_or_else(|e| panic!("{e:?}"));
        let out: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(out, json!({ "previous": "100:8~2", "session": "100:8~3" }));
        let db = rusqlite::Connection::open(config.dir.join("core.sqlite"))
            .unwrap_or_else(|e| panic!("{e}"));
        let bodies: Vec<String> = db
            .prepare("SELECT body FROM docs WHERE body LIKE '%100:8~3%'")
            .and_then(|mut q| q.query_map([], |r| r.get(0))?.collect())
            .unwrap_or_else(|e| panic!("{e}"));
        let seeded = bodies
            .iter()
            .filter_map(|b| serde_json::from_str::<Value>(b).ok());
        let seeded: Vec<Value> = seeded.filter(|v| v["id"] == "100:8~3").collect();
        assert_eq!(seeded.len(), 1, "{bodies:?}");
        assert_eq!(seeded[0]["seed"].as_str(), Some(big.as_str()));
        stop.store(true, Ordering::Relaxed);
        let _ = crate::call(&handle, |_, _| ());
        let _ = host.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_control_secret_no_control_is_served() {
        let store = Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let core = Core::open(store, daimon_core::CoreConfig::default(), Timestamp::now())
            .unwrap_or_else(|e| panic!("{e}"));
        // Refused before the core is asked: no host needs to run.
        let host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
        let req = http::Request {
            method: "POST".into(),
            path: "/v1/renew".into(),
            authorization: Some(format!("Bearer {}", "k".repeat(40))),
            body: br#"{"reason": "r"}"#.to_vec(),
        };
        let got = serve(&host.handle(), "100:8", None, &req);
        assert_eq!(got.map(|(s, _)| s), Some(404));
        let other = http::Request {
            method: "GET".into(),
            path: "/v1/observe".into(),
            ..req
        };
        assert!(serve(&host.handle(), "100:8", None, &other).is_none());
    }

    /// A seed file the entry reads: absolute, owner-only, a regular file not
    /// reached through a symlink, UTF-8, not blank, within the limit.
    #[test]
    fn a_seed_file_is_read_only_when_it_is_the_owners_alone() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let file = |name: &str, body: &[u8], mode: u32| {
            let p = dir.path().join(name);
            std::fs::write(&p, body).unwrap_or_else(|e| panic!("{e}"));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode))
                .unwrap_or_else(|e| panic!("{e}"));
            p.display().to_string()
        };
        let good = file("good.md", b"the seed", 0o600);
        assert_eq!(seed_file(&good).as_deref(), Ok("the seed"));
        assert!(seed_file("good.md").unwrap_err().contains("absolute"));
        assert!(
            seed_file(&file("open.md", b"x", 0o640))
                .unwrap_err()
                .contains("chmod 600")
        );
        assert!(
            seed_file(&file("blank.md", b" \n", 0o600))
                .unwrap_err()
                .contains("empty")
        );
        assert!(
            seed_file(&file("bin.md", b"\xff\xfe", 0o600))
                .unwrap_err()
                .contains("UTF-8")
        );
        let over = vec![b'a'; usize::try_from(MAX_SEED_FILE).unwrap_or(usize::MAX) + 1];
        assert!(
            seed_file(&file("big.md", &over, 0o600))
                .unwrap_err()
                .contains("limit")
        );
        let link = dir.path().join("link.md");
        std::os::unix::fs::symlink(&good, &link).unwrap_or_else(|e| panic!("{e}"));
        assert!(seed_file(&link.display().to_string()).is_err());
        assert!(seed_file(&dir.path().display().to_string()).is_err());
        // Both forms at once: refused before anything is read.
        let store = Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let core = Core::open(store, daimon_core::CoreConfig::default(), Timestamp::now())
            .unwrap_or_else(|e| panic!("{e}"));
        let host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
        let secret = "k".repeat(40);
        let both = json!({"reason": "r", "seed": "a", "seed_file": good});
        let req = http::Request {
            method: "POST".into(),
            path: "/v1/renew".into(),
            authorization: Some(format!("Bearer {secret}")),
            body: both.to_string().into_bytes(),
        };
        let got = serve(&host.handle(), "100:8", Some(&secret), &req);
        assert_eq!(got.map(|(s, _)| s), Some(400));
    }

    #[test]
    fn only_the_secret_authorizes() {
        let secret = "s".repeat(32);
        assert!(authorized(&secret, Some(&format!("Bearer {secret}"))));
        assert!(!authorized(&secret, None));
        assert!(!authorized(&secret, Some(&secret)));
        assert!(!authorized(
            &secret,
            Some(&format!("Bearer {}", "s".repeat(31)))
        ));
        assert!(!authorized(
            &secret,
            Some(&format!("Bearer {}t", "s".repeat(31)))
        ));
    }

    #[test]
    fn a_renewal_without_a_reason_is_a_bad_invocation() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(cli_inner(&args(&[])).unwrap_err().0, 2);
        assert_eq!(cli_inner(&args(&["c.json"])).unwrap_err().0, 2);
        assert_eq!(cli_inner(&args(&["c.json", "--reason"])).unwrap_err().0, 2);
        assert_eq!(
            cli_inner(&args(&["c.json", "--reason", " "]))
                .unwrap_err()
                .0,
            2
        );
        assert_eq!(
            cli_inner(&args(&["c.json", "--other", "x"])).unwrap_err().0,
            2
        );
    }
}
