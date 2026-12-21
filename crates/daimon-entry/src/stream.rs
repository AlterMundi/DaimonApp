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
//! - **Only what this core made.** An original, turn or delivery a handover
//!   translated from the old engine is already in the stream under the old
//!   engine's sources; only ids of this core's own id space are written.
//! - **Not what the Gateway shows itself.** A DaimonApp original and the
//!   answers on its `web` surface are recorded by the Gateway, which is
//!   their backend (`gateway.rs`, #1785): neither is written here.
//! - **Once.** Every row has its `(source, key, kind)`, the table's unique
//!   key: a row is inserted or ignored, so a restart writes the history
//!   again and changes nothing. A status is keyed by what it says, as the
//!   old triggers key theirs (`ID:STATUS`).
//! - **Never the old engine's sources.** Only the read model is written: no
//!   table the Gateway acts on (its Telegram outbox, its turns) is touched.
//!
//! Without `app_stream`, or while the old store has no session for the
//! conversation's key, nothing is written and the conversation serves as
//! before.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use daimon_core::Core;
use daimon_core::host::HostHandle;
use daimon_core::ids::Timestamp;
use daimon_core::model::{Author, DeliveryKind, Surface, TurnResult};
use daimon_core::observe::Observation;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};
use serde::Deserialize;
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

