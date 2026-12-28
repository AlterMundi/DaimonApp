//! The person's pause of every conversation of this host, for a time (ruling
//! of 26 December 2026 on the global Stop). One row: who, when, until. Only
//! the Gateway writes it, where it takes the person's own message from
//! Telegram; each entry reads it and applies it to the conversation
//! it serves. Its date ends it: nobody has to. No command, tool or journal
//! item writes one.
//!
//! The person's messages of several topics may be taken in another order than
//! they wrote them. Each one is decided once ([`FlagStore::decide_pause`]) and
//! kept, also where it changed nothing: one that was read before, or that comes
//! after a later one, neither ends nor begins a pause. Their order is the date
//! of Telegram and its number, compared whole (`Order` in the core).
//!
//! Beside it, what each entry says of it. An entry that says nothing is known
//! by its writer's lock ([`FlagStore::holder`]), never taken for stopped.

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::store::{i, u};
use crate::{ConversationKey, Engine, FlagError, FlagStore};

/// The tables, created with the store.
pub(crate) const PAUSES: &str = "CREATE TABLE IF NOT EXISTS pauses(
    n INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, person TEXT NOT NULL,
    at INTEGER NOT NULL, number INTEGER NOT NULL, until INTEGER NOT NULL,
    ended INTEGER, since INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS pause_orders(sent INTEGER NOT NULL, number INTEGER NOT NULL,
    PRIMARY KEY(sent, number));
CREATE TABLE IF NOT EXISTS pause_receipts(pause TEXT NOT NULL, conversation TEXT NOT NULL,
    state TEXT NOT NULL, detail TEXT NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(pause, conversation))";

/// How much earlier than the order a clock may read, corrected as it runs.
const CLOCK_SLIPS_MS: u64 = 60_000;

/// One pause of everything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    /// The message that ordered it (`tg:UPDATE`).
    pub id: String,
    /// Who.
    pub person: String,
    /// When the person sent it, by the surface's date (milliseconds).
    pub at: u64,
    /// The number of that message there, which orders those of one second.
    pub number: u64,
    /// When it is over by itself.
    pub until: u64,
    /// When the person ended it before.
    pub ended: Option<u64>,
    /// When it was written, and began to stand here.
    pub since: u64,
}

impl Pause {
    /// Whether it still holds: not once the clock was set back to before it.
    #[must_use]
    pub fn holds(&self, now: u64) -> bool {
        self.ended.is_none() && now < self.until && now.saturating_add(CLOCK_SLIPS_MS) >= self.since
    }
}

/// What a message of the person asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PauseAsk {
    /// A pause until then, for this person.
    Stand(String, u64),
    /// The end of the one that stands.
    End,
    /// A pause that is not given, as one whose time was over when it was read.
    Refused,
}

/// What a message of the person changed, the first time that it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseCame {
    /// Its pause stands.
    Stands,
    /// It ended the one that stood.
    Ended,
    /// None stood, or what it asked for was not given.
    Nothing,
    /// It was read before, or the person wrote a later one that was.
    Before,
}

/// How a conversation stands in a pause, as its entry says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseState {
    /// Something may still run; the detail says what is waited for.
    Stopping,
    /// Nothing runs, by an observed end; the detail names what goes on in the
    /// background.
    Stopped,
    /// What it was doing ended, but its harness cannot say whether it runs
    /// something by itself.
    Mute,
    /// It answers what the person wrote after the order; the detail names what
    /// its harness goes on with in the background, subagents too.
    Answering,
    /// The person took it out of the pause.
    Lifted,
}

/// What is known of one conversation of the new engine in a pause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PauseAnswer {
    /// The conversation.
    pub conversation: ConversationKey,
    /// The name its entry gave it.
    pub name: String,
    /// What its entry said, and the detail.
    pub said: Option<(PauseState, String)>,
    /// Whether an entry serves it now.
    pub served: bool,
    /// The process that does, where the kernel names it.
    #[serde(skip)]
    pub process: Option<u32>,
}

/// The name of a conversation, and the state and detail its entry wrote.
type Said = (Option<String>, Option<String>, Option<String>);

