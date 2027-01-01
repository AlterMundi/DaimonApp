//! The write budget of one Telegram bot account, shared by every entry that
//! writes as that bot (J13, F15; review of #1777, item 2).
//!
//! Each entry serves one conversation with its own relay, so neither the
//! entry process nor the relay sees the other entries of the same bot. The
//! flag store is the one file they all open already: the account's recent
//! writes and its rate-limit hold live here, keyed by the bot's name, and
//! every decision is one `BEGIN IMMEDIATE` transaction. A 429 on one entry
//! holds every entry of the bot, a restart included; the sliding window
//! counts every entry's writes.

use rusqlite::{Connection, OptionalExtension, params};

use crate::store::{i, u};
use crate::{FlagError, FlagStore};

/// The tables, created with the store. A write row lives for one window: it
/// is deleted by the next request of its bot once the window has passed it.
pub(crate) const BOT_BUDGET: &str = "CREATE TABLE IF NOT EXISTS bot_writes(bot TEXT NOT NULL,
        at INTEGER NOT NULL, projection INTEGER NOT NULL);
    CREATE INDEX IF NOT EXISTS bot_writes_at ON bot_writes(bot, at);
    CREATE TABLE IF NOT EXISTS bot_holds(bot TEXT PRIMARY KEY, until INTEGER NOT NULL);";

/// A bot account's allowance: `capacity` writes per `window_ms`, every kind
/// counted, at most `projection_share` of them projections (reactions,
/// "typing"), so `capacity - projection_share` places of every window are
/// kept for replies (the rule of `daimon_core::budget::SurfaceBudget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotBudget {
    /// The window (milliseconds).
    pub window_ms: u64,
    /// Writes per window.
    pub capacity: u64,
    /// Of those, projections at most.
    pub projection_share: u64,
}

impl BotBudget {
    /// What the bot account of a flag store may write in Telegram.
    pub const TELEGRAM: Self = Self {
        window_ms: 60_000,
        capacity: 40,
        projection_share: 24,
    };
}

impl FlagStore {
    /// Asks for one write of `bot`'s account at `now` (milliseconds since
    /// the epoch). `None`: recorded, write now. `Some(t)`: not before `t`
    /// (a rate-limit hold, or a full window).
    pub fn bot_write(
        &mut self,
        bot: &str,
        now: u64,
        projection: bool,
        budget: BotBudget,
    ) -> Result<Option<u64>, FlagError> {
        let tx = self.tx()?;
        if let Some(until) = busy(&tx, bot, now, projection, budget)? {
            return Ok(Some(until));
        }
        tx.execute(
            "DELETE FROM bot_writes WHERE bot = ?1 AND at <= ?2",
            params![bot, i(now.saturating_sub(budget.window_ms))],
        )?;
        tx.execute(
            "INSERT INTO bot_writes(bot, at, projection) VALUES(?1, ?2, ?3)",
            params![bot, i(now), projection],
        )?;
        tx.commit()?;
        Ok(None)
    }

