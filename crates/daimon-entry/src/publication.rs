//! Signed conversation publications to the tribe, from this conversation
//! (#1829): what `[interaction.matrix_publication]` gives the old engine's
//! integrating conversation, with the same code (`daimon-publication`).
//!
//! The Matrix body's native journal publishes an exchange by asking its
//! owner, over an owner-only Unix socket, to commit the exact request to the
//! configured surface and audience; the owner retains it, commits the
//! receipt body and only then signs it with its Ed25519 custody, returns the
//! same signed receipt for a repeat, refuses a conflict, takes the host's
//! acknowledgment once the native journal confirmed it, and retires
//! confirmed copies a day after their deadline behind a fence that never lets
//! a retired request back. With `matrix_publication` and
//! `publication_socket` set, this entry is that owner for its conversation:
//!
//! - **The same wire.** One JSON line in, `{"command": "matrix publication
//!   <op> ...", "nonce": ...}`, one out, `{"ok": true, "result": ...}` or
//!   `{"ok": false, "error": ...}`: the Gateway control socket's envelope and
//!   vocabulary (`status`, `completion-status`, `commit JSON`, `complete
//!   JSON`, `inspect UUID`, `confirm UUID SHA256`, `retire`, `list CURSOR`)
//!   that the Matrix transport (`ConversationJournalTransport`) speaks.
//!   Nothing else is served there.
//! - **Only this user.** The socket is 0600 in a directory only this user
//!   enters (`door::open`) and the peer's uid is checked.
//! - **The journal.** `publications.sqlite` in the entry's directory, the
//!   shared journal with a `sessions` row naming this conversation. Its
//!   binding is the paired human, the conversation and its current core
//!   session: a retained publication answers to the same session only, as
//!   the old engine's answers to the same native binding.
//! - **Paused admission.** A new publication is refused while the human's
//!   Stop holds the conversation or a handover holds it, as the old
//!   engine refuses one while a Stop fences it or a maintenance writer
//!   holds it. A repeat of a committed one still gets its receipt.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use daimon_core::engine::{DORMANT_HOLD, HANDOVER_HOLD};
use daimon_core::host::HostHandle;
use daimon_core::ids::ConversationId;
use daimon_publication::{Command, Owner, PublicationConfig};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::call;

/// The largest line the socket reads (the Matrix transport's bound).
const LINE_LIMIT: u64 = 262_144;

/// This conversation's publication owner.
pub(crate) struct Publisher {
    cfg: PublicationConfig,
    human: i64,
    conversation: String,
    session: i64,
    conn: Mutex<Connection>,
}

impl Publisher {
    /// Opens (or creates) the journal in `dir` for `conversation` of the
    /// paired `human`, after checking the resource and its custody.
    pub(crate) fn open(
        cfg: PublicationConfig,
        dir: &Path,
        human: &str,
        conversation: &str,
    ) -> Result<Self, String> {
        let failed = |e: &dyn std::fmt::Display| format!("matrix_publication: {e}");
        cfg.validate().map_err(|e| failed(&e))?;
        cfg.signer().map_err(|e| failed(&e))?;
        let human = human
            .parse()
            .map_err(|_| failed(&format!("the paired human {human} is not a Telegram id")))?;
        let mut conn = Connection::open(dir.join("publications.sqlite")).map_err(|e| failed(&e))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| failed(&e))?;
        let session =
            daimon_publication::init_standalone(&mut conn, conversation).map_err(|e| failed(&e))?;
        Ok(Self {
            cfg,
            human,
            conversation: conversation.to_owned(),
            session,
            conn: Mutex::new(conn),
        })
    }

    /// The binding of the conversation now: its paired human, its key and
    /// its current core session (None: no session yet).
    fn binding(&self, session: Option<&str>) -> String {
        daimon_publication::publication_digest(&json!([
            self.human,
            self.conversation,
            session.unwrap_or("")
        ]))
    }

    /// Answers one command (what follows `matrix publication `). `state`
    /// is the conversation's current core session and whether its admission
    /// is paused.
    pub(crate) fn answer(
        &self,
        selected: &str,
        state: &(Option<String>, Option<&'static str>),
    ) -> anyhow::Result<Value> {
        let (human, session) = (self.human, self.session);
        let binding = self.binding(state.0.as_deref());
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("publication journal poisoned"))?;
        match Command::parse(selected)? {
            Command::Status => self.cfg.descriptor(),
            Command::CompletionStatus => Ok(daimon_publication::completion_capability()),
            Command::Retire => {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let retired = daimon_publication::retire(&tx, human, session, None)?;
                tx.commit()?;
                Ok(retired)
            }
            Command::Confirm { id, sha } => {
                daimon_publication::confirm(&conn, human, session, &self.cfg, &id, &sha)
            }
            Command::Inspect(id) => {
                daimon_publication::receipt(&conn, human, session, &self.cfg, &id)
            }
            Command::List(after) => daimon_publication::page(&conn, human, session, after, |id| {
                daimon_publication::source(
                    &conn,
                    human,
                    session,
                    &binding,
                    id.trim_start_matches("matrix-publication:"),
                )
            }),
            Command::Commit(request) => self.commit(&mut conn, &request, None, binding, state.1),
            Command::Complete(completion) => self.commit(
                &mut conn,
                &completion.request,
                Some(&completion),
                binding,
                state.1,
            ),
        }
    }

    fn commit(
        &self,
        conn: &mut Connection,
        request: &daimon_publication::PublicationRequest,
        completion: Option<&daimon_publication::PublicationCompletion>,
        binding: String,
        paused: Option<&'static str>,
    ) -> anyhow::Result<Value> {
        let owner = Owner {
            human: self.human,
            session: self.session,
            binding,
        };
        daimon_publication::commit(
            conn,
            &self.cfg,
            request,
            None,
            completion,
            |_| Ok(owner),
            |_| match paused {
                Some(why) => {
                    anyhow::bail!("Publication admission is paused for this conversation: {why}")
                }
                None => Ok(()),
            },
        )
    }
}

