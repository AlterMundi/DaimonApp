//! The owner's session controls on the status port (`owner-socket`), beside
//! the renewal (operator.rs) and authenticated the same way
//! (`control_secret`), always attributed to the operator. Every field of a
//! request is a string, and an unknown one refuses it before anything
//! changes.
//!
//! - `POST /v1/sessions` `{}`: the sessions of the conversation, the archived
//!   ones too: ids, states and counts, never a text of the conversation.
//! - `POST /v1/bind` `{to, reason, session?}`: goes on with the native
//!   session of `to`, an archived session of this conversation
//!   ([`Host::bind_session`]); refused unless the conversation is wholly at
//!   rest. The replaced one stays archived by name, and binding it undoes
//!   this. Also the repair of a wrong binding.
//! - `POST /v1/cd` `{workspace, session?}`: moves the session to another
//!   directory ([`daimon_core::Core::relocate`]), at rest only; it is done
//!   when the harness confirms it (`relocating_to` is null then).
//! - `session`: the one the operator saw; another one now is refused, so a
//!   request sent again acts once.
//! - `daimon-entry sessions CONFIG...`, `daimon-entry bind CONFIG --to
//!   SESSION --reason TEXT [--session ID]`, `daimon-entry cd CONFIG PATH
//!   [--session ID]`: the same requests to the running entry of a config,
//!   found by its `ready_file`.
//! - `daimon-entry close-projects CONFIG --reason TEXT`: closes what a turn has of
//!   something heard, and what is open in the conversations kept for projects
//!   ([`daimon_core::Core::close_projects`]), by a person's order, for an
//!   earlier release that is to serve. It works on the store, holding the place of the entry, which must not run: nothing is
//!   asked of one that may not answer. Sent again it closes and says what is
//!   left. `scripts/topic/daimon-release close-projects` stops the entry first
//!   and starts it again.

use std::path::Path;
use std::time::{Duration, Instant};

use daimon_core::host::{Host, HostHandle};
use daimon_core::ids::{ConversationId, SessionId, Timestamp};
use daimon_core::{Core, CoreError};
use serde_json::{Value, json};

use crate::http;
use crate::operator::{answer, ask, authorized, operator, status_of};

/// How long `cd` waits for what became of the move. More than an adapter may
/// take to say it: its limit for a start (the longest is 60 s, of ACP and of
/// `agy-sdk`), and at most two of them again to open where it was.
const CONFIRM: Duration = Duration::from_secs(200);

/// A request, read whole before anything changes.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    List,
    Bind {
        to: SessionId,
        reason: String,
        seen: Option<SessionId>,
    },
    Cd {
        workspace: String,
        seen: Option<SessionId>,
    },
}

fn read(path: &str, body: &[u8]) -> Result<Asked, String> {
    let Ok(Value::Object(mut body)) = serde_json::from_slice::<Value>(body) else {
        return Err("the body is not a JSON object".into());
    };
    let mut take = |key: &str| match body.remove(key) {
        None => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s)),
        Some(_) => Err(format!("{key} is not a string with text")),
    };
    let asked = match path {
        "/v1/bind" => Asked::Bind {
            to: SessionId::new(take("to")?.ok_or("a binding names the session: to")?),
            reason: take("reason")?.ok_or("a binding names its reason")?,
            seen: take("session")?.map(SessionId::new),
        },
        "/v1/cd" => Asked::Cd {
            workspace: take("workspace")?.ok_or("a move names its workspace")?,
            seen: take("session")?.map(SessionId::new),
        },
        _ => Asked::List,
    };
    if let Asked::Cd { workspace, .. } = &asked
        && !(Path::new(workspace).is_absolute() && Path::new(workspace).is_dir())
    {
        return Err(format!(
            "{workspace} is not the absolute path of a directory"
        ));
    }
    match body.keys().next() {
        Some(key) => Err(format!("{key} is not a field of this request")),
        None => Ok(asked),
    }
}

