//! The seat proxy (`adapters/claude/seat-proxy.py`): Claude of a body that
//! holds no login. Its requests leave by a socket of that body to the pool's
//! own host, where the proxy puts a seat's credential in place of a
//! placeholder; which seat, and when it changes, is the proxy's.
//!
//! The owner selects it with `--option seat-proxy=on`, and says where it is in
//! the variables Claude itself reads, which the memory's own reader also takes
//! from the adapter's configuration: `--env ANTHROPIC_UNIX_SOCKET=SOCKET`,
//! `--env ANTHROPIC_BASE_URL=http://localhost` and
//! `--env CLAUDE_CODE_SUBSCRIPTION_TYPE=pro|max|team|enterprise`. It is never
//! beside the local pool (`pool.rs`): a session has one way to pay. The socket
//! without the option is refused too: every turn would count as automatic, with
//! nobody told.
//!
//! The proxy's breaker counts a turn as a person's only where the body told it
//! so before, as the old engine does (`declare_turn_origin` in
//! `adapters/claude/console-worker.py`). It takes one that nobody told of for
//! an automatic one, so:
//!
//! - a person's message goes to Claude only once the proxy confirmed that it
//!   knows. Until then it is refused before any work: the core keeps it, says
//!   so to the person and gives it again;
//! - an automatic turn goes also where the proxy answered something else: it
//!   counts the same. It waits only where no proxy can be reached, since no
//!   request of Claude's could be either.

use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use daimon_adapter_kit::Args;
use serde_json::{Value, json};

use crate::pool::pays_elsewhere;

const SOCKET: &str = "ANTHROPIC_UNIX_SOCKET";
const URL: (&str, &str) = ("ANTHROPIC_BASE_URL", "http://localhost");
const TOKEN: &str = "CLAUDE_CODE_OAUTH_TOKEN";
const SUBSCRIPTION: &str = "CLAUDE_CODE_SUBSCRIPTION_TYPE";
/// What the old engine gives in place of a credential. It is none.
const PLACEHOLDER: &str = "seat-proxy-placeholder-not-a-credential";
const SUBSCRIPTIONS: [&str; 4] = ["pro", "max", "team", "enterprise"];
/// How long each step of telling the proxy may take, as in the old engine.
const WAIT: Duration = Duration::from_secs(3);
/// How the proxy's answer begins once it has recorded what it was told.
const RECORDED: &[u8] = b"HTTP/1.1 204";
/// What the proxy says of a session that its breaker holds (`BREAKER_HELD` in
/// `adapters/claude/account-pool.py`): it asked no provider.
const HELD: &str = "claude_pool_session_held";

/// Why the proxy was not told who began a turn.
#[derive(Debug, PartialEq, Eq)]
enum Untold {
    /// Nothing listens there.
    Unreachable(ErrorKind),
    /// It did not confirm it: it said something else, or nothing.
    Unconfirmed,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Proxy {
    socket: PathBuf,
    subscription: String,
}

impl Proxy {
    /// The proxy the owner selected, if any. No error repeats what was given.
    pub fn configured(args: &Args) -> Result<Option<Self>, String> {
        let given = |name: &str| {
            let mut all = args.env.iter().rev();
            all.find(|(k, _)| k == name).map(|(_, v)| v.as_str())
        };
        let socket = given(SOCKET);
        let on = match args.option("seat-proxy") {
            None => false,
            Some("on") => true,
            Some(_) => return Err("seat-proxy is on, or is not given".into()),
        };
        if !on && socket.is_none() {
            return Ok(None);
        }
        if args.option("account-pool").is_some() || args.option("account-pool-broker").is_some() {
            return Err(
                "seat-proxy and account-pool exclude each other: Claude is paid by the seats of \
                 this host or through the proxy of another, never both"
                    .into(),
            );
        }
        if !on {
            return Err(format!(
                "{SOCKET} needs the option seat-proxy=on: without it the proxy is not told which \
                 turns a person began"
            ));
        }
        let socket = socket.map(PathBuf::from).filter(|s| s.is_absolute());
        let socket = socket.ok_or(format!(
            "seat-proxy needs --env {SOCKET}, the absolute path of its socket"
        ))?;
        if given(URL.0) != Some(URL.1) {
            return Err(format!("seat-proxy needs --env {}={}", URL.0, URL.1));
        }
        if given(TOKEN).is_some_and(|t| t != PLACEHOLDER) {
            return Err(format!(
                "seat-proxy takes no {TOKEN}: the body holds no login"
            ));
        }
        let subscription = given(SUBSCRIPTION).filter(|s| SUBSCRIPTIONS.contains(s));
        let subscription = subscription.ok_or(format!(
            "seat-proxy needs --env {SUBSCRIPTION}, one of {}",
            SUBSCRIPTIONS.join(", ")
        ))?;
        Ok(Some(Self {
            socket,
            subscription: subscription.into(),
        }))
    }

