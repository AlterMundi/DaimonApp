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
//! - **Paused admission, decided with the commit.** A new publication is
//!   refused while the human's Stop holds the conversation or a handover
//!   holds it, as the old engine refuses one while a Stop fences it or a
//!   maintenance writer holds it. It is decided in the same step as the
//!   commit, never from an earlier read (review of #1853): the entry takes
//!   the conversation's direct admission in the flag store first (refused
//!   while an earlier item, such as a Stop admitted while the entry was
//!   down, waits in its journal, or a handover is in progress; held, it
//!   keeps a handover from reaching rest), and then reads the core's Stop,
//!   holds and current session and commits on the host's own thread, where
//!   no Stop, hold or renewal can come between. Before the ingress applied
//!   every Stop the journal held at start (the start gate), nothing new is
//!   committed. A repeat of a committed one, a receipt, a confirmation and
//!   the list are served throughout.
//! - **A durable publication hold.** `daimon-entry publication-hold
//!   <config.json> status | acquire|drain|close|release CUTOVER_ID` places,
//!   switches or lifts the journal's own attributed hold
//!   (`daimon_publication::hold`) in `publications.sqlite`, with the entry
//!   running or not. Unlike a handover's flag lease it survives expiry and
//!   restarts and leaves the conversation where it is and its inputs
//!   flowing: `closed` refuses every new part, `drain` admits only a
//!   completion of a pinned group's missing part, and repeats, receipts,
//!   confirmations and the list are served throughout. Only the cutover id
//!   that placed it changes or lifts it (#1829 rollback).
//! - **Seen in the app.** With `app_stream` set too, the stream's writer is
//!   given each publication whose parts are all committed ([`Echoes`]). A part
//!   is owed to the app from its own commit, in the same transaction, until the
//!   app has its row: nothing owed is retired, and what was committed without
//!   the app never comes as something new.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use daimon_core::Core;
use daimon_core::engine::{DORMANT_HOLD, HANDOVER_HOLD};
use daimon_core::host::HostHandle;
use daimon_core::ids::ConversationId;
use daimon_publication::{Command, Owner, PublicationConfig};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::{Config, Flag, StartGate, call, door};

/// The largest line the socket reads (the Matrix transport's bound).
const LINE_LIMIT: u64 = 262_144;

/// This conversation's publication owner.
pub(crate) struct Publisher {
    cfg: PublicationConfig,
    human: i64,
    conversation: String,
    session: i64,
    conn: Mutex<Connection>,
    /// How many commits were answered: the app's writer looks again when it moves.
    commits: AtomicU64,
}

/// One publication, whole: what the being sent, as it was echoed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Echo {
    /// The native obligation it answers to: one for each thing sent.
    pub obligation: String,
    /// Its parts, in order.
    pub text: String,
    /// When its last part was committed (ms).
    pub at: u64,
    /// The parts of the journal it is made of.
    pub parts: Vec<i64>,
}

/// The publications that the app does not have yet.
pub(crate) struct Echoes {
    publisher: Arc<Publisher>,
    /// The commits up to which nothing is left to write.
    seen: Option<u64>,
    /// Those of the last read, if it was good, and how many it gave.
    read: Option<(u64, usize)>,
    /// Publications whose parts disagree, told once.
    broken: BTreeSet<String>,
}

impl Echoes {
    /// From now on what is committed is owed to the app.
    pub(crate) fn of(publisher: &Arc<Publisher>) -> Result<Self, String> {
        publisher
            .owes()
            .map_err(|e| format!("matrix_publication: what the app is owed: {e}"))?;
        Ok(Self {
            publisher: publisher.clone(),
            seen: None,
            read: None,
            broken: BTreeSet::new(),
        })
    }

