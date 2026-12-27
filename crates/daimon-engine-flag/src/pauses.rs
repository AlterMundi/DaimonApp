//! The person's pause of every conversation of this host, for a time (ruling
//! of 26 December 2026 on the global Stop). One row: who, when, until. Only
//! the Gateway writes it, where it takes the person's own message from
//! Telegram; each entry reads it and applies it to the conversation
//! it serves. Its date ends it: nobody has to. No command, tool or journal
//! item writes one.
//!
//! The person's messages of several topics may be taken in another order than
//! they wrote them. Each one is decided once ([`FlagStore::decide_pause`]), by
//! when it was written, and what was decided is kept, also that it changed
//! nothing: an earlier one that comes later neither ends nor begins a pause.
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
    at INTEGER NOT NULL, until INTEGER NOT NULL, ended INTEGER, since INTEGER);
CREATE TABLE IF NOT EXISTS pause_orders(id TEXT PRIMARY KEY, sent INTEGER NOT NULL,
    number INTEGER NOT NULL, came TEXT NOT NULL, pause TEXT, at INTEGER NOT NULL);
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
    /// When it was written, and began to stand here.
    pub since: u64,
}

impl Pause {
    /// Whether it still holds: not once the clock was set back to before it.
    #[must_use]
    pub fn holds(&self, now: u64) -> bool {
        self.ended.is_none() && now < self.until && now.saturating_add(CLOCK_SLIPS_MS) >= self.at
    }
}

/// The person's message that orders a pause of everything, or ends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseOrder {
    /// The message (`tg:UPDATE`): read again, it is the same one.
    pub id: String,
    /// When the person sent it, as the surface dates it (milliseconds).
    pub sent: u64,
    /// Its number there, which orders those of one second.
    pub number: u64,
    /// What it asks for.
    pub asks: PauseAsk,
}

/// What a [`PauseOrder`] asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PauseAsk {
    /// This pause.
    Stand(Pause),
    /// The end of the one that stands.
    End,
    /// A pause that is not given, as one whose time was over when it was read.
    Refused,
}

/// What came of a [`PauseOrder`], as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PauseCame {
    /// It ordered this one.
    Ordered(Pause),
    /// It ended this one.
    Ended(Pause),
    /// It was to end one and none stood, or what it asked for was not given.
    Nothing,
    /// The person wrote a later one, which was taken before it: it changed
    /// nothing.
    Overtaken,
}

/// A pause, and until when it stands or stood: its date, the person's word or
/// the pause that took its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseSpan {
    /// Its place among them.
    pub n: u64,
    /// The row.
    pub pause: Pause,
    /// Its end.
    pub end: u64,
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

const COLUMNS: &str = "id, person, at, until, ended, COALESCE(since, at)";

fn row(r: &Row<'_>) -> rusqlite::Result<Pause> {
    Ok(Pause {
        id: r.get(0)?,
        person: r.get(1)?,
        at: u(r.get(2)?),
        until: u(r.get(3)?),
        ended: r.get::<_, Option<i64>>(4)?.map(u),
        since: u(r.get(5)?),
    })
}

fn newest(conn: &Connection) -> Result<Option<Pause>, FlagError> {
    let sql = format!("SELECT {COLUMNS} FROM pauses ORDER BY n DESC LIMIT 1");
    Ok(conn.query_row(&sql, [], row).optional()?)
}

/// What was decided of this message before.
fn decided(conn: &Connection, id: &str) -> Result<Option<PauseCame>, FlagError> {
    let sql = "SELECT came, pause FROM pause_orders WHERE id = ?1";
    let kept: Option<(String, Option<String>)> = conn
        .query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((came, pause)) = kept else {
        return Ok(None);
    };
    let sql = format!("SELECT {COLUMNS} FROM pauses WHERE id = ?1");
    let pause = conn.query_row(&sql, [pause], row).optional()?;
    Ok(Some(match (came.as_str(), pause) {
        ("ordered", Some(p)) => PauseCame::Ordered(p),
        ("ended", Some(p)) => PauseCame::Ended(p),
        ("nothing", _) => PauseCame::Nothing,
        _ => PauseCame::Overtaken,
    }))
}

