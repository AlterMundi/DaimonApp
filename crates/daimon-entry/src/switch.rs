//! The operator's harness switch on the status port, beside the renewal
//! (operator.rs) and authenticated the same way (`control_secret`): moves the
//! served conversation to another harness while the entry runs, and back.
//!
//! - `POST /v1/switch-harness`
//!   `{harness, reason, seed_file?, session?, send_again?}`
//!   with `Authorization: Bearer <secret>`:
//!   [`daimon_core::host::Host::switch_harness`] when the conversation is
//!   wholly at rest: the previous session's worker is ended and its end
//!   observed before the new session opens or anything is offered or sent
//!   again; when it is not observed nothing is switched. An active goal is
//!   carried across, and goes on only once nothing of the conversation waits
//!   in the journal (a human's message, a voice still being written down, a
//!   Stop: `Core::ingress_accounted`). `harness` must be one this entry has
//!   an adapter for (`adapter` with `conversation.harness`, or `adapters`):
//!   the new session's worker runs that adapter, the old session's worker is
//!   ended and the session archived read-only. `session`: the session the
//!   operator saw (`/v1/observe`); another one now is refused, so a request
//!   sent again switches once. The author is always the operator, who holds
//!   the credential: a person's decision is not written in history from this
//!   route (#1870 review). The answer names the
//!   previous and the new session, the harnesses and the author, and
//!   `queued`: every original of the conversation the new session is offered
//!   (what was queued, what the previous harness refused before work and is
//!   offered now instead of at its reset, and what was sent again).
//!   `send_again`: comma-separated originals of unknown outcome on the
//!   previous harness (uncertain, kept for reconciliation, unanswered) that
//!   the decider sends again to the new session with the switch; anything
//!   else named refuses the whole request. Nothing of unknown outcome is
//!   sent again unless named.
//!   `seed_file`: the handoff the new session starts from instead of the
//!   one-line continuity seed, read by the entry (a handoff is larger than a
//!   request body may be, [`http::MAX_BODY`]): an absolute path to a regular
//!   file of the entry's user, owner-only, not a symlink, UTF-8, at most
//!   [`MAX_SEED_FILE`] bytes. The same rules as the file-backed renewal of
//!   #1838 (`/v1/renew-file`); there is no inline seed, so one transport
//!   serves every size. The request is refused, before anything changes,
//!   when it is not an object, has a field it does not know, or one that is
//!   not a string.
//! - `daimon-entry switch-harness <config.json> --harness NAME --reason TEXT
//!   [--seed-file PATH] [--session ID] [--send-again ID,ID]`: the
//!   same request to the
//!   running entry, found by its `ready_file`.
//!
//! Switching back is the same request naming the earlier harness: another
//! new session, the archived one stays archived. The entry never switches on
//! its own, nor at a start (see `bound_harness_served`).

use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::Duration;

use daimon_core::CoreError;
use daimon_core::host::{Host, HostHandle};
use daimon_core::ids::{ConversationId, HarnessName, OriginalId, SessionId};
use daimon_core::model::Author;
use rustix::fs::OFlags;
use serde_json::{Value, json};

use crate::operator::{answer, authorized, control_secret, operator, ready_status, status_of};
use crate::{Config, http};

/// The most a seed file may hold (as #1838's renewal).
pub(crate) const MAX_SEED_FILE: u64 = 4 * 1024 * 1024;

/// The text of a seed file the entry reads for the operator: an absolute path
/// to a regular file (a final symlink is not followed) of this user,
/// owner-only (no group or other permission bits), UTF-8 without NUL, not
/// blank, at most [`MAX_SEED_FILE`] bytes; checked on the opened file, not on
/// its name. The rules of `/v1/renew-file`'s `seed_file` (#1838, and the
/// small PR that brings that route alone): once it is on master this one
/// goes and the switch reads its seed through that one.
pub(crate) fn seed_file(path: &str) -> Result<String, String> {
    if !Path::new(path).is_absolute() {
        return Err(format!("seed_file {path}: not an absolute path"));
    }
    let unread = |e: std::io::Error| format!("seed_file {path}: it cannot be read ({e})");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits().cast_signed())
        .open(path)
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