    /// Those that are whole and owed, in the order they were completed.
    /// Given again until [`Self::written`].
    pub(crate) fn news(&mut self) -> anyhow::Result<Vec<Echo>> {
        self.read = None;
        let commits = self.publisher.commits.load(Ordering::Acquire);
        if self.seen == Some(commits) {
            return Ok(Vec::new());
        }
        let (echoes, broken) = self.publisher.owed()?;
        for obligation in broken {
            if self.broken.insert(obligation.clone()) {
                eprintln!(
                    "daimon-entry: app_stream: the parts of the publication {obligation} disagree on how many they are; it is not shown"
                );
            }
        }
        self.read = Some((commits, echoes.len()));
        if echoes.is_empty() {
            self.seen = Some(commits);
        }
        Ok(echoes)
    }

    /// The app has `echoes`, of the last ones given. What it does not have
    /// stays owed, and is given again.
    pub(crate) fn written(&mut self, echoes: &[&Echo]) -> anyhow::Result<()> {
        self.publisher.told(echoes)?;
        if let Some((commits, given)) = self.read.take()
            && echoes.len() == given
        {
            self.seen = Some(commits);
        }
        Ok(())
    }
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
            commits: AtomicU64::new(0),
        })
    }

    /// What this connection commits from now on is owed to the app, with the
    /// commit itself.
    fn owes(&self) -> anyhow::Result<()> {
        // A release that does not know of what is owed may have retired some.
        self.journal()?.execute_batch(
            "DELETE FROM conversation_matrix_publication_owed WHERE sequence NOT IN (
             SELECT sequence FROM conversation_matrix_publications);
             CREATE TEMP TRIGGER IF NOT EXISTS owed_to_the_app
             AFTER INSERT ON main.conversation_matrix_publications BEGIN
             INSERT INTO conversation_matrix_publication_owed VALUES(NEW.sequence); END;",
        )?;
        Ok(())
    }

    /// The app has these.
    fn told(&self, echoes: &[&Echo]) -> anyhow::Result<()> {
        if echoes.is_empty() {
            return Ok(());
        }
        let mut conn = self.journal()?;
        let tx = conn.transaction()?;
        for part in echoes.iter().flat_map(|echo| &echo.parts) {
            tx.execute(
                "DELETE FROM conversation_matrix_publication_owed WHERE sequence=?1",
                [part],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// The publications with a part that is owed, if all of theirs are there;
    /// and those whose parts disagree on how many they are.
    fn owed(&self) -> anyhow::Result<(Vec<Echo>, Vec<String>)> {
        #[derive(Default)]
        struct Group {
            counts: BTreeSet<u32>,
            parts: BTreeMap<u32, String>,
            sequences: Vec<i64>,
            at: u64,
        }
        let conn = self.journal()?;
        let mut rows = conn.prepare(
            "SELECT sequence,committed_at_ms,request FROM conversation_matrix_publications
             WHERE human_id=?1 AND entry_session=?2
             AND (not_after_ms,json_extract(request,'$.binding_sha256')) IN (
             SELECT not_after_ms,json_extract(request,'$.binding_sha256')
             FROM conversation_matrix_publications
             WHERE human_id=?1 AND entry_session=?2 AND sequence IN (
             SELECT sequence FROM conversation_matrix_publication_owed)) ORDER BY sequence",
        )?;
        let mut rows = rows.query([self.human, self.session])?;
        let mut groups: BTreeMap<(i64, String), Group> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let at: i64 = row.get(1)?;
            let raw: String = row.get(2)?;
            let part: daimon_publication::PublicationRequest = serde_json::from_str(&raw)?;
            let group = groups
                .entry((part.not_after_ms, part.binding_sha256))
                .or_default();
            group.counts.insert(part.part_count);
            group.parts.insert(part.part_index, part.text);
            group.sequences.push(row.get(0)?);
            group.at = u64::try_from(at)?;
        }
        let (mut whole, mut broken) = (Vec::new(), Vec::new());
        for ((_, obligation), group) in groups {
            let count = group.counts.first().copied().unwrap_or_default();
            if group.counts.len() > 1 {
                broken.push(obligation);
            } else if group.parts.keys().copied().eq(0..count) {
                whole.push(Echo {
                    obligation,
                    text: group.parts.into_values().collect(),
                    at: group.at,
                    parts: group.sequences,
                });
            }
        }
        whole.sort_by_key(|echo| echo.parts.last().copied());
        Ok((whole, broken))
    }

    fn journal(&self) -> anyhow::Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("publication journal poisoned"))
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
    /// is the conversation's current core session and why its admission is
    /// paused, if it is.
    pub(crate) fn answer(&self, selected: &str, state: &State) -> anyhow::Result<Value> {
        let (human, session) = (self.human, self.session);
        let binding = self.binding(state.0.as_deref());
        let mut conn = self.journal()?;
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
            Command::Commit(request) => {
                self.commit(&mut conn, &request, None, binding, state.1.as_deref())
            }
            Command::Complete(completion) => self.commit(
                &mut conn,
                &completion.request,
                Some(&completion),
                binding,
                state.1.as_deref(),
            ),
        }
    }

    fn commit(
        &self,
        conn: &mut Connection,
        request: &daimon_publication::PublicationRequest,
        completion: Option<&daimon_publication::PublicationCompletion>,
        binding: String,
        paused: Option<&str>,
    ) -> anyhow::Result<Value> {
        let owner = Owner {
            human: self.human,
            session: self.session,
            binding,
        };
        let receipt = daimon_publication::commit(
            conn,
            &self.cfg,
            request,
            None,
            completion,
            |_| Ok(owner),
            |tx| {
                // The journal's durable hold first, in the same transaction
                // (its trigger refuses the same parts to any writer).
                daimon_publication::hold::admits(tx, self.session, completion.is_some())?;
                match paused {
                    Some(why) => anyhow::bail!(
                        "Publication admission is paused for this conversation: {why}"
                    ),
                    None => Ok(()),
                }
            },
        )?;
        self.commits.fetch_add(1, Ordering::Release);
        Ok(receipt)
    }
}

