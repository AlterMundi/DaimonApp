//! The paired human's integrator stream for a conversation this core serves
//! (#1827): what DaimonApp and the Mini App read of it.
//!
//! The dashboard reads one per-human stream, `integrator_stream` in the old
//! Gateway's store, and shows each topic as a filter over it. A conversation
//! that moved here stops writing there, so it vanished from the app. With
//! `app_stream` set, this writer records the conversation's originals,
//! replies and statuses in that same table, under this core's own source
//! names (`core_originals`, `core_deliveries`, `core_turns`), with the
//! paired human and the old store's session of the conversation's key. The
//! stream keeps one sequence, so the app's cursor, its pages and its topic
//! filter need nothing new.
//!
//! - **Only what the human sees.** The rows are those of the paired human's
//!   binding of the topic: the session the human created and may still use
//!   (the dashboard's own binding). Only what was shown in the topic is
//!   projected: the people's messages posted there, the answers and notices
//!   posted there for everyone or for that human. An internal request (a
//!   session's, a module's, a consultation's), a return to a conversation
//!   or a part for another human is never copied, whatever the app hides.
//! - **Only what this core made.** An original, turn or delivery a handover
//!   translated from the old engine is already in the stream under the old
//!   engine's sources; only ids of this core's own id space are written.
//! - **Not what the Gateway shows itself.** A DaimonApp original and the
//!   answers on its `web` surface are recorded by the Gateway, which is
//!   their backend (`gateway.rs`, #1785): neither is written here.
//! - **Once, and never another's.** Every key starts with the paired human
//!   and the conversation (`HUMAN/CHAT:THREAD/LOCAL`): each core counts its
//!   own ids from 1, and the table's unique `(source, key, kind)` spans
//!   every topic. A row is inserted or found: found as it is, it is a replay
//!   (a restart writes the history again and changes nothing); found
//!   different, it is a conflict, told and not taken as written. A status
//!   is keyed by what it says and the attempt's turn (`ID:PHASE:TURN`), so
//!   a retry in a later turn is recorded, not folded into the first.
//! - **Only what was seen, and only its own answer completes.** A reply is
//!   written once Telegram acknowledged it (or the human settled it as
//!   seen); a pending, uncertain or dismissed one is not. An original is
//!   answered by its own publication receipt, the last part of its answer
//!   acknowledged, in a status of its own (`ID:answered:TURN`); a reply to
//!   another message, a shared turn or a notice completes nothing. A reply
//!   carries its turn only when it answers (an answer, a file of it), and
//!   nothing that can change after it is written: the originals it covers
//!   can grow (a steer acknowledged late), so they are not part of it.
//! - **From where it was switched on.** The table keeps one sequence and the
//!   app shows it in that order, so a history written late would be its
//!   newest rows, before every other topic's recent ones. The first start
//!   with `app_stream` writes down when it was and what was open then
//!   ([`Start`], `app-stream.json` in the entry's directory): what was
//!   settled before is never written, and stays readable in the topic and in
//!   the core. What was open keeps its rows whenever it ends.
//! - **Never the old engine's sources.** Only the read model is written: no
//!   table the Gateway acts on (its Telegram outbox, its turns) is touched.
//!
//! Without `app_stream`, or while the old store has no session of the
//! conversation's key bound to the paired human, nothing is written and the conversation serves as
//! before.

use std::collections::{BTreeSet, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::Timestamp;
use daimon_core::model::{
    Audience, Author, DeliveryKind, DeliveryState, Phase, ResolveAction, Surface, TurnResult,
};
use daimon_core::observe::Observation;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::call;

/// What the stream keeps of a text, as the old engine's triggers do; the
/// core keeps the whole text.
pub(crate) const TEXT_BOUND: usize = 4000;

/// Where the stream is written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppStream {
    /// The old Gateway's store, which the dashboard reads
    /// (`telegram.sqlite3`). It is never created here.
    pub store: PathBuf,
}