/// The fields of a switch request, every one a string when present.
#[derive(Debug, Default)]
struct Fields {
    harness: Option<String>,
    reason: Option<String>,
    seed_file: Option<String>,
    session: Option<String>,
    send_again: Option<String>,
}

/// The request's fields, checked before anything changes.
fn request_fields(body: &[u8]) -> Result<Fields, String> {
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(body) else {
        return Err("the body is not a JSON object".into());
    };
    let mut out = Fields::default();
    for (key, value) in body {
        let Value::String(text) = value else {
            return Err(format!("{key} is not a string"));
        };
        let slot = match key.as_str() {
            "harness" => &mut out.harness,
            "reason" => &mut out.reason,
            "seed_file" => &mut out.seed_file,
            "session" => &mut out.session,
            "send_again" => &mut out.send_again,
            _ => return Err(format!("{key} is not a field of this request")),
        };
        *slot = Some(text);
    }
    Ok(out)
}

/// What the switch needs of the entry's configuration.
pub(crate) struct Switching {
    /// The served conversation.
    pub home: String,
    /// The harnesses this entry has an adapter for.
    pub harnesses: Vec<String>,
}

/// The switch control of the status port; `None`: not this control.
pub(crate) fn serve(
    handle: &HostHandle,
    switching: &Switching,
    secret: Option<&str>,
    req: &http::Request,
) -> Option<(u16, String)> {
    if (req.method.as_str(), req.path.as_str()) != ("POST", "/v1/switch-harness") {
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
    let fields = match request_fields(&req.body) {
        Ok(f) => f,
        Err(e) => return Some(answer(400, &e)),
    };
    let Some(reason) = fields.reason.filter(|r| !r.trim().is_empty()) else {
        return Some(answer(400, "a harness switch names its reason"));
    };
    let Some(harness) = fields.harness.filter(|h| !h.trim().is_empty()) else {
        return Some(answer(400, "a harness switch names the harness"));
    };
    if !switching.harnesses.contains(&harness) {
        return Some(answer(
            409,
            &format!(
                "this entry has no adapter for harness {harness} (it has {}): add it to `adapters` and restart the entry at rest first; nothing was switched",
                switching.harnesses.join(", ")
            ),
        ));
    }
    let by = operator();
    let seed = match fields.seed_file.as_deref().map(seed_file).transpose() {
        Ok(seed) => seed,
        Err(e) => return Some(answer(400, &e)),
    };
    let expected = fields.session.map(SessionId::new);
    let send_again: Vec<OriginalId> = fields
        .send_again
        .iter()
        .flat_map(|ids| ids.split(','))
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(OriginalId::new)
        .collect();
    let conv = ConversationId::new(&switching.home);
    let got = handle.call(move |host| {
        switch(
            host,
            &conv,
            Switch {
                harness,
                by,
                reason,
                seed,
                expected,
                send_again,
            },
        )
    });
    Some(match got {
        Some(Ok(switched)) => (200, switched.to_string()),
        Some(Err(CoreError::UnknownOriginal(id))) => answer(
            409,
            &format!("{id} is not an original of this core: nothing was switched"),
        ),
        Some(Err(e)) => answer(status_of(&e), &e.to_string()),
        None => answer(503, "the entry is stopping"),
    })
}

/// One switch request.
struct Switch {
    harness: String,
    by: Author,
    reason: String,
    seed: Option<String>,
    expected: Option<SessionId>,
    send_again: Vec<OriginalId>,
}

/// Switches if the session is still the one expected, in one operation of
/// the host's thread: what the core answers, with the sessions.
fn switch(host: &mut Host, conv: &ConversationId, s: Switch) -> Result<Value, CoreError> {
    let view = host
        .core
        .observe()
        .conversations
        .into_iter()
        .find(|c| &c.id == conv)
        .ok_or_else(|| CoreError::UnknownConversation(conv.clone()))?;
    if let Some(expected) = &s.expected
        && view.session.as_ref() != Some(expected)
    {
        return Err(CoreError::Rejected(format!(
            "the session is {}, not {expected}: nothing was switched",
            view.session.map_or_else(|| "none".into(), |s| s.0)
        )));
    }
    let session = host.switch_harness(
        conv,
        HarnessName::new(&s.harness),
        s.by.clone(),
        s.reason,
        s.seed,
        s.send_again.clone(),
    )?;
    let queued: Vec<OriginalId> = host
        .core
        .observe()
        .originals
        .into_iter()
        .filter(|o| &o.conversation == conv && o.outcome == "queued")
        .map(|o| o.id)
        .collect();
    Ok(json!({
        "previous": view.session,
        "session": session,
        "from": view.harness,
        "to": s.harness,
        "by": s.by,
        "sent_again": s.send_again,
        "queued": queued,
    }))
}

/// `daimon-entry switch-harness <config.json> --harness NAME --reason TEXT
/// [--seed-file PATH] [--session ID] [--send-again ID,ID]`: asks the running entry;
/// the exit code says how it went (0 switched, 1 refused or failed, 2 a bad
/// invocation).
pub(crate) fn cli(args: &[String]) -> i32 {
    match cli_inner(args) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry switch-harness: {e}");
            code
        }
    }
}