/// The conversation's current core session, and why its admission is
/// paused (None: it is not).
pub(crate) type State = (Option<String>, Option<String>);

/// The conversation's current core session and what pauses its admission,
/// read on the host's thread.
fn state_of(core: &Core, id: &ConversationId) -> State {
    let session = core
        .observe()
        .conversations
        .into_iter()
        .find(|c| &c.id == id)
        .and_then(|c| c.session.map(|s| s.0));
    let paused = if core.stopped(id) {
        Some("the human stopped it".to_string())
    } else if core
        .holds_of(id)
        .iter()
        .any(|h| h.owner == HANDOVER_HOLD || h.owner == DORMANT_HOLD)
    {
        Some("a handover holds it".to_string())
    } else {
        None
    };
    (session, paused)
}

/// Whether a command may commit something new (a fresh part or a
/// completion); a repeat of one already committed is answered by the same
/// path, before any admission is asked.
fn commits(command: &str) -> bool {
    command.starts_with("commit ") || command.starts_with("complete ")
}

/// The owner socket of this conversation's publications.
pub(crate) struct Socket {
    pub handle: HostHandle,
    pub config: Arc<Config>,
    pub flag: Arc<Flag>,
    pub gate: Arc<StartGate>,
    /// Why the Matrix body the conversation signs as is not verified now
    /// (binding.rs): nothing new is signed meanwhile.
    pub unverified: Box<dyn Fn() -> Option<String> + Send + Sync>,
    pub publisher: Arc<Publisher>,
}