/// One session control of the status port; `None`: not one of them.
pub(crate) fn serve(
    handle: &HostHandle,
    conversation: &str,
    secret: Option<&str>,
    req: &http::Request,
) -> Option<(u16, String)> {
    let known = ["/v1/sessions", "/v1/bind", "/v1/cd"].contains(&req.path.as_str());
    if req.method != "POST" || !known {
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
    let asked = match read(&req.path, &req.body) {
        Ok(asked) => asked,
        Err(e) => return Some(answer(400, &e)),
    };
    let conv = ConversationId::new(conversation);
    Some(match handle.call(move |host| act(host, &conv, asked)) {
        Some(Ok(done)) => (200, done.to_string()),
        Some(Err(e)) => answer(status_of(&e), &e.to_string()),
        None => answer(503, "the entry is stopping"),
    })
}

/// Does it, in one operation of the host's thread: the sessions as they are
/// then, with what was done.
fn act(host: &mut Host, conv: &ConversationId, asked: Asked) -> Result<Value, CoreError> {
    let now = daimon_core::ids::Timestamp::now();
    let (Asked::Bind { seen, .. } | Asked::Cd { seen, .. }) = &asked else {
        return list(host, conv);
    };
    let current = (host.core.sessions(conv)?.into_iter())
        .find(|s| s.current)
        .map(|s| s.session);
    if seen.is_some() && *seen != current {
        return Err(CoreError::Rejected(format!(
            "the session is {}, not the one named: nothing was changed",
            current.map_or_else(|| "none".into(), |s| s.0)
        )));
    }
    match asked {
        Asked::Bind { to, reason, .. } => {
            host.bind_session(conv, &to, operator(), reason)?;
        }
        Asked::Cd { workspace, .. } => {
            host.core.check_relocate(conv)?;
            host.core.relocate(now, conv, workspace)?;
        }
        Asked::List => {}
    }
    list(host, conv)
}

fn list(host: &Host, conv: &ConversationId) -> Result<Value, CoreError> {
    let sessions = host.core.sessions(conv)?;
    let seen = host.core.observe();
    let view = (seen.conversations.iter())
        .find(|c| &c.id == conv)
        .ok_or_else(|| CoreError::UnknownConversation(conv.clone()))?;
    let queued = (seen.originals.iter())
        .filter(|o| &o.conversation == conv && o.outcome == "queued")
        .count();
    Ok(json!({
        "conversation": conv,
        "workspace": view.workspace,
        "relocating_to": view.relocating_to,
        "stopped": view.stopped,
        "queued": queued,
        "sessions": sessions,
    }))
}

/// `daimon-entry sessions|bind|cd`: the exit code says how it went (0 done,
/// 1 refused or failed, 2 a bad invocation).
pub(crate) fn cli(name: &str, args: &[String]) -> i32 {
    match cli_inner(name, args) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry {name}: {e}");
            code
        }
    }
}

fn cli_inner(name: &str, args: &[String]) -> Result<String, (i32, String)> {
    let usage = || {
        let how = match name {
            "bind" => "bind <config.json> --to SESSION --reason TEXT [--session ID]",
            "cd" => "cd <config.json> PATH [--session ID]",
            "close-projects" => "close-projects <config.json> --reason TEXT",
            _ => "sessions <config.json>...",
        };
        (2, format!("usage: daimon-entry {how}"))
    };
    let (config, rest) = args.split_first().ok_or_else(usage)?;
    if name == "sessions" {
        let all = args.iter().map(|c| ask(c, "/v1/sessions", &json!({})));
        return Ok(all.collect::<Result<Vec<_>, _>>()?.join("\n"));
    }
    if name == "close-projects" {
        let [flag, why] = rest else {
            return Err(usage());
        };
        if flag != "--reason" || why.trim().is_empty() {
            return Err(usage());
        }
        return close_projects(config, why.trim());
    }
    let mut body = json!({});
    let mut rest = rest.iter();
    if name == "cd" {
        let path = rest.next().ok_or_else(usage)?;
        let path = std::fs::canonicalize(path).map_err(|e| (2, format!("{path}: {e}")))?;
        body["workspace"] = json!(path);
    }
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or_else(usage)?;
        match (name, flag.as_str()) {
            (_, "--session") => body["session"] = json!(value),
            ("bind", "--to") => body["to"] = json!(value),
            ("bind", "--reason") => body["reason"] = json!(value),
            _ => return Err(usage()),
        }
    }
    if name == "bind" {
        if body["to"].is_null() || body["reason"].is_null() {
            return Err(usage());
        }
        return ask(config, "/v1/bind", &body);
    }
    let asked = ask(config, "/v1/cd", &body)?;
    settled(config, &body["workspace"], asked)
}

/// What `close-projects` ends with when that is so (`daimon-release` reads it).
const NOT_TOLD: i32 = 3;

/// How long `close-projects` waits for the place of the entry. A stop of the
/// unit ends its main process only, and an alert that `start-topic` was giving
/// (`not-opened`, `keeps-ending`) goes on: this is what it gives it.
const ALERTING: Duration = Duration::from_secs(60);

