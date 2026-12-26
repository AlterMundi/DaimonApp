//! The person's pause of every conversation of this host, for a time (ruling
//! of 26 December 2026 on the global Stop). One row: who, when, until. Only
//! the Gateway writes it, where it takes the person's own message from
//! Telegram; each entry reads the newest and applies it to the conversation
//! it serves. Its date ends it: nobody has to. No command, tool or journal
//! item writes one.
//!
//! Beside it, what each entry says of it. An entry that says nothing is known
//! by its writer's lock ([`FlagStore::served`]), never taken for stopped.

use std::os::unix::fs::MetadataExt;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::store::{i, u};
use crate::{ConversationKey, Engine, FlagError, FlagStore};

/// The tables, created with the store.
pub(crate) const PAUSES: &str = "CREATE TABLE IF NOT EXISTS pauses(
    n INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, person TEXT NOT NULL,
    at INTEGER NOT NULL, until INTEGER NOT NULL, ended INTEGER);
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
    /// When it is over by itself.
    pub until: u64,
    /// When the person ended it before.
    pub ended: Option<u64>,
}

impl Pause {
    /// Whether it still holds: not once the clock was set back to before it.
    #[must_use]
    pub fn holds(&self, now: u64) -> bool {
        self.ended.is_none() && now < self.until && now.saturating_add(CLOCK_SLIPS_MS) >= self.at
    }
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
}

/// The name of a conversation, and the state and detail its entry wrote.
type Said = (Option<String>, Option<String>, Option<String>);

fn row(r: &Row<'_>) -> rusqlite::Result<Pause> {
    Ok(Pause {
        id: r.get(0)?,
        person: r.get(1)?,
        at: u(r.get(2)?),
        until: u(r.get(3)?),
        ended: r.get::<_, Option<i64>>(4)?.map(u),
    })
}

fn newest(conn: &Connection) -> Result<Option<Pause>, FlagError> {
    let sql = "SELECT id, person, at, until, ended FROM pauses ORDER BY n DESC LIMIT 1";
    Ok(conn.query_row(sql, [], row).optional()?)
}

impl FlagStore {
    /// The person paused everything. The same message again changes nothing:
    /// false.
    pub fn pause_all(&mut self, p: &Pause) -> Result<bool, FlagError> {
        let new = self.conn.execute(
            "INSERT OR IGNORE INTO pauses(id, person, at, until) VALUES(?1, ?2, ?3, ?4)",
            params![p.id, p.person, i(p.at), i(p.until)],
        )?;
        Ok(new == 1)
    }

    /// The person ended the pause before its date; the one that was ended.
    pub fn resume_all(&mut self, now: u64) -> Result<Option<Pause>, FlagError> {
        let tx = self.tx()?;
        let held = newest(&tx)?.filter(|p| p.holds(now));
        if let Some(p) = &held {
            tx.execute(
                "UPDATE pauses SET ended = ?2 WHERE id = ?1",
                params![p.id, i(now)],
            )?;
        }
        tx.commit()?;
        Ok(held)
    }

    /// The newest pause, which is the one that counts, also when it is over.
    pub fn pause(&self) -> Result<Option<Pause>, FlagError> {
        newest(&self.conn)
    }

    /// An entry says how its conversation stands.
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
               detail = excluded.detail, at = excluded.at",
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
            all.push(PauseAnswer {
                name: name.unwrap_or_else(|| conversation.to_string()),
                // A state of another release is none that is known here.
                said: state
                    .and_then(|s| crate::named(&s).ok())
                    .map(|s| (s, detail.unwrap_or_default())),
                served: self.served(&conversation, &locks),
                conversation,
            });
        }
        Ok(all)
    }

    /// Whether an entry holds the writer's lock of this conversation. Read,
    /// never taken: an entry that starts meanwhile would find it busy.
    fn served(&self, key: &ConversationKey, locks: &[u64]) -> bool {
        let store = self.conn.path().map(std::fs::canonicalize);
        let Some(Ok(store)) = store else {
            return false;
        };
        std::fs::metadata(writer_lock(&store, key)).is_ok_and(|m| locks.contains(&m.ino()))
    }
}

/// Where the one writer of a conversation holds its lock: beside the store,
/// named by its canonical path.
#[must_use]
pub fn writer_lock(store: &std::path::Path, key: &ConversationKey) -> std::path::PathBuf {
    let key = key.as_str().replace([':', '/'], "_");
    format!("{}.writer-{key}.lock", store.display()).into()
}

/// The inodes that some process holds a lock on. The kernel gives the list in
/// pieces, and a lock let go between two of them hides another that is held:
/// what any of several readings shows counts.
fn locked() -> Vec<u64> {
    let mut held: Vec<u64> = (0..5).flat_map(|_| locks_now()).collect();
    held.sort_unstable();
    held.dedup();
    held
}

fn locks_now() -> Vec<u64> {
    let all = std::fs::read_to_string("/proc/locks").unwrap_or_default();
    // `1: FLOCK  ADVISORY  WRITE 1234 09:02:5678 0 EOF`
    all.lines()
        .filter(|l| l.contains("FLOCK") && !l.contains("->"))
        .filter_map(|l| l.split_whitespace().find(|w| w.matches(':').count() == 2))
        .filter_map(|w| w.rsplit(':').next()?.parse().ok())
        .collect()
}
