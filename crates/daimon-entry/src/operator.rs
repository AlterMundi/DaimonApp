//! The operator's controls on the status port: authenticated by a secret
//! only the entry's user can read (`control_secret`), never a human's
//! command, for the body's operator acting on the conversation it serves.
//!
//! - `POST /v1/renew` `{reason, session?, leave_out?}` with
//!   `Authorization: Bearer <secret>`: renews the conversation's native
//!   session on the same harness ([`daimon_core::Core::renew_session`]) when
//!   it is at rest, seeded with the core's continuity seed. `session`: the
//!   session the operator saw (`/v1/observe`); another one now is refused,
//!   so a request sent again renews once.
//! - `POST /v1/renew-file` `{reason, seed_file, session?, leave_out?}`: the same with a
//!   given seed, of any size up to [`MAX_SEED_FILE`] bytes, read by the
//!   entry from `seed_file`: an absolute path to a regular file of the
//!   entry's user, owner-only (no group or other permission bits), not a
//!   symlink, UTF-8 ([`seed_file`]). The one way a seed travels: never in a
//!   request body. A path of its own, so an entry from before it answers 404
//!   and renews nothing (review r8 of #1838: an older entry ignored the
//!   field and renewed from its default seed).
//!   `leave_out`, in both: stretches of the conversation that are not
//!   carried on, because its person asked so ([`stretches`]). The record
//!   given back after a compaction and the `history` tool leave them out,
//!   and nothing is deleted. The seed is whoever renews' to write without
//!   them.
//!   Both refuse, before anything changes, a body that is not an object, a
//!   field they do not know (`seed` included), or a field that is not a
//!   string.
//! - `daimon-entry renew <config.json> --reason TEXT [--seed-file PATH]
//!   [--session ID] [--leave-out FROM-TO,FROM-]`: the same request to the running entry, found by its
//!   `ready_file`; with `--seed-file`, always to `/v1/renew-file` (the file
//!   checked as the entry checks it first), and an entry that does not offer
//!   it is reported, never asked another way.

use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::Duration;

use daimon_core::CoreError;
use daimon_core::host::{Host, HostHandle};
use daimon_core::ids::{ConversationId, SessionId, Timestamp};
use daimon_core::model::{Author, LeftOut};
use rustix::fs::OFlags;
use serde_json::{Value, json};

use crate::{Config, http, media};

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

/// The path of the file-backed renewal.
const RENEW_FILE: &str = "/v1/renew-file";