/// Acts on the store of a conversation whose entry is down, and keeps any
/// other from it meanwhile. `wait`: for whoever has it to let it go.
pub(crate) fn with_it_down<T>(
    config: &crate::Config,
    wait: Duration,
    act: impl FnOnce(&mut Core, Timestamp, crate::Flag) -> Result<T, String>,
) -> Result<T, String> {
    let failed = |e: &dyn std::fmt::Display| e.to_string();
    let key = daimon_engine_flag::ConversationKey::new(&config.conversation.id);
    let flag = daimon_engine_flag::FlagStore::open(&config.flag_store).map_err(|e| failed(&e))?;
    let _writer = crate::writer_lock(&config.flag_store, &key, wait)
        .map_err(|e| format!("stop its entry first, which would write over this: {e}"))?;
    let file = config.dir.join("core.sqlite");
    if !file.is_file() {
        return Err(format!("{}: there is no store", file.display()));
    }
    let store = daimon_core::Store::open(&file).map_err(|e| failed(&e))?;
    let now = Timestamp::now();
    let mut core = Core::open(store, crate::core_config(config), now).map_err(|e| failed(&e))?;
    act(&mut core, now, crate::Flag(std::sync::Mutex::new(flag)))
}

/// Closes them in the store, and then writes for whoever asked what became of
/// it: nobody else would, once an earlier release serves.
fn close_projects(config: &str, why: &str) -> Result<String, (i32, String)> {
    let config = crate::Config::read(Path::new(config)).map_err(|e| (1, e))?;
    let (closed, told) = with_it_down(&config, ALERTING, |core, now, flag| {
        let closed = core.close_projects(now, why).map_err(|e| e.to_string())?;
        Ok((closed, crate::ledger::tell(core, &config, &flag)))
    })
    .map_err(|e| (1, e))?;
    if !told {
        let why = "it is closed, and not all of who asked was told: run this again";
        return Err((NOT_TOLD, why.into()));
    }
    let closed: serde_json::Map<String, Value> = closed
        .into_iter()
        .map(|(id, open)| (id.0, json!(open)))
        .collect();
    Ok(json!({ "closed": closed }).to_string())
}

/// Waits for the harness to confirm a move.
fn settled(config: &str, to: &Value, mut said: String) -> Result<String, (i32, String)> {
    let until = Instant::now() + CONFIRM;
    loop {
        let now: Value = serde_json::from_str(&said).map_err(|e| (1, e.to_string()))?;
        if now["relocating_to"].is_null() {
            return if now["workspace"] == *to {
                Ok(said)
            } else {
                let mut all = now["sessions"].as_array().into_iter().flatten();
                let current = all.find(|s| s["current"] == true);
                let why = current.and_then(|s| s["not_moved"].as_str());
                let why = why.map_or_else(String::new, |w| format!(" ({w})"));
                let shut = if current.is_some_and(|s| s["state"] == "fenced") {
                    ", and does not open there now: it is tried again by itself"
                } else {
                    ""
                };
                Err((
                    1,
                    format!(
                        "the harness did not take it{why}: the session stays in {}{shut}",
                        now["workspace"]
                    ),
                ))
            };
        }
        if Instant::now() >= until {
            return Err((
                1,
                "asked, and the harness has not confirmed it yet: it stays asked until it does (see `daimon-entry sessions`)".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(300));
        said = ask(config, "/v1/sessions", &json!({}))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_read_whole_or_refused() {
        let id = |s: &str| SessionId::new(s);
        assert_eq!(read("/v1/sessions", b"{}"), Ok(Asked::List));
        assert_eq!(
            read(
                "/v1/bind",
                br#"{"to":"c~1","reason":"back","session":"c~2"}"#
            ),
            Ok(Asked::Bind {
                to: id("c~1"),
                reason: "back".into(),
                seen: Some(id("c~2")),
            })
        );
        assert!(read("/v1/cd", br#"{"workspace":"/"}"#).is_ok());
        for (path, body) in [
            ("/v1/sessions", r#"{"all":"yes"}"#),
            ("/v1/sessions", "[]"),
            ("/v1/bind", r#"{"to":"c~1"}"#),
            ("/v1/bind", r#"{"to":"c~1","reason":" "}"#),
            ("/v1/bind", r#"{"to":1,"reason":"back"}"#),
            ("/v1/bind", r#"{"to":"c~1","reason":"back","by":"100"}"#),
            ("/v1/cd", r#"{"workspace":"tmp"}"#),
            ("/v1/cd", r#"{"workspace":"/nonexistent/x"}"#),
        ] {
            assert!(read(path, body.as_bytes()).is_err(), "{path} {body}");
        }
    }
}