    /// The surface answered `bot`'s write with a rate limit: every entry of
    /// the bot writes nothing before `until`. A later hold never shortens an
    /// earlier one.
    pub fn bot_rate_limited(&mut self, bot: &str, until: u64) -> Result<(), FlagError> {
        let tx = self.tx()?;
        tx.execute(
            "INSERT INTO bot_holds(bot, until) VALUES(?1, ?2)
             ON CONFLICT(bot) DO UPDATE SET until = MAX(until, excluded.until)",
            params![bot, i(until)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// What [`Self::bot_write`] would say at `now`, with nothing recorded.
    pub fn bot_busy(
        &self,
        bot: &str,
        now: u64,
        projection: bool,
        budget: BotBudget,
    ) -> Result<Option<u64>, FlagError> {
        busy(&self.conn, bot, now, projection, budget)
    }
}

/// Until when `bot` may not write, if so: a rate limit's hold, or a window
/// that is full.
fn busy(
    conn: &Connection,
    bot: &str,
    now: u64,
    projection: bool,
    budget: BotBudget,
) -> Result<Option<u64>, FlagError> {
    let until: Option<i64> = conn
        .query_row(
            "SELECT until FROM bot_holds WHERE bot = ?1 AND until > ?2",
            params![bot, i(now)],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(until) = until {
        return Ok(Some(u(until)));
    }
    let (total, projections, first): (i64, i64, Option<i64>) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(projection), 0), MIN(at) FROM bot_writes WHERE bot = ?1 AND at > ?2",
        params![bot, i(now.saturating_sub(budget.window_ms))],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let (total, projections) = (u(total), u(projections));
    let capacity = budget.capacity.max(1);
    let share = budget.projection_share.min(capacity - 1);
    // Never more than `capacity` writes of the bot in a window, of every
    // kind (review of #1777, round 2: replies did not count the
    // projections). Replies come first because projections never pass
    // their share: `capacity - share` places of every window are kept
    // for replies.
    let allowed = total < capacity && (!projection || projections < share);
    Ok((!allowed).then(|| first.map_or(now, u).saturating_add(budget.window_ms)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: BotBudget = BotBudget {
        window_ms: 60_000,
        capacity: 3,
        projection_share: 1,
    };

    fn two() -> Result<(tempfile::TempDir, FlagStore, FlagStore), FlagError> {
        let dir = tempfile::tempdir().map_err(|e| FlagError::Corrupt(e.to_string()))?;
        let path = dir.path().join("flag.sqlite");
        let (a, b) = (FlagStore::open(&path)?, FlagStore::open(&path)?);
        Ok((dir, a, b))
    }

    /// A 429 on one entry holds the other entry of the same bot until it
    /// lifts; another bot is not held.
    #[test]
    fn a_429_on_one_entry_holds_every_entry_of_the_bot() -> Result<(), FlagError> {
        let (_dir, mut a, mut b) = two()?;
        a.bot_rate_limited("bot", 5_000)?;
        assert_eq!(b.bot_busy("bot", 1_000, false, BUDGET)?, Some(5_000));
        assert_eq!(b.bot_write("bot", 1_000, false, BUDGET)?, Some(5_000));
        assert_eq!(b.bot_write("bot", 1_000, true, BUDGET)?, Some(5_000));
        assert_eq!(b.bot_write("other", 1_000, false, BUDGET)?, None);
        // A shorter hold later does not shorten it.
        b.bot_rate_limited("bot", 2_000)?;
        assert_eq!(a.bot_busy("bot", 1_000, false, BUDGET)?, Some(5_000));
        assert_eq!(a.bot_write("bot", 5_000, false, BUDGET)?, None);
        assert_eq!(a.bot_busy("bot", 5_000, false, BUDGET)?, None);
        Ok(())
    }

    /// The window counts the writes of every entry of the bot; projections
    /// get their share and never a reply's place.
    #[test]
    fn the_window_counts_every_entry_of_the_bot() -> Result<(), FlagError> {
        let (_dir, mut a, mut b) = two()?;
        assert_eq!(a.bot_write("bot", 1_000, true, BUDGET)?, None);
        assert_eq!(
            b.bot_write("bot", 1_100, true, BUDGET)?,
            Some(61_000),
            "a projection over the share of the bot"
        );
        assert_eq!(a.bot_write("bot", 1_200, false, BUDGET)?, None);
        assert_eq!(b.bot_write("bot", 1_300, false, BUDGET)?, None);
        assert_eq!(
            b.bot_write("bot", 1_400, false, BUDGET)?,
            Some(61_000),
            "a fourth write in a window of three"
        );
        // Asking takes no place.
        assert_eq!(b.bot_busy("bot", 1_400, false, BUDGET)?, Some(61_000));
        assert_eq!(b.bot_busy("bot", 61_000, false, BUDGET)?, None);
        // The window moves on: the projection leaving it lets a reply in;
        // a full window holds a projection too.
        assert_eq!(a.bot_write("bot", 61_000, false, BUDGET)?, None);
        assert_eq!(a.bot_write("bot", 61_000, true, BUDGET)?, Some(61_200));
        assert_eq!(a.bot_write("bot", 61_200, false, BUDGET)?, None);
        Ok(())
    }

    /// Review of #1777, round 2: two entries of one bot, 24 projections
    /// then 41 replies in one window of 40 admitted 64 writes. Every write
    /// counts: 40 at most, 16 of them replies.
    #[test]
    fn projections_and_replies_together_keep_the_capacity() -> Result<(), FlagError> {
        let budget = BotBudget {
            window_ms: 60_000,
            capacity: 40,
            projection_share: 24,
        };
        let (_dir, mut a, mut b) = two()?;
        let mut projections = 0;
        for k in 0..24 {
            let store = if k % 2 == 0 { &mut a } else { &mut b };
            if store.bot_write("bot", 1_000 + k, true, budget)?.is_none() {
                projections += 1;
            }
        }
        let mut replies = 0;
        for k in 0..41 {
            let store = if k % 2 == 0 { &mut b } else { &mut a };
            if store.bot_write("bot", 2_000 + k, false, budget)?.is_none() {
                replies += 1;
            }
        }
        assert_eq!(projections, 24);
        assert_eq!(
            projections + replies,
            40,
            "writes admitted in a window of 40"
        );
        assert_eq!(
            a.bot_write("bot", 3_000, false, budget)?,
            Some(61_000),
            "a reply in a full window waits for its first write to leave"
        );
        Ok(())
    }
}