/// The rows of the conversation `home` in an observation: its originals
/// (with their phase), its turns' statuses and the replies on its own
/// surfaces, in the order they happened.
pub(crate) fn rows(obs: &Observation, home: &str, space: &str, now: Timestamp) -> Vec<Row> {
    let mut out = Vec::new();
    let mut received = std::collections::HashMap::new();
    for o in &obs.originals {
        if o.conversation.0 != home || o.surface == Surface::Web || !made_here(&o.id.0, space) {
            continue;
        }
        let at = o.receipts.reception.0;
        received.insert(o.id.clone(), at);
        let (channel, role) = match (o.surface, &o.author) {
            (Surface::Telegram, Author::Human { .. }) => (format!("telegram:{home}"), "human"),
            (Surface::Matrix, _) => ("tribu".to_string(), "peer"),
            (Surface::Telegram, _) => (format!("telegram:{home}"), "authored"),
            _ => ("internal".to_string(), "authored"),
        };
        let update = o
            .dedup
            .as_deref()
            .and_then(|d| d.strip_prefix("tg:"))
            .and_then(|n| n.parse::<i64>().ok());
        let turn = o.attempts.last().map(|a| a.turn.0.clone());
        out.push(Row {
            kind: "original",
            source: "core_originals",
            key: o.id.0.clone(),
            at,
            text: Some(bounded(&o.text)),
            doc: json!({"channel": channel, "role": role, "input_id": o.id.0,
                "update_id": update, "conversation": home, "engine": "new",
                "voice": matches!(o.kind, daimon_core::model::InputKind::VoiceTranscript)}),
        });
        if let Some(t) = o.receipts.incorporation {
            out.push(Row {
                kind: "status",
                source: "core_originals",
                key: format!("{}:incorporated", o.id.0),
                at: t.0,
                text: None,
                doc: json!({"input_id": o.id.0, "native_accepted": true, "local_turn": turn}),
            });
        }
        let name = phase(&o.outcome);
        let at = match name {
            "answered" => o.receipts.publication.or(o.receipts.incorporation),
            "accepted" => o.receipts.incorporation,
            _ => None,
        }
        .map_or(at, |t| t.0.max(at));
        out.push(Row {
            kind: "status",
            source: "core_originals",
            key: format!("{}:{name}", o.id.0),
            at,
            text: None,
            doc: json!({"input_id": o.id.0, "phase": name, "local_turn": turn}),
        });
    }
    let mut answered = std::collections::HashMap::new();
    for d in &obs.deliveries {
        let shown = matches!(d.destination.surface, Surface::Telegram | Surface::Matrix)
            && d.destination.conversation == home
            && made_here(&d.id.0, space);
        let kind = match d.kind {
            DeliveryKind::Answer => "answer",
            DeliveryKind::Notice => "notice",
            DeliveryKind::File => "file",
            DeliveryKind::Progress => continue,
        };
        if !shown {
            continue;
        }
        if let Some(t) = &d.turn {
            let last = answered.entry(t.clone()).or_insert(0);
            *last = d.created_at.0.max(*last);
        }
        out.push(Row {
            kind: "reply",
            source: "core_deliveries",
            key: d.id.0.clone(),
            at: d.created_at.0,
            text: Some(bounded(&d.text)),
            doc: json!({"delivery": d.id.0, "kind": kind,
                "local_turn": d.turn.as_ref().map(|t| t.0.clone()),
                "covers": d.covers.iter().map(|o| o.0.clone()).collect::<Vec<_>>(),
                "part": d.part, "parts": d.parts, "conversation": home, "engine": "new"}),
        });
    }
    for t in &obs.turns {
        if t.conversation.0 != home || !made_here(&t.id.0, space) {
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

/// The writer's connection to the old store and what it knows is there.
pub(crate) struct Writer {
    path: PathBuf,
    human: i64,
    chat: i64,
    thread: Option<i64>,
    conn: Option<Connection>,
    written: HashSet<(&'static str, String, &'static str)>,
    missing_told: bool,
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
        Ok(Self {
            path: path.to_path_buf(),
            human,
            chat,
            thread,
            conn: None,
            written: HashSet::new(),
            missing_told: false,
        })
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

    /// Writes the rows not written yet; returns how many were new to the
    /// store. Nothing is written while the store has no session of the
    /// conversation (`Ok(None)`).
    pub(crate) fn write(&mut self, rows: &[Row]) -> Result<Option<usize>, String> {
        let fresh: Vec<&Row> = rows
            .iter()
            .filter(|r| !self.written.contains(&r.id()))
            .collect();
        if fresh.is_empty() {
            return Ok(Some(0));
        }
        let (human, chat, thread) = (self.human, self.chat, self.thread);
        let failed = |e: rusqlite::Error| e.to_string();
        let conn = self.conn()?;
        let tx = conn.transaction().map_err(failed)?;
        let session: Option<i64> = tx
            .query_row(
                "SELECT id FROM sessions WHERE chat_id=?1 AND thread_id IS ?2 ORDER BY id LIMIT 1",
                params![chat, thread],
                |r| r.get(0),
            )
            .optional()
            .map_err(failed)?;
        let Some(session) = session else {
            drop(tx);
            if !self.missing_told {
                eprintln!(
                    "daimon-entry: app_stream: the Gateway store has no session of this conversation; the stream waits"
                );
                self.missing_told = true;
            }
            return Ok(None);
        };
        let mut new = 0;
        {
            let mut insert = tx
                .prepare(
                    "INSERT OR IGNORE INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                )
                .map_err(failed)?;
            for r in &fresh {
                new += insert
                    .execute(params![
                        human,
                        session,
                        r.kind,
                        r.source,
                        r.key,
                        stamp(r.at),
                        r.text,
                        r.doc.to_string()
                    ])
                    .map_err(failed)?;
            }
        }
        tx.commit().map_err(failed)?;
        for r in fresh {
            self.written.insert(r.id());
        }
        Ok(Some(new))
    }
}

fn news(core: &Core, after: Option<u64>) -> Option<(u64, Observation)> {
    let (_, at) = core.store().outbox_bounds().ok()?;
    (after != Some(at)).then(|| (at, core.observe()))
}

/// Writes the stream while the host runs: a pass whenever the core's outbox
/// moved, at most every second. `space` is this core's id space.
pub(crate) fn run(handle: &HostHandle, home: &str, space: &str, mut writer: Writer) {
    let Some(wake) = call(handle, |core, _| core.wake()) else {
        return;
    };
    let mut seen = wake.seen();
    let mut after = None;
    loop {
        let (h, s) = (home.to_owned(), space.to_owned());
        match call(handle, move |core, now| {
            news(core, after).map(|(at, obs)| (at, rows(&obs, &h, &s, now)))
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