/// One stream row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    /// `original`, `reply` or `status`.
    pub kind: &'static str,
    /// This core's source name.
    pub source: &'static str,
    /// The row's key within its source and kind.
    pub key: String,
    /// When it happened (ms), for the order of a history written at once.
    pub at: u64,
    /// The text, bounded.
    pub text: Option<String>,
    /// What the app reads beside the text.
    pub doc: Value,
}

impl Row {
    fn id(&self) -> (&'static str, String, &'static str) {
        (self.source, self.key.clone(), self.kind)
    }
}

/// Whether an id was made by this core (`PREFIX-SPACE0000000000`), not
/// translated from another engine by a handover.
pub(crate) fn made_here(id: &str, space: &str) -> bool {
    id.split_once('-').is_some_and(|(prefix, rest)| {
        !prefix.is_empty()
            && prefix.bytes().all(|b| b.is_ascii_lowercase())
            && rest
                .strip_prefix(space)
                .is_some_and(|n| n.len() == 10 && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn bounded(text: &str) -> String {
    text.chars().take(TEXT_BOUND).collect()
}

/// The time as the old triggers write it (`%Y-%m-%dT%H:%M:%fZ`).
pub(crate) fn stamp(ms: u64) -> String {
    let full = Timestamp(ms).rfc3339();
    format!("{}Z", full.get(..23).unwrap_or(&full))
}

/// The phase name the app's stream reader knows for a core outcome.
fn phase(outcome: &str) -> &str {
    match outcome {
        "in_flight" => "accepted",
        "settled" => "answered",
        "held" => "retained",
        "reconciliation" | "unanswered" => "uncertain",
        other => other,
    }
}

/// The turn status the app's stream reader knows.
fn turn_status(state: &str, result: Option<&TurnResult>) -> &'static str {
    match (state, result) {
        (_, Some(TurnResult::Completed { .. })) => "completed",
        (_, Some(TurnResult::Interrupted { .. })) => "interrupted",
        (_, Some(TurnResult::RefusedBeforeWork { .. } | TurnResult::Uncertain)) => "failed",
        ("withdrawn", _) => "cancelled",
        _ => "running",
    }
}

/// Whether a delivery is shown to `human`: one for everyone in the topic,
/// or one for that human alone. Never one for a conversation (an internal
/// return) or for another human.
fn visible_to(audience: &Audience, human: &str) -> bool {
    match audience {
        Audience::Everyone => true,
        Audience::Human { id } => id.0 == human,
        Audience::Conversation { .. } => false,
    }
}

/// The rows of the conversation `home` in an observation, as the paired
/// `human` sees them: the people's messages posted in the topic (with
/// their phase, per attempt), the replies posted there that the human may
/// see, and the statuses of the turns that serve or answer them, in the
/// order they happened. Nothing internal is projected: no module, session
/// or consultation original, no return to a conversation, no part for
/// another human, no turn that serves only those (#1849 review).
pub(crate) fn rows(
    obs: &Observation,
    home: &str,
    space: &str,
    human: &str,
    now: Timestamp,
) -> Vec<Row> {
    let mut out = Vec::new();
    let mut received = std::collections::HashMap::new();
    let mut seen_turns = HashSet::new();
    for o in &obs.originals {
        // A person's message in the topic itself: everyone there saw it.
        let posted = o.surface == Surface::Telegram && matches!(o.author, Author::Human { .. });
        if o.conversation.0 != home || !posted || !made_here(&o.id.0, space) {
            continue;
        }
        let at = o.receipts.reception.0;
        received.insert(o.id.clone(), at);
        let update = o
            .dedup
            .as_deref()
            .and_then(|d| d.strip_prefix("tg:"))
            .and_then(|n| n.parse::<i64>().ok());
        out.push(Row {
            kind: "original",
            source: "core_originals",
            key: o.id.0.clone(),
            at,
            text: Some(bounded(&o.text)),
            doc: json!({"channel": format!("telegram:{home}"), "role": "human", "input_id": o.id.0,
                "update_id": update, "conversation": home, "engine": "new",
                "voice": matches!(o.kind, daimon_core::model::InputKind::VoiceTranscript)}),
        });
        seen_turns.extend(o.attempts.iter().map(|a| a.turn.clone()));
        // Every attempt keeps its own rows: a retry in a later turn is a new
        // status of the original, never the earlier turn's again.
        let turn = o.attempts.last().map(|a| a.turn.0.clone());
        let attempt = turn.as_deref().unwrap_or("-");
        if let Some(t) = o.receipts.incorporation {
            out.push(Row {
                kind: "status",
                source: "core_originals",
                key: format!("{}:incorporated:{attempt}", o.id.0),
                at: t.0,
                text: None,
                doc: json!({"input_id": o.id.0, "native_accepted": true, "local_turn": turn}),
            });
        }
        let name = phase(&o.outcome);
        // Answered is what the human saw: the original's own publication
        // receipt (the last part of its answer acknowledged by Telegram),
        // never the core's settlement alone, a reply to another message or
        // a turn it shares. Until then its earlier phase stands (review of
        // #1849, round 2).
        let published = o.receipts.publication;
        if name == "answered" && published.is_none() {
            continue;
        }
        let at = match name {
            "answered" => published,
            "accepted" => o.receipts.incorporation,
            _ => None,
        }
        .map_or(at, |t| t.0.max(at));
        out.push(Row {
            kind: "status",
            source: "core_originals",
            key: format!("{}:{name}:{attempt}", o.id.0),
            at,
            text: None,
            doc: if name == "answered" {
                json!({"input_id": o.id.0, "phase": name, "local_turn": turn, "published": true})
            } else {
                json!({"input_id": o.id.0, "phase": name, "local_turn": turn})
            },
        });
    }
    let mut answered = std::collections::HashMap::new();
    for d in &obs.deliveries {
        let shown = d.destination.surface == Surface::Telegram
            && d.destination.conversation == home
            && visible_to(&d.audience, human)
            && made_here(&d.id.0, space);
        let (kind, answers) = match d.kind {
            DeliveryKind::Answer => ("answer", true),
            DeliveryKind::File => ("file", true),
            DeliveryKind::Notice => ("notice", false),
            DeliveryKind::Progress => continue,
        };
        // Only what Telegram acknowledged, or the human settled as seen: a
        // pending, sending, uncertain or dismissed delivery was not seen.
        let seen = match &d.state {
            DeliveryState::Published { at, .. } => Some(at.0),
            DeliveryState::Resolved {
                action: ResolveAction::Settled,
            } => Some(d.created_at.0),
            _ => None,
        };
        let (true, Some(at)) = (shown, seen) else {
            continue;
        };
        if let Some(t) = &d.turn {
            seen_turns.insert(t.clone());
            if answers {
                let last = answered.entry(t.clone()).or_insert(0);
                *last = at.max(*last);
            }
        }
        // Only an answer completes its turn in the app: a notice (a quota
        // refusal, a stop) says something about the turn and answers nothing.
        let turn = d.turn.as_ref().filter(|_| answers).map(|t| t.0.clone());
        // Nothing that changes after it is written: the originals a reply
        // covers can grow (a steer acknowledged late), so coverage is the
        // originals' own answered status, not part of the reply.
        out.push(Row {
            kind: "reply",
            source: "core_deliveries",
            key: d.id.0.clone(),
            at,
            text: Some(bounded(&d.text)),
            doc: json!({"delivery": d.id.0, "kind": kind, "local_turn": turn,
                "part": d.part, "parts": d.parts, "conversation": home, "engine": "new"}),
        });
    }
    for t in &obs.turns {
        if t.conversation.0 != home || !made_here(&t.id.0, space) || !seen_turns.contains(&t.id) {
            continue;
        }
        let started = t
            .originals
            .iter()
            .filter_map(|o| received.get(o))
            .max()
            .copied()
            .unwrap_or(now.0);
        let status = turn_status(&t.state, t.result.as_ref());
        let mut statuses = vec![("running", started)];
        if status != "running" {
            let ended = answered.get(&t.id).copied().unwrap_or(started).max(started);
            statuses.push((status, ended));
        }
        for (status, at) in statuses {
            out.push(Row {
                kind: "status",
                source: "core_turns",
                key: format!("{}:{status}", t.id.0),
                at,
                text: None,
                doc: json!({"local_turn": t.id.0, "status": status,
                    "continuation": t.continuation, "conversation": home, "engine": "new"}),
            });
        }
    }
    // Statuses after what they are about at the same instant: an original,
    // then its turn running, its reply, its outcome.
    let rank = |r: &Row| match (r.kind, r.source) {
        ("original", _) => 0,
        ("status", "core_turns") if r.key.ends_with(":running") => 1,
        ("reply", _) => 2,
        _ => 3,
    };
    out.sort_by_key(|r| (r.at, rank(r)));
    out
}

/// Where the stream of this conversation starts, decided once: the first
/// start with `app_stream`. Kept while `app_stream` is absent, so what
/// happened meanwhile is written when it is set again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Start {
    /// When (ms).
    pub from: u64,
    /// The messages not finished then, and the deliveries not acknowledged
    /// then with the others of their turns.
    #[serde(default)]
    pub open: BTreeSet<String>,
}

impl Start {
    /// The one kept in the entry's directory, or this moment, kept there
    /// before anything is written to the stream.
    pub(crate) fn of(dir: &Path, core: &Core, now: Timestamp) -> Result<Self, String> {
        let path = dir.join("app-stream.json");
        let failed = |e: String| format!("{}: {e}", path.display());
        match std::fs::read(&path) {
            Ok(b) => return serde_json::from_slice(&b).map_err(|e| failed(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(failed(e.to_string())),
        }
        let start = Self::at(&core.observe(), now);
        let new = path.with_extension("json.new");
        let write = || -> std::io::Result<()> {
            let mut f = std::fs::File::create(&new)?;
            f.write_all(&serde_json::to_vec(&start)?)?;
            f.sync_all()?;
            std::fs::rename(&new, &path)?;
            std::fs::File::open(dir)?.sync_all()
        };
        write().map_err(|e| failed(e.to_string()))?;
        Ok(start)
    }

    fn at(obs: &Observation, now: Timestamp) -> Self {
        let waits = |s: &DeliveryState| {
            matches!(
                s,
                DeliveryState::Pending
                    | DeliveryState::Sending { .. }
                    | DeliveryState::Uncertain { .. }
            )
        };
        let turns: HashSet<_> = obs
            .deliveries
            .iter()
            .filter(|d| waits(&d.state))
            .filter_map(|d| d.turn.as_ref())
            .collect();
        let originals = obs.originals.iter().filter(|o| {
            matches!(
                o.phase,
                Phase::Queued | Phase::Submitting | Phase::Accepted | Phase::RetainedUnsent { .. }
            )
        });
        let deliveries = obs
            .deliveries
            .iter()
            .filter(|d| waits(&d.state) || d.turn.as_ref().is_some_and(|t| turns.contains(t)));
        Self {
            from: now.0,
            open: originals
                .map(|o| o.id.0.clone())
                .chain(deliveries.map(|d| d.id.0.clone()))
                .collect(),
        }
    }

    /// Leaves what the stream tells: what came or was seen since, and what
    /// was open. A message answered since is told whenever it came.
    fn keep(&self, obs: &mut Observation) {
        let since = |t: Timestamp| t.0 >= self.from;
        obs.originals.retain(|o| {
            since(o.receipts.reception)
                || o.receipts.publication.is_some_and(since)
                || self.open.contains(&o.id.0)
        });
        obs.deliveries.retain(|d| {
            let seen = match &d.state {
                DeliveryState::Published { at, .. } => *at,
                _ => d.created_at,
            };
            since(seen) || self.open.contains(&d.id.0)
        });
    }
}

/// The writer's connection to the old store and what it knows is there.
pub(crate) struct Writer {
    path: PathBuf,
    human: i64,
    chat: i64,
    thread: Option<i64>,
    /// What every key of this writer starts with: the paired human and the
    /// conversation, so that two conversations' local ids (each core counts
    /// its own from 1) never meet in the table's one unique key.
    scope: String,
    conn: Option<Connection>,
    written: HashSet<(&'static str, String, &'static str)>,
    /// Keys found holding something else, told once and never taken as
    /// written.
    conflicts: HashSet<(&'static str, String, &'static str)>,
    missing_told: bool,
}

/// A stored row as the writer compares it: human, session, text and doc.
type Held = (i64, Option<i64>, Option<String>, Option<String>);

/// What a write did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Written {
    /// Rows new to the store.
    pub new: usize,
    /// Rows already there as they are (a restart writing the history again).
    pub replayed: usize,
    /// Rows whose key holds different content: not written, told.
    pub conflicting: usize,
}

impl Writer {
    /// A writer for the conversation `key` (`CHAT:THREAD`) of `human`.
    pub(crate) fn new(path: &Path, human: &str, key: &str) -> Result<Self, String> {
        let human = human
            .parse()
            .map_err(|_| format!("app_stream: the paired human {human} is not a Telegram id"))?;
        let (chat, thread) = key.split_once(':').unwrap_or((key, ""));
        let chat = chat
            .parse()
            .map_err(|_| format!("app_stream: {key} names no Telegram chat"))?;
        let thread = if thread.is_empty() {
            None
        } else {
            Some(
                thread
                    .parse()
                    .map_err(|_| format!("app_stream: {key} names no Telegram topic"))?,
            )
        };
        let scope = format!(
            "{human}/{chat}:{}/",
            thread.map(|t: i64| t.to_string()).unwrap_or_default()
        );
        Ok(Self {
            path: path.to_path_buf(),
            human,
            chat,
            thread,
            scope,
            conn: None,
            written: HashSet::new(),
            conflicts: HashSet::new(),
            missing_told: false,
        })
    }

    /// The key a row is stored under.
    pub(crate) fn key(&self, row: &Row) -> String {
        format!("{}{}", self.scope, row.key)
    }

    fn conn(&mut self) -> Result<&mut Connection, String> {
        if self.conn.is_none() {
            // The Gateway's store: opened, never created.
            let conn = Connection::open_with_flags(
                &self.path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
            conn.busy_timeout(Duration::from_secs(5))
                .map_err(|e| e.to_string())?;
            self.conn = Some(conn);
        }
        self.conn
            .as_mut()
            .ok_or_else(|| "no connection".to_string())
    }

    /// Writes the rows not written yet. Nothing is written (`Ok(None)`)
    /// while the store has no session of the conversation that the paired
    /// human created and may still use, the binding the dashboard shows a
    /// topic by: the stream of a topic nobody may see is never written.
    pub(crate) fn write(&mut self, rows: &[Row]) -> Result<Option<Written>, String> {
        let fresh: Vec<(&Row, String)> = rows
            .iter()
            .filter(|r| !self.written.contains(&r.id()) && !self.conflicts.contains(&r.id()))
            .map(|r| (r, self.key(r)))
            .collect();
        if fresh.is_empty() {
            return Ok(Some(Written::default()));
        }
        let (human, chat, thread) = (self.human, self.chat, self.thread);
        let failed = |e: rusqlite::Error| e.to_string();
        let conn = self.conn()?;
        let tx = conn.transaction().map_err(failed)?;
        let session: Option<i64> = tx
            .query_row(
                "SELECT s.id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
                 WHERE s.chat_id=?1 AND s.thread_id IS ?2 AND s.creator_user_id=?3 AND u.allowed=1
                 ORDER BY s.id LIMIT 1",
                params![chat, thread, human],
                |r| r.get(0),
            )
            .optional()
            .map_err(failed)?;
        let Some(session) = session else {
            drop(tx);
            if !self.missing_told {
                eprintln!(
                    "daimon-entry: app_stream: the Gateway store has no session of this conversation bound to the paired human; the stream waits"
                );
                self.missing_told = true;
            }
            return Ok(None);
        };
        let mut done = Written::default();
        let (mut known, mut conflicting) = (Vec::new(), Vec::new());
        {
            let mut insert = tx
                .prepare(
                    "INSERT OR IGNORE INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                )
                .map_err(failed)?;
            let mut there = tx
                .prepare(
                    "SELECT human_id,session_id,text,doc FROM integrator_stream
                     WHERE source=?1 AND source_key=?2 AND kind=?3",
                )
                .map_err(failed)?;
            for (r, key) in &fresh {
                let doc = r.doc.to_string();
                let n = insert
                    .execute(params![
                        human,
                        session,
                        r.kind,
                        r.source,
                        key,
                        stamp(r.at),
                        r.text,
                        doc
                    ])
                    .map_err(failed)?;
                if n == 1 {
                    done.new += 1;
                    known.push(r.id());
                    continue;
                }
                // Ignored: the same row again, or something else under the key.
                let held: Option<Held> = there
                    .query_row(params![r.source, key, r.kind], |x| {
                        Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?))
                    })
                    .optional()
                    .map_err(failed)?;
                if held == Some((human, Some(session), r.text.clone(), Some(doc))) {
                    done.replayed += 1;
                    known.push(r.id());
                } else {
                    done.conflicting += 1;
                    conflicting.push((r.id(), key.clone()));
                }
            }
        }
        tx.commit().map_err(failed)?;
        self.written.extend(known);
        for (id, key) in conflicting {
            eprintln!(
                "daimon-entry: app_stream: {} {key} already holds another row; this one is not written",
                id.0
            );
            self.conflicts.insert(id);
        }
        Ok(Some(done))
    }
}

fn news(core: &Core, after: Option<u64>) -> Option<(u64, Observation)> {
    let (_, at) = core.store().outbox_bounds().ok()?;
    (after != Some(at)).then(|| (at, core.observe()))
}

/// Writes the stream while the host runs: a pass whenever the core's outbox
/// moved, at most every second. `space` is this core's id space, `start`
/// where the stream starts.
pub(crate) fn run(
    handle: &HostHandle,
    home: &str,
    space: &str,
    start: &Arc<Start>,
    mut writer: Writer,
) {
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    let mut seen = wake.seen();
    let mut after = None;
    let human = writer.human.to_string();
    loop {
        let (h, s, p) = (home.to_owned(), space.to_owned(), human.clone());
        let start = start.clone();
        match call(handle, move |core, now| {
            news(core, after).map(|(at, mut obs)| {
                start.keep(&mut obs);
                (at, rows(&obs, &h, &s, &p, now))
            })
        }) {
            None => return,
            Some(None) => {}
            Some(Some((at, rows))) => match writer.write(&rows) {
                Ok(Some(_)) => after = Some(at),
                Ok(None) => {}
                Err(e) => {
                    eprintln!(
                        "daimon-entry: app_stream {}: {e}; written again later",
                        writer.path.display()
                    );
                    writer.conn = None;
                }
            },
        }
        seen = wake.wait(seen, Duration::from_secs(1));
    }
}

#[cfg(test)]
#[path = "../tests/unit/stream.rs"]
mod tests;