/// The conversation's current core session and what pauses its admission.
fn state(handle: &HostHandle, home: &str) -> Option<(Option<String>, Option<&'static str>)> {
    let id = ConversationId::new(home);
    call(handle, move |core, _| {
        let session = core
            .observe()
            .conversations
            .into_iter()
            .find(|c| c.id == id)
            .and_then(|c| c.session.map(|s| s.0));
        let paused = if core.stopped(&id) {
            Some("the human stopped it")
        } else if core
            .holds_of(&id)
            .iter()
            .any(|h| h.owner == HANDOVER_HOLD || h.owner == DORMANT_HOLD)
        {
            Some("a handover holds it")
        } else {
            None
        };
        (session, paused)
    })
}

/// One exchange: the envelope in, the answer out.
fn exchange(stream: &UnixStream, handle: &HostHandle, home: &str, p: &Publisher) -> Value {
    let me = rustix::process::geteuid().as_raw();
    let peer = rustix::net::sockopt::socket_peercred(stream)
        .ok()
        .map(|c| c.uid.as_raw());
    if peer != Some(me) {
        return json!({"ok": false, "error": "the caller is another user"});
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = Vec::new();
    let read = BufReader::new(stream.take(LINE_LIMIT + 1)).read_until(b'\n', &mut line);
    let envelope: Option<Value> = match read {
        Ok(n) if n > 0 && n as u64 <= LINE_LIMIT => serde_json::from_slice(&line).ok(),
        _ => None,
    };
    let Some(command) = envelope
        .as_ref()
        .and_then(|v| v["command"].as_str())
        .and_then(|c| c.strip_prefix("matrix publication "))
    else {
        return json!({"ok": false, "error": "Expected a matrix publication command"});
    };
    let Some(now) = state(handle, home) else {
        return json!({"ok": false, "error": "the conversation is not served now"});
    };
    match p.answer(command, &now) {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(e) => json!({"ok": false, "error": e.to_string()}),
    }
}

/// Serves the socket, one thread per caller.
pub(crate) fn serve(listener: &UnixListener, handle: &HostHandle, home: &str, p: &Arc<Publisher>) {
    for stream in listener.incoming().flatten() {
        let (handle, home, p) = (handle.clone(), home.to_owned(), p.clone());
        std::thread::spawn(move || {
            let answer = exchange(&stream, &handle, &home, &p);
            let _ = writeln!(&stream, "{answer}");
        });
    }
}

/// The socket's configuration: both or neither.
pub(crate) fn configured(
    cfg: Option<&PublicationConfig>,
    socket: Option<&PathBuf>,
) -> Result<Option<(PublicationConfig, PathBuf)>, String> {
    match (cfg, socket) {
        (Some(c), Some(s)) => Ok(Some((c.clone(), s.clone()))),
        (None, None) => Ok(None),
        _ => Err("matrix_publication and publication_socket are set together".into()),
    }
}

#[cfg(test)]
#[path = "../tests/unit/publication.rs"]
mod tests;