const COLUMNS: &str = "id, person, at, number, until, ended, since";

fn row(r: &Row<'_>) -> rusqlite::Result<Pause> {
    Ok(Pause {
        id: r.get(0)?,
        person: r.get(1)?,
        at: u(r.get(2)?),
        number: u(r.get(3)?),
        until: u(r.get(4)?),
        ended: r.get::<_, Option<i64>>(5)?.map(u),
        since: u(r.get(6)?),
    })
}

fn newest(conn: &Connection) -> Result<Option<Pause>, FlagError> {
    let sql = format!("SELECT {COLUMNS} FROM pauses ORDER BY n DESC LIMIT 1");
    Ok(conn.query_row(&sql, [], row).optional()?)
}

impl FlagStore {
    /// Decides the person's message of `sent`, the surface's date, and `number`,
    /// once. What holds after it is what [`FlagStore::pause`] says.
    pub fn decide_pause(
        &mut self,
        (sent, number): (u64, u64),
        asks: &PauseAsk,
        now: u64,
    ) -> Result<PauseCame, FlagError> {
        let tx = self.tx()?;
        let place = params![i(sent), i(number)];
        let read = "SELECT EXISTS(SELECT 1 FROM pause_orders WHERE (sent, number) >= (?1, ?2))";
        if tx.query_row(read, place, |r| r.get(0))? {
            return Ok(PauseCame::Before);
        }
        let came = match asks {
            PauseAsk::Stand(person, until) => {
                tx.execute(
                    "INSERT INTO pauses(id, person, at, number, until, since)
                     VALUES('tg:' || ?2, ?3, ?1, ?2, ?4, ?5)",
                    params![i(sent), i(number), person, i(*until), i(now)],
                )?;
                PauseCame::Stands
            }
            PauseAsk::End => match newest(&tx)?.filter(|p| p.holds(now)) {
                Some(p) => {
                    let end = "UPDATE pauses SET ended = ?2 WHERE id = ?1";
                    tx.execute(end, params![p.id, i(now)])?;
                    PauseCame::Ended
                }
                None => PauseCame::Nothing,
            },
            PauseAsk::Refused => PauseCame::Nothing,
        };
        tx.execute(
            "INSERT INTO pause_orders(sent, number) VALUES(?1, ?2)",
            place,
        )?;
        tx.commit()?;
        Ok(came)
    }

    /// The newest pause, which is the one that counts, also when it is over.
    pub fn pause(&self) -> Result<Option<Pause>, FlagError> {
        newest(&self.conn)
    }

    /// Whether a pause holds a conversation now: the newest one does, and the
    /// person did not take this conversation out of it. From the moment it is
    /// written, when no time of it went by.
    pub fn pause_holds(&self, key: &ConversationKey, now: u64) -> Result<bool, FlagError> {
        // Both of the same moment.
        let read = self.conn.unchecked_transaction()?;
        let Some(row) = newest(&read)?.filter(|row| row.holds(now)) else {
            return Ok(false);
        };
        let lifted: bool = read.query_row(
            "SELECT EXISTS(SELECT 1 FROM pause_receipts WHERE pause = ?1 AND conversation = ?2 AND state = 'lifted')",
            params![row.id, key.as_str()],
            |r| r.get(0),
        )?;
        Ok(!lifted)
    }