/// The text of a seed file the entry reads for the operator: an absolute path
/// to a regular file (not followed through a symlink) of this user, owner-only
/// (no group or other permission bits), UTF-8 without NUL, not blank, at most
/// [`MAX_SEED_FILE`] bytes. Checked on the opened file, not on its name.
pub(crate) fn seed_file(path: &str) -> Result<String, String> {
    if !Path::new(path).is_absolute() {
        return Err(format!("seed_file {path}: not an absolute path"));
    }
    let at = Path::new(path);
    let unread = |e: std::io::Error| format!("seed_file {path}: it cannot be read ({e})");
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(at)
        .map_err(unread)?;
    let meta = file.metadata().map_err(unread)?;
    if !meta.is_file() {
        return Err(format!("seed_file {path}: not a regular file"));
    }
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(format!(
            "seed_file {path}: not owner-only (this user's, no group or other permission bits: chmod go-rwx)"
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
pub(crate) fn authorized(secret: &str, header: Option<&str>) -> bool {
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
    let file = match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/v1/renew") => false,
        ("POST", RENEW_FILE) => true,
        _ => return None,
    };
    let Some(secret) = secret else {
        return Some(answer(
            404,
            "operator controls are off: the entry has no control_secret",
        ));
    };
    if !authorized(secret, req.authorization.as_deref()) {
        return Some(answer(401, "not authorized"));
    }
    let fields = match request_fields(&req.body, file) {
        Ok(f) => f,
        Err(e) => return Some(answer(400, &e)),
    };
    let Some(reason) = fields.reason else {
        return Some(answer(400, "a renewal names its reason"));
    };
    let seed = match fields.seed_file {
        Some(path) => match seed_file(&path) {
            Ok(seed) => Some(seed),
            Err(e) => return Some(answer(400, &e)),
        },
        None if file => return Some(answer(400, "a file-backed renewal names its seed_file")),
        None => None,
    };
    let left = match stretches(fields.leave_out.as_deref()) {
        Ok(left) => left,
        Err(e) => return Some(answer(400, &e)),
    };
    let expected = fields.session.map(SessionId::new);
    let conv = ConversationId::new(conversation);
    let got = handle
        .call(move |host: &mut Host| renew(host, &conv, reason, seed, expected.as_ref(), left));
    Some(match got {
        Some(Ok(renewed)) => (200, renewed.to_string()),
        Some(Err(e)) => answer(status_of(&e), &e.to_string()),
        None => answer(503, "the entry is stopping"),
    })
}

/// The fields of a renewal request, every one a string when present.
#[derive(Debug, Default)]
struct Fields {
    reason: Option<String>,
    seed_file: Option<String>,
    session: Option<String>,
    leave_out: Option<String>,
}

/// The stretches of a `leave_out`: `FROM-TO`, or `FROM-` until now, in
/// milliseconds since 1970, comma-separated.
pub(crate) fn stretches(said: Option<&str>) -> Result<Vec<LeftOut>, String> {
    let now = Timestamp::now();
    let one = |s: &str| {
        let (from, to) = s.trim().split_once('-')?;
        let to = if to.is_empty() {
            now
        } else {
            Timestamp(to.parse().ok()?)
        };
        let from = Timestamp(from.parse().ok()?);
        (from <= to && to <= now).then_some(LeftOut { from, to })
    };
    let said = said.iter().flat_map(|s| s.split(','));
    said.map(|s| {
        one(s).ok_or_else(|| {
            format!("leave_out {s:?} is not FROM-TO, or FROM-, in the past and in milliseconds since 1970")
        })
    })
    .collect()
}

/// The request's fields, checked before anything changes: an object, only
/// the fields of its path (`seed_file` only on `/v1/renew-file`), each a
/// string. A seed never comes inline.
fn request_fields(body: &[u8], file: bool) -> Result<Fields, String> {
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(body) else {
        return Err("the body is not a JSON object".into());
    };
    let mut out = Fields::default();
    for (key, value) in body {
        let Value::String(text) = value else {
            return Err(format!("{key} is not a string"));
        };
        match (key.as_str(), file) {
            ("reason", _) => out.reason = Some(text),
            ("session", _) => out.session = Some(text),
            ("leave_out", _) => out.leave_out = Some(text),
            ("seed", _) => {
                return Err(format!(
                    "a seed is not sent in the request: it goes as an owner-only seed_file to {RENEW_FILE}"
                ));
            }
            ("seed_file", true) => out.seed_file = Some(text),
            ("seed_file", false) => {
                return Err(format!("seed_file belongs to {RENEW_FILE}, not /v1/renew"));
            }
            _ => return Err(format!("{key} is not a field of this request")),
        }
    }
    Ok(out)
}

/// Renews the session if it is still the one expected, in one operation of
/// the host's thread (its worker seen to end first, `Host::renew_session`):
/// what the core answers, with the sessions.
fn renew(
    host: &mut Host,
    conv: &ConversationId,
    reason: String,
    seed: Option<String>,
    expected: Option<&SessionId>,
    leave_out: Vec<LeftOut>,
) -> Result<Value, CoreError> {
    let current = host
        .core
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
    let session = host.renew_session(conv, operator(), reason, seed)?;
    if !leave_out.is_empty() {
        host.core.leave_out(Timestamp::now(), conv, leave_out)?;
    }
    Ok(json!({ "previous": current, "session": session }))
}

pub(crate) fn status_of(e: &CoreError) -> u16 {
    match e {
        CoreError::Busy(_) | CoreError::StillStopping(..) | CoreError::Rejected(_) => 409,
        CoreError::NoHarness(_) | CoreError::UnknownConversation(_) => 404,
        _ => 500,
    }
}

pub(crate) fn answer(status: u16, error: &str) -> (u16, String) {
    (status, json!({ "error": error }).to_string())
}

/// `daimon-entry renew <config.json> --reason TEXT [--seed-file PATH]
/// [--session ID] [--leave-out FROM-TO,FROM-]`: asks the running entry; the exit code says how it went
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

/// The request `daimon-entry renew` sends: the config path, the endpoint and
/// the body, decided before anything is sent.
fn request(args: &[String]) -> Result<(&String, &'static str, Value), (i32, String)> {
    let usage = || {
        (
            2,
            "usage: daimon-entry renew <config.json> --reason TEXT [--seed-file PATH] [--session ID] [--leave-out FROM-TO,FROM-]"
                .to_string(),
        )
    };
    let (path, rest) = args.split_first().ok_or_else(usage)?;
    let mut body = json!({});
    let mut seed_path = None;
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or_else(usage)?;
        match flag.as_str() {
            "--reason" => body["reason"] = json!(value),
            "--session" => body["session"] = json!(value),
            "--leave-out" => body["leave_out"] = json!(value),
            "--seed-file" => seed_path = Some(value.clone()),
            _ => return Err(usage()),
        }
    }
    if body["reason"].as_str().is_none_or(|r| r.trim().is_empty()) {
        return Err(usage());
    }
    // A seed goes only as a file the entry reads, checked here as it will be there.
    let mut target = "/v1/renew";
    if let Some(value) = seed_path {
        let path = absolute(&value).map_err(|e| (2, format!("seed {value}: {e}")))?;
        seed_file(&path).map_err(|e| (2, e))?;
        body["seed_file"] = json!(path);
        target = RENEW_FILE;
    }
    // It must fit a request: a reason or session too long is said here, not by the entry.
    let size = body.to_string().len();
    if size > http::MAX_BODY {
        return Err((
            2,
            format!(
                "the request is {size} bytes, over the {} an entry takes: shorten --reason",
                http::MAX_BODY
            ),
        ));
    }
    Ok((path, target, body))
}

fn cli_inner(args: &[String]) -> Result<String, (i32, String)> {
    let (path, target, body) = request(args)?;
    let config = Config::read(Path::new(path)).map_err(|e| (2, e))?;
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
        &format!("http://{status}{target}"),
        &headers,
        body.to_string().as_bytes(),
        Duration::from_secs(30),
    );
    match sent {
        http::Sent::Answered { status: 200, body } => {
            Ok(String::from_utf8_lossy(&body).into_owned())
        }
        http::Sent::Answered { status: 404, body }
            if target == RENEW_FILE
                && serde_json::from_slice::<Value>(&body)
                    .is_ok_and(|b| b["error"] == "not found") =>
        {
            Err((
                1,
                format!(
                    "the entry at {status} does not offer {RENEW_FILE} (a release before it): nothing \
                     was renewed. Upgrade the entry first, or renew without --seed-file (the \
                     core's continuity seed)"
                ),
            ))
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

/// Sends an operator's request to the running entry of a config, found by its
/// `ready_file`: its answer, or the exit code and what to say.
pub(crate) fn ask(path: &str, target: &str, body: &Value) -> Result<String, (i32, String)> {
    let config = Config::read(Path::new(path)).map_err(|e| (2, e))?;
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
        &format!("http://{status}{target}"),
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

/// An absolute form of a path without resolving its final component (a
/// symlink there stays one, and the entry refuses it as the CLI did).
fn absolute(path: &str) -> std::io::Result<String> {
    let p = Path::new(path);
    let name = p
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    let parent = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => std::fs::canonicalize(d)?,
        _ => std::env::current_dir()?,
    };
    Ok(parent.join(name).display().to_string())
}

/// The status port the running entry wrote to its `ready_file`.
pub(crate) fn ready_status(ready: &Path) -> Result<String, String> {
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
        let ahead = ["--reason", "r", "--leave-out", "1-99999999999999"];
        assert_eq!(cli_inner(&args(&ahead)).unwrap_err().0, 1);
        let first = [
            "--reason",
            "refused thread",
            "--session",
            "100:8~1",
            "--leave-out",
            "1-2,3-",
        ];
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
        assert!(open.0 == 2 && open.1.contains("owner-only"), "{open:?}");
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
        // Review r8: a field of the wrong type, of the other path or unknown
        // is refused before anything changes (the session stays ~3).
        let send = |path: &str, body: &Value| match http::post(
            &format!("http://{addr}{path}"),
            &[("Authorization", format!("Bearer {secret}").as_str())],
            body.to_string().as_bytes(),
            Duration::from_secs(10),
        ) {
            http::Sent::Answered { status, body } => {
                (status, String::from_utf8_lossy(&body).into_owned())
            }
            other => panic!("{other:?}"),
        };
        for (path, body) in [
            (RENEW_FILE, json!({"reason": "r", "seed_file": 7})),
            (
                RENEW_FILE,
                json!({"reason": "r", "seed_file": seed_arg, "seed": "x"}),
            ),
            (RENEW_FILE, json!({"reason": "r"})),
            ("/v1/renew", json!({"reason": "r", "seed_file": seed_arg})),
            ("/v1/renew", json!({"reason": "r", "seed": 7})),
            (
                "/v1/renew",
                json!({"reason": "r", "seed": "an inline seed"}),
            ),
            ("/v1/renew", json!({"reason": "r", "session": 3})),
            ("/v1/renew", json!({"reason": "r", "seeds": "x"})),
            ("/v1/renew", json!(["reason"])),
        ] {
            let (status, said) = send(path, &body);
            assert_eq!(status, 400, "{path} {body}: {said}");
        }
        assert_eq!(session().as_deref(), Some("100:8~3"));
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
                .contains("owner-only")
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

    /// One seed transport: any seed, small or large, goes as an owner-only
    /// file to `/v1/renew-file`, read bounded and never through a final
    /// symlink; never inline.
    #[test]
    fn a_seed_goes_only_as_a_file() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let file = |name: &str, body: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, body).unwrap_or_else(|e| panic!("{e}"));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))
                .unwrap_or_else(|e| panic!("{e}"));
            p.display().to_string()
        };
        let args = |seed: &str| {
            [
                "c.json",
                "--reason",
                "r",
                "--session",
                "100:8~1",
                "--seed-file",
                seed,
            ]
            .map(str::to_string)
            .to_vec()
        };
        let small = file("small.md", b"a short seed");
        let a = args(&small);
        let (_, target, body) = request(&a).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(
            (target, body["seed_file"].as_str()),
            (RENEW_FILE, Some(small.as_str()))
        );
        assert!(body.get("seed").is_none());
        // Without a seed: /v1/renew, the core's continuity seed.
        let plain = ["c.json", "--reason", "r"].map(str::to_string).to_vec();
        let (_, target, body) = request(&plain).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!((target, body), ("/v1/renew", json!({"reason": "r"})));
        // 40,000 backslashes: 40 kB on disk, 80 kB once escaped in JSON.
        let escaped = file("escaped.md", &vec![b'\\'; 40_000]);
        let a = args(&escaped);
        let (_, target, body) = request(&a).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(target, RENEW_FILE);
        assert_eq!(body["seed_file"].as_str(), Some(escaped.as_str()));
        assert!(body.get("seed").is_none() && body.to_string().len() < http::MAX_BODY);
        // A symlink to a good file: refused by the CLI as the entry refuses it.
        let link = dir.path().join("link.md");
        std::os::unix::fs::symlink(&escaped, &link).unwrap_or_else(|e| panic!("{e}"));
        let a = args(&link.display().to_string());
        assert_eq!(request(&a).unwrap_err().0, 2);
        let a = args(&dir.path().display().to_string());
        assert_eq!(request(&a).unwrap_err().0, 2);
        // A reason too long for any request: refused before anything is sent.
        let mut a = args(&escaped);
        a[2] = "r".repeat(http::MAX_BODY);
        let (code, message) = request(&a).unwrap_err();
        assert_eq!(code, 2);
        assert!(message.contains("shorten --reason"), "{message}");
    }

    /// Review r8: an entry from before `/v1/renew-file` answers it 404 (as
    /// its status port answers any path it does not know); the CLI says so
    /// and never sends the renewal another way.
    #[test]
    fn a_large_seed_is_not_sent_to_an_entry_without_seed_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let secret = "k".repeat(40);
        let secret_file = dir.path().join("control.secret");
        std::fs::write(&secret_file, &secret).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| panic!("{e}"));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let asked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        {
            let asked = asked.clone();
            std::thread::spawn(move || {
                http::serve(&listener, move |req| {
                    asked
                        .lock()
                        .unwrap_or_else(|e| panic!("{e}"))
                        .push(req.path.clone());
                    answer(404, "not found")
                });
            });
        }
        let ready = dir.path().join("ready");
        std::fs::write(&ready, json!({ "status": addr.to_string() }).to_string())
            .unwrap_or_else(|e| panic!("{e}"));
        let config = dir.path().join("config.json");
        let c = json!({
            "dir": dir.path(), "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
            "flag_store": dir.path().join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
            "status": "127.0.0.1:0", "ready_file": ready,
            "human": "100", "being": "b", "embodiment": "e", "control_secret": secret_file,
        });
        std::fs::write(&config, c.to_string()).unwrap_or_else(|e| panic!("{e}"));
        let seed = dir.path().join("seed.md");
        std::fs::write(&seed, "x".repeat(136_000)).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&seed, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| panic!("{e}"));
        let args = [
            config.display().to_string(),
            "--reason".into(),
            "a large seed".into(),
            "--seed-file".into(),
            seed.display().to_string(),
        ];
        let got = cli_inner(&args).unwrap_err();
        assert!(
            got.0 == 1 && got.1.contains("does not offer /v1/renew-file"),
            "{got:?}"
        );
        assert_eq!(
            *asked.lock().unwrap_or_else(|e| panic!("{e}")),
            [RENEW_FILE.to_string()]
        );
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
