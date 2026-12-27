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
//! - `POST /v1/set-aside` `{conversation}`: sets the conversation kept for
//!   one project aside, before an earlier release takes over
//!   ([`daimon_core::Core::set_aside`]); `rollback-check` names which.
//!   `--all` for a conversation is every one with open work, and `--back`
//!   takes back what is aside, as each start does.
//! - `session`: the one the operator saw; another one now is refused, so a
//!   request sent again acts once.
//! - `daimon-entry sessions CONFIG...`, `daimon-entry bind CONFIG --to
//!   SESSION --reason TEXT [--session ID]`, `daimon-entry cd CONFIG PATH
//!   [--session ID]`, `daimon-entry set-aside CONFIG CONVERSATION`: the same
//!   requests to the running entry of a config, found by its `ready_file`.
//!   `set-aside CONFIG --all` is done in the store itself where no entry runs.

use std::path::Path;
use std::time::{Duration, Instant};

use daimon_core::host::{Host, HostHandle};
use daimon_core::ids::{ConversationId, SessionId, Timestamp};
use daimon_core::{Core, CoreError};
use serde_json::{Value, json};

use crate::http;
use crate::operator::{answer, ask, authorized, operator, status_of};

/// How long `cd` waits for the harness to confirm.
const CONFIRM: Duration = Duration::from_secs(30);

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
    SetAside {
        conversation: ConversationId,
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
        "/v1/set-aside" => Asked::SetAside {
            conversation: ConversationId::new(
                take("conversation")?.ok_or("name the conversation to set aside")?,
            ),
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
    let known =
        ["/v1/sessions", "/v1/bind", "/v1/cd", "/v1/set-aside"].contains(&req.path.as_str());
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
    if let Asked::SetAside { conversation } = &asked {
        match conversation.as_str() {
            "--all" => return all_aside(&mut host.core, conv, now),
            "--back" => {
                host.core.bring_back(now)?;
                return Ok(json!({ "back": conv }));
            }
            _ => {}
        }
        let of = |p: &daimon_core::ProjectView| &p.conversation == conversation;
        if !host.core.projects_of(conv).iter().any(of) {
            return Err(CoreError::UnknownConversation(conversation.clone()));
        }
        let done = host.core.set_aside(now, conversation)?;
        return Ok(json!({ "conversation": conversation, "done": done }));
    }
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
        Asked::List | Asked::SetAside { .. } => {}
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
            "set-aside" => "set-aside <config.json> CONVERSATION | --all | --back",
            _ => "sessions <config.json>...",
        };
        (2, format!("usage: daimon-entry {how}"))
    };
    let (config, rest) = args.split_first().ok_or_else(usage)?;
    if name == "sessions" {
        let all = args.iter().map(|c| ask(c, "/v1/sessions", &json!({})));
        return Ok(all.collect::<Result<Vec<_>, _>>()?.join("\n"));
    }
    if name == "set-aside" {
        let [conversation] = rest else {
            return Err(usage());
        };
        if let Some(done) = in_the_store(config, conversation).map_err(|e| (1, e))? {
            return Ok(done);
        }
        return ask(
            config,
            "/v1/set-aside",
            &json!({ "conversation": conversation }),
        );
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

/// Sets every conversation kept for a project aside that has open work.
fn all_aside(core: &mut Core, home: &ConversationId, now: Timestamp) -> Result<Value, CoreError> {
    let open: Vec<_> = core.project_work(home).into_iter().map(|w| w.0).collect();
    for id in &open {
        core.set_aside(now, id)?;
    }
    Ok(json!({ "set_aside": open }))
}

/// `--all` and `--back` where no entry runs, holding its place meanwhile; the
/// next start takes back what is aside. None: one runs, and is asked.
fn in_the_store(config: &str, conversation: &str) -> Result<Option<String>, String> {
    if !["--all", "--back"].contains(&conversation) {
        return Ok(None);
    }
    let config = crate::Config::read(Path::new(config))?;
    let key = daimon_engine_flag::ConversationKey::new(&config.conversation.id);
    let Ok(_writer) = crate::writer_lock(&config.flag_store, &key) else {
        return Ok(None);
    };
    let home = ConversationId::new(&config.conversation.id);
    if conversation == "--back" {
        return Ok(Some(json!({ "back": home }).to_string()));
    }
    let store = daimon_core::Store::open(&config.dir.join("core.sqlite"));
    let store = store.map_err(|e| e.to_string())?;
    let now = Timestamp::now();
    let mut core =
        Core::open(store, crate::core_config(&config), now).map_err(|e| e.to_string())?;
    let done = all_aside(&mut core, &home, now).map_err(|e| e.to_string())?;
    Ok(Some(done.to_string()))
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
                Err((
                    1,
                    format!(
                        "the harness did not take it: the session stays in {}",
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
            ("/v1/set-aside", "{}"),
            ("/v1/cd", r#"{"workspace":"/nonexistent/x"}"#),
        ] {
            assert!(read(path, body.as_bytes()).is_err(), "{path} {body}");
        }
    }
}