impl FlagStore {
    /// Decides the person's message, once: read again it changes nothing and
    /// says what came of it then (the row as it is now), and whether this is
    /// the first time.
    pub fn decide_pause(
        &mut self,
        o: &PauseOrder,
        now: u64,
    ) -> Result<(PauseCame, bool), FlagError> {
        let tx = self.tx()?;
        if let Some(came) = decided(&tx, &o.id)? {
            return Ok((came, false));
        }
        let place = params![i(o.sent), i(o.number)];
        let later = "SELECT EXISTS(SELECT 1 FROM pause_orders WHERE (sent, number) > (?1, ?2))";
        let overtaken: bool = tx.query_row(later, place, |r| r.get(0))?;
        let (came, pause) = match &o.asks {
            _ if overtaken => ("overtaken", None),
            PauseAsk::Stand(p) => {
                tx.execute(
                    "INSERT INTO pauses(id, person, at, until, since) VALUES(?1, ?2, ?3, ?4, ?5)",
                    params![p.id, p.person, i(p.at), i(p.until), i(p.since)],
                )?;
                ("ordered", Some(p.id.clone()))
            }
            PauseAsk::Refused => ("nothing", None),
            PauseAsk::End => match newest(&tx)?.filter(|p| p.holds(now)) {
                Some(p) => {
                    let end = "UPDATE pauses SET ended = ?2 WHERE id = ?1";
                    tx.execute(end, params![p.id, i(now)])?;
                    ("ended", Some(p.id))
                }
                None => ("nothing", None),
            },
        };
        tx.execute(
            "INSERT INTO pause_orders(id, sent, number, came, pause, at) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![o.id, i(o.sent), i(o.number), came, pause, i(now)],
        )?;
        let came = decided(&tx, &o.id)?;
        tx.commit()?;
        Ok((came.unwrap_or(PauseCame::Overtaken), true))
    }

    /// The newest pause, which is the one that counts, also when it is over.
    pub fn pause(&self) -> Result<Option<Pause>, FlagError> {
        newest(&self.conn)
    }

    /// The pauses after the `n`th, the oldest first, with the time each stood:
    /// also those that nobody saw while they did.
    pub fn pauses_after(&self, n: u64) -> Result<Vec<PauseSpan>, FlagError> {
        let sql = format!("SELECT {COLUMNS}, n FROM pauses WHERE n > ?1 ORDER BY n");
        let mut all = self.conn.prepare_cached(&sql)?;
        let all = all.query_map([i(n)], |r| Ok((row(r)?, u(r.get(6)?))))?;
        let mut spans: Vec<PauseSpan> = Vec::new();
        for read in all {
            let (pause, n) = read?;
            if let Some(before) = spans.last_mut() {
                before.end = before.end.min(pause.since.max(before.pause.since));
            }
            let end = pause.ended.map_or(pause.until, |at| at.min(pause.until));
            spans.push(PauseSpan { n, pause, end });
        }
        Ok(spans)
    }

    /// How long a conversation stood paused between two moments, in
    /// milliseconds: by the rows, and by what its entry said when the person
    /// took it out. It needs no entry that serves it, nor anybody who looked
    /// meanwhile.
    pub fn paused_ms(&self, key: &ConversationKey, from: u64, to: u64) -> Result<u64, FlagError> {
        let mut lifted = self.conn.prepare_cached(
            "SELECT at FROM pause_receipts WHERE pause = ?1 AND conversation = ?2 AND state = 'lifted'",
        )?;
        let mut stood = 0;
        for span in self.pauses_after(0)? {
            let out: Option<i64> = lifted
                .query_row(params![span.pause.id, key.as_str()], |r| r.get(0))
                .optional()?;
            let end = span.end.min(out.map_or(to, u)).min(to);
            stood += end.saturating_sub(span.pause.since.max(from));
        }
        Ok(stood)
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