    /// Puts Claude on the proxy, with the four variables of the old engine and
    /// no other way to pay.
    pub fn route(&self, args: &mut Args) {
        args.env
            .retain(|(k, _)| !pays_elsewhere(k) && k != SUBSCRIPTION);
        let socket = self.socket.display().to_string();
        args.env.extend([
            (SOCKET.into(), socket),
            (URL.0.into(), URL.1.into()),
            (TOKEN.into(), PLACEHOLDER.into()),
            (SUBSCRIPTION.into(), self.subscription.clone()),
        ]);
    }

    /// Tells the proxy who began the turn that this text opens or joins. An
    /// error means that the text must not go to Claude now.
    pub fn announce(&self, native: &str, text: &str, human: bool) -> Result<(), String> {
        match self.tell(native, text, human) {
            Ok(()) => Ok(()),
            Err(Untold::Unreachable(why)) => {
                Err(format!("the seat proxy cannot be reached: {why}"))
            }
            Err(Untold::Unconfirmed) if human => Err(
                "the seat proxy did not confirm that a person began this turn; it would count \
                 as automatic, so it is not sent"
                    .into(),
            ),
            Err(Untold::Unconfirmed) => {
                eprintln!(
                    "the seat proxy did not confirm an automatic turn; it counts as one anyway"
                );
                Ok(())
            }
        }
    }

    /// Only the session, the text's hash and the origin cross. Telling it
    /// twice is harmless.
    fn tell(&self, native: &str, text: &str, human: bool) -> Result<(), Untold> {
        let body = json!({ "session": native, "textSha256": digest(text),
                           "origin": if human { "human" } else { "automatic" } })
        .to_string();
        let mut line =
            UnixStream::connect(&self.socket).map_err(|e| Untold::Unreachable(e.kind()))?;
        let mut said = Vec::new();
        let asked = line
            .set_read_timeout(Some(WAIT))
            .and_then(|()| line.set_write_timeout(Some(WAIT)))
            .and_then(|()| {
                line.write_all(
                    format!(
                        "POST /daimon/turn-origin HTTP/1.1\r\nHost: localhost\r\n\
                         Content-Type: application/json\r\nConnection: close\r\n\
                         Content-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
            })
            .and_then(|()| {
                line.take(RECORDED.len() as u64)
                    .read_to_end(&mut said)
                    .map(|_| ())
            });
        match asked {
            Ok(()) if said == RECORDED => Ok(()),
            _ => Err(Untold::Unconfirmed),
        }
    }
}

/// The proxy holds the session: the request was refused before any work, and a
/// person's message or the owner's release ends that.
pub fn held(result: &Value) -> bool {
    result["api_error_status"] == 403 && result["result"].as_str().is_some_and(|s| s.contains(HELD))
}

/// The hash the proxy looks for (`turn_digest` in
/// `adapters/claude/account-pool.py`): of the text without Claude's own
/// reminders and the space around it.
fn digest(text: &str) -> String {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let (mut kept, mut rest) = (String::new(), text);
    while let Some((before, after)) = rest.split_once(OPEN)
        && let Some((_, after)) = after.split_once(CLOSE)
    {
        kept.push_str(before);
        rest = after;
    }
    kept.push_str(rest);
    // What Python's `strip` takes for space, which is a little more.
    let space = |c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c);
    let hash = daimon_core::files::digest(kept.trim_matches(space).as_bytes());
    hash.trim_start_matches("sha256:").into()
}

#[cfg(test)]
#[path = "../tests/unit/proxy.rs"]
mod tests;