impl Socket {
    /// Runs one command (what follows `matrix publication `).
    pub(crate) fn run(&self, command: &str) -> Result<Value, String> {
        let id = ConversationId::new(&self.config.conversation.id);
        let gone = || "the conversation is not served now".to_string();
        if !commits(command) {
            let (state_id, p) = (id, self.publisher.clone());
            let now =
                call(&self.handle, move |core, _| state_of(core, &state_id)).ok_or_else(gone)?;
            return p.answer(command, &now).map_err(|e| e.to_string());
        }
        // Held through the commit: no handover reaches rest, and nothing the
        // journal holds (a Stop admitted while the entry was down) is passed.
        let admission = if self.gate.is_open() {
            door::admission(&self.config, &self.flag)
        } else {
            Err("a Stop the journal held at start is applied first".to_string())
        };
        let refused = admission.as_ref().err().cloned();
        let unverified = (self.unverified)();
        let refused = refused
            .or(unverified.map(|why| format!("its Matrix body is not verified now ({why})")));
        #[cfg(test)]
        tests::between();
        let (p, selected) = (self.publisher.clone(), command.to_owned());
        // The core's Stop, holds and session, and the commit, in one step on
        // the host's thread.
        let result = call(&self.handle, move |core, _| {
            let (session, paused) = state_of(core, &id);
            p.answer(&selected, &(session, refused.or(paused)))
                .map_err(|e| e.to_string())
        })
        .ok_or_else(gone)?;
        drop(admission);
        result
    }
}

/// One exchange: the envelope in, the answer out.
fn exchange(stream: &UnixStream, socket: &Socket) -> Value {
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
    match socket.run(command) {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// Serves the socket, one thread per caller.
pub(crate) fn serve(listener: &UnixListener, socket: &Arc<Socket>) {
    for stream in listener.incoming().flatten() {
        let socket = socket.clone();
        std::thread::spawn(move || {
            let answer = exchange(&stream, &socket);
            let _ = writeln!(&stream, "{answer}");
        });
    }
}

/// `daimon-entry publication-hold <config.json> status |
/// acquire|drain|close|release CUTOVER_ID`: prints the hold as read back
/// from the journal.
pub(crate) fn hold_cli(args: &[String]) -> i32 {
    match hold_cli_inner(args) {
        Ok(out) => {
            println!("{out}");
            0
        }
        Err((code, e)) => {
            eprintln!("daimon-entry publication-hold: {e}");
            code
        }
    }
}

fn hold_cli_inner(args: &[String]) -> Result<Value, (i32, String)> {
    let usage = || {
        (
            2,
            "usage: daimon-entry publication-hold <config.json> status | acquire|drain|close|release CUTOVER_ID".to_string(),
        )
    };
    let (path, verb, id) = match args {
        [path, verb] if verb == "status" => (path, verb.as_str(), None),
        [path, verb, id] => (path, verb.as_str(), Some(id.as_str())),
        _ => return Err(usage()),
    };
    let config = Config::read(Path::new(path)).map_err(|e| (2, e))?;
    if config.matrix_publication.is_none() {
        return Err((2, "matrix_publication is not configured".into()));
    }
    let failed = |e: anyhow::Error| (1, e.to_string());
    let mut conn =
        Connection::open(config.dir.join("publications.sqlite")).map_err(|e| (1, e.to_string()))?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|e| (1, e.to_string()))?;
    let session =
        daimon_publication::init_standalone(&mut conn, &config.conversation.id).map_err(failed)?;
    let now = i64::try_from(crate::now()).unwrap_or(i64::MAX);
    let actor = format!("operator:uid:{}", rustix::process::geteuid().as_raw());
    let hold = &mut conn;
    match (verb, id) {
        ("status", None) => daimon_publication::hold::read(hold, session)
            .map(|h| json!({"changed": false, "hold": h})),
        ("acquire", Some(id)) => daimon_publication::hold::acquire(hold, session, id, &actor, now),
        ("drain", Some(id)) => daimon_publication::hold::set_mode(hold, session, id, true, now),
        ("close", Some(id)) => daimon_publication::hold::set_mode(hold, session, id, false, now),
        ("release", Some(id)) => daimon_publication::hold::release(hold, session, id),
        _ => return Err(usage()),
    }
    .map(|mut v| {
        v["conversation"] = json!(config.conversation.id);
        v
    })
    .map_err(failed)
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