    /// How long a conversation stood paused between two moments, in
    /// milliseconds: by the rows, each until its date, the person's word or the
    /// one that took its place, and by what its entry said when the person took
    /// it out. It needs no entry that serves it, nor anybody who looked
    /// meanwhile.
    pub fn paused_ms(&self, key: &ConversationKey, from: u64, to: u64) -> Result<u64, FlagError> {
        let mut spans = self.conn.prepare_cached(
            "SELECT since, MIN(until, COALESCE(ended, until), COALESCE(LEAD(since) OVER (ORDER BY n), until),
                    COALESCE((SELECT at FROM pause_receipts WHERE pause = pauses.id
                              AND conversation = ?1 AND state = 'lifted'), until))
             FROM pauses",
        )?;
        let spans = spans.query_map([key.as_str()], |r| Ok((u(r.get(0)?), u(r.get(1)?))))?;
        spans
            .map(|span| {
                let (since, end) = span?;
                Ok(end.min(to).saturating_sub(since.max(from)))
            })
            .sum()
    }

    /// An entry says how its conversation stands. Said again, it is as before
    /// since then.
    pub fn answer_pause(
        &mut self,
        pause: &str,
        key: &ConversationKey,
        (state, detail): (PauseState, &str),
        now: u64,
    ) -> Result<(), FlagError> {
        let state = serde_json::to_value(state)?;
        self.conn.execute(
            "INSERT INTO pause_receipts(pause, conversation, state, detail, at) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(pause, conversation) DO UPDATE SET state = excluded.state,
               detail = excluded.detail,
               at = CASE WHEN state = excluded.state THEN at ELSE excluded.at END",
            params![pause, key.as_str(), state.as_str(), detail, i(now)],
        )?;
        Ok(())
    }

    /// Every conversation of the new engine, and what is known of it in this
    /// pause.
    pub fn pause_answers(&self, pause: &str) -> Result<Vec<PauseAnswer>, FlagError> {
        let mut said = self.conn.prepare(
            "SELECT (SELECT name FROM conversations WHERE id = ?2), r.state, r.detail
             FROM (SELECT 1) LEFT JOIN pause_receipts r ON r.pause = ?1 AND r.conversation = ?2",
        )?;
        let locks = locked();
        let mut all = Vec::new();
        for (conversation, owner) in self.owners()? {
            if owner.engine != Engine::New {
                continue;
            }
            let (name, state, detail): Said = said
                .query_row(params![pause, conversation.as_str()], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
            let holder = self.holder(&conversation, &locks);
            all.push(PauseAnswer {
                name: name.unwrap_or_else(|| conversation.to_string()),
                // A state of another release is none that is known here.
                said: state
                    .and_then(|s| crate::named(&s).ok())
                    .map(|s| (s, detail.unwrap_or_default())),
                served: holder.is_some(),
                process: holder.filter(|p| *p > 0),
                conversation,
            });
        }
        Ok(all)
    }

    /// The entry that holds the writer's lock of this conversation. Read,
    /// never taken: an entry that starts meanwhile would find it busy.
    fn holder(&self, key: &ConversationKey, locks: &Locks) -> Option<u32> {
        let store = std::fs::canonicalize(self.conn.path()?).ok()?;
        let lock = std::fs::metadata(writer_lock(&store, key)).ok()?;
        locks.get(&lock.ino()).copied()
    }
}

/// Where the one writer of a conversation holds its lock: beside the store,
/// named by its canonical path.
#[must_use]
pub fn writer_lock(store: &std::path::Path, key: &ConversationKey) -> std::path::PathBuf {
    let key = key.as_str().replace([':', '/'], "_");
    format!("{}.writer-{key}.lock", store.display()).into()
}

/// The process that holds each lock, by the inode; 0 where it is of another
/// namespace.
type Locks = BTreeMap<u64, u32>;

/// The inodes that some process holds a lock on. The kernel gives the list in
/// pieces, and a lock let go between two of them hides another that is held:
/// what any of several readings shows counts.
fn locked() -> Locks {
    (0..5).flat_map(|_| locks_now()).collect()
}

fn locks_now() -> Vec<(u64, u32)> {
    let all = std::fs::read_to_string("/proc/locks").unwrap_or_default();
    // `1: FLOCK  ADVISORY  WRITE 1234 09:02:5678 0 EOF`
    all.lines()
        .filter(|l| l.contains("FLOCK") && !l.contains("->"))
        .filter_map(|l| {
            let words: Vec<&str> = l.split_whitespace().collect();
            let at = words.iter().position(|w| w.matches(':').count() == 2)?;
            let process = words.get(at.checked_sub(1)?)?.parse().unwrap_or(0);
            let inode = words[at].rsplit(':').next()?.parse().ok()?;
            Some((inode, process))
        })
        .collect()
}