fn cli_inner(args: &[String]) -> Result<String, (i32, String)> {
    let usage = || {
        (
            2,
            "usage: daimon-entry switch-harness <config.json> --harness NAME --reason TEXT [--seed-file PATH] [--session ID] [--send-again ID,ID]"
                .to_string(),
        )
    };
    let (path, rest) = args.split_first().ok_or_else(usage)?;
    let mut body = json!({});
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or_else(usage)?;
        match flag.as_str() {
            "--harness" => body["harness"] = json!(value),
            "--reason" => body["reason"] = json!(value),
            "--session" => body["session"] = json!(value),
            "--send-again" => body["send_again"] = json!(value),
            "--seed-file" => {
                // Read by the entry; checked here first, so a file the entry
                // would refuse is said before anything is sent.
                let path = absolute(value).map_err(|e| (2, format!("seed {value}: {e}")))?;
                seed_file(&path).map_err(|e| (2, e))?;
                body["seed_file"] = json!(path);
            }
            _ => return Err(usage()),
        }
    }
    for needed in ["harness", "reason"] {
        if body[needed].as_str().is_none_or(|r| r.trim().is_empty()) {
            return Err(usage());
        }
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
        &format!("http://{status}/v1/switch-harness"),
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
/// symlink there stays one, and the entry refuses it).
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

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use daimon_core::events::EventKind;
    use daimon_core::host::{Host, Launcher};
    use daimon_core::ids::SystemClock;
    use daimon_core::ids::Timestamp;
    use daimon_core::{Core, Store};

    use super::*;

    struct NoHarness;
    impl Launcher for NoHarness {
        fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
            None
        }
    }

    /// The operator switches the served conversation to a harness of
    /// `adapters` through the running entry's status port, and back:
    /// authenticated, with a reason, once per session seen, always attributed
    /// to the operator (naming a human, even the conversation's own, is
    /// refused: a person's decision never comes from this credential); the
    /// first binding, from configuration, is attributed to nobody; a harness
    /// with no adapter is refused and changes nothing.
    #[test]
    fn the_operator_switches_the_harness_through_the_running_entry_and_back() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let dir = dir.path();
        let secret = "k".repeat(40);
        let secret_file = dir.join("control.secret");
        std::fs::write(&secret_file, format!("{secret}\n")).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| panic!("{e}"));
        let config_file = dir.join("config.json");
        let config = json!({
            "dir": dir, "adapter": {"program": "a", "profile": "p"},
            "adapters": {"beta": {"program": "b", "profile": "q"}},
            "conversation": {"id": "100:8", "name": "Rewrite", "harness": "alpha"},
            "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
            "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
            "human": "100", "being": "b", "embodiment": "e", "control_secret": secret_file,
        });
        std::fs::write(&config_file, config.to_string()).unwrap_or_else(|e| panic!("{e}"));
        let config: Config = serde_json::from_value(config).unwrap_or_else(|e| panic!("{e}"));
        let harnesses: Vec<String> = config
            .harness_adapters()
            .unwrap_or_else(|e| panic!("{e}"))
            .into_keys()
            .collect();
        assert_eq!(harnesses, ["alpha", "beta"]);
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
            let handle = handle.clone();
            let control = control_secret(&config).unwrap_or_else(|e| panic!("{e}"));
            let switching = Switching {
                home: "100:8".into(),
                harnesses,
            };
            std::thread::spawn(move || {
                http::serve(&listener, move |req| {
                    serve(&handle, &switching, control.as_deref(), req)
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
            &format!("http://{addr}/v1/switch-harness"),
            &[("Authorization", auth)],
            body.to_string().as_bytes(),
            Duration::from_secs(10),
        ) {
            http::Sent::Answered { status, .. } => status,
            other => panic!("{other:?}"),
        };
        let bearer = format!("Bearer {secret}");
        let to_beta = json!({ "harness": "beta", "reason": "alpha's quota is exhausted" });
        assert_eq!(post("Bearer wrong", &to_beta), 401);
        assert_eq!(post(&bearer, &json!({ "harness": "beta" })), 400);
        assert_eq!(post(&bearer, &json!({ "reason": "r" })), 400);
        assert_eq!(
            post(&bearer, &json!({ "harness": "gamma", "reason": "r" })),
            409,
            "no adapter for it"
        );
        assert_eq!(
            post(
                &bearer,
                &json!({ "harness": "beta", "reason": "r", "human": "100" })
            ),
            400,
            "the operator's credential never records the human's decision"
        );
        assert_eq!(
            post(&bearer, &json!({ "harness": "alpha", "reason": "r" })),
            409,
            "the harness it is on"
        );
        assert_eq!(
            post(
                &bearer,
                &json!({ "harness": "beta", "reason": "r", "send_again": "o-nothing" })
            ),
            409,
            "no such original"
        );
        let view = || {
            crate::call(&handle, |core, _| core.observe())
                .and_then(|o| o.conversations.into_iter().next())
                .map(|c| (c.session.map(|s| s.0), c.harness))
                .unwrap_or_default()
        };
        assert_eq!(view(), (Some("100:8~1".into()), Some("alpha".into())));
        let args = |a: &[&str]| {
            let mut v = vec![config_file.display().to_string()];
            v.extend(a.iter().map(|s| (*s).to_string()));
            v
        };
        let first = [
            "--harness",
            "beta",
            "--reason",
            "alpha's quota is exhausted",
            "--session",
            "100:8~1",
        ];
        let out = cli_inner(&args(&first)).unwrap_or_else(|e| panic!("{e:?}"));
        let out: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            out,
            json!({ "previous": "100:8~1", "session": "100:8~2", "from": "alpha", "to": "beta",
                    "by": {"kind": "module", "name": "operator"}, "sent_again": [], "queued": [] })
        );
        // Asked again for the session it saw: refused, switched once.
        let again = cli_inner(&args(&first)).unwrap_err();
        assert!(again.0 == 1 && again.1.contains("409"), "{again:?}");
        assert_eq!(view(), (Some("100:8~2".into()), Some("beta".into())));
        // A handoff larger than a request body, from a file: one others
        // can read is refused (by the CLI, and by the entry if asked
        // directly), so is a relative path, and nothing switches.
        let handoff = format!(
            "{}\nthe end of the handoff\n",
            "a line of the handoff of this conversation. ".repeat(4000)
        );
        assert!(handoff.len() > http::MAX_BODY * 2);
        let seed_path = dir.join("handoff.md");
        std::fs::write(&seed_path, &handoff).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&seed_path, std::fs::Permissions::from_mode(0o644))
            .unwrap_or_else(|e| panic!("{e}"));
        let seed_arg = seed_path.display().to_string();
        let open = cli_inner(&args(&[
            "--harness",
            "alpha",
            "--reason",
            "r",
            "--seed-file",
            &seed_arg,
        ]))
        .unwrap_err();
        assert!(open.0 == 2 && open.1.contains("owner-only"), "{open:?}");
        let direct = |seed: &str| {
            post(
                &bearer,
                &json!({ "harness": "alpha", "reason": "r", "seed_file": seed }),
            )
        };
        assert_eq!(direct(&seed_arg), 400);
        assert_eq!(direct("handoff.md"), 400, "a relative path");
        assert_eq!(
            post(
                &bearer,
                &json!({ "harness": "alpha", "reason": "r", "seed": "inline" })
            ),
            400,
            "no inline seed"
        );
        assert_eq!(
            post(&bearer, &json!({ "harness": "alpha", "reason": 3 })),
            400,
            "not a string"
        );
        assert_eq!(view(), (Some("100:8~2".into()), Some("beta".into())));
        std::fs::set_permissions(&seed_path, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| panic!("{e}"));
        // No --human flag either.
        let named = cli_inner(&args(&[
            "--harness",
            "alpha",
            "--reason",
            "r",
            "--human",
            "100",
        ]))
        .unwrap_err();
        assert_eq!(named.0, 2, "{named:?}");
        // Back, by the operator, with the handoff: a new session on alpha.
        let back = [
            "--harness",
            "alpha",
            "--reason",
            "the quota is back",
            "--session",
            "100:8~2",
            "--seed-file",
            &seed_arg,
        ];
        let out = cli_inner(&args(&back)).unwrap_or_else(|e| panic!("{e:?}"));
        let out: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (&out["previous"], &out["session"], &out["to"], &out["by"]),
            (
                &json!("100:8~2"),
                &json!("100:8~3"),
                &json!("alpha"),
                &json!({"kind": "module", "name": "operator"})
            )
        );
        assert_eq!(view(), (Some("100:8~3".into()), Some("alpha".into())));
        let switched = crate::call(&handle, |core, _| {
            core.store().events_after(0, 10_000).map(|e| {
                e.into_iter()
                    .filter_map(|(_, e)| match e.kind {
                        EventKind::HarnessSelected {
                            previous,
                            by,
                            reason,
                            ..
                        } => Some((previous.map(|p| p.0), by, reason)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
        })
        .and_then(Result::ok)
        .unwrap_or_default();
        assert_eq!(
            switched,
            [
                // The first binding, from configuration: nobody's decision.
                (None, None, None),
                (
                    Some("100:8~1".to_string()),
                    Some(operator()),
                    Some("alpha's quota is exhausted".to_string())
                ),
                (
                    Some("100:8~2".to_string()),
                    Some(operator()),
                    Some("the quota is back".to_string())
                ),
            ]
        );
        stop.store(true, Ordering::Relaxed);
        let _ = crate::call(&handle, |_, _| ());
        let _ = host.join();
    }

    #[test]
    fn without_a_control_secret_no_switch_is_served() {
        let store = Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let core = Core::open(store, daimon_core::CoreConfig::default(), Timestamp::now())
            .unwrap_or_else(|e| panic!("{e}"));
        let host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
        let switching = Switching {
            home: "100:8".into(),
            harnesses: vec!["alpha".into(), "beta".into()],
        };
        let req = http::Request {
            method: "POST".into(),
            path: "/v1/switch-harness".into(),
            authorization: Some(format!("Bearer {}", "k".repeat(40))),
            body: br#"{"harness": "beta", "reason": "r"}"#.to_vec(),
        };
        let got = serve(&host.handle(), &switching, None, &req);
        assert_eq!(got.map(|(s, _)| s), Some(404));
        let renew = http::Request {
            path: "/v1/renew".into(),
            ..req
        };
        assert!(serve(&host.handle(), &switching, None, &renew).is_none());
    }

    #[test]
    fn a_switch_without_a_harness_or_a_reason_is_a_bad_invocation() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        for bad in [
            &[][..],
            &["c.json"],
            &["c.json", "--harness", "other"],
            &["c.json", "--reason", "r"],
            &["c.json", "--harness", "other", "--reason", " "],
            &["c.json", "--harness", "other", "--reason"],
            &[
                "c.json",
                "--harness",
                "other",
                "--reason",
                "r",
                "--other",
                "x",
            ],
        ] {
            assert_eq!(cli_inner(&args(bad)).unwrap_err().0, 2, "{bad:?}");
        }
    }
}
