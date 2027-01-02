//! The conversations that the person put away, and those they brought back
//! (#1787): one that is away is not in the list that an app shows. It holds
//! nothing else: what was asked there goes on, and its messages are kept.
//!
//! It is a table of its own, beside `conversations`: one that sleeps with the
//! earlier engine has no row there, and would be taken for one of the new
//! engine if it had. Without a row here the person did not say, and whoever
//! shows the list goes by what was known of it before.

use rusqlite::params;

use crate::store::{i, u};
use crate::{ConversationKey, FlagError, FlagStore};

/// The table, created with the store.
pub(crate) const PUT_AWAY: &str = "CREATE TABLE IF NOT EXISTS put_away(
    conversation TEXT PRIMARY KEY, away INTEGER NOT NULL, at INTEGER NOT NULL,
    who TEXT NOT NULL)";

/// What the person said last of one conversation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PutAway {
    /// The conversation.
    pub conversation: ConversationKey,
    /// Whether it is away.
    pub away: bool,
    /// Since when (ms).
    pub at: u64,
    /// Through what they said it.
    pub who: String,
}

impl FlagStore {
    /// The person puts a conversation away, or brings it back, at that moment
    /// (`at`, ms). The latest that they said stands, in whatever order it is
    /// told here, so telling it again changes nothing.
    pub fn put_away(
        &self,
        key: &ConversationKey,
        away: bool,
        who: &str,
        at: u64,
    ) -> Result<(), FlagError> {
        self.conn.execute(
            "INSERT INTO put_away(conversation, away, at, who) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(conversation) DO UPDATE SET away = excluded.away, at = excluded.at,
             who = excluded.who WHERE excluded.at >= at",
            params![key.as_str(), away, i(at), who],
        )?;
        Ok(())
    }

    /// What they said of each one. None of a store that an earlier release made
    /// and no later one opened yet.
    pub fn all_put_away(&self) -> Result<Vec<PutAway>, FlagError> {
        if !self.conn.table_exists(None, "put_away")? {
            return Ok(Vec::new());
        }
        let mut rows = (self.conn)
            .prepare("SELECT conversation, away, at, who FROM put_away ORDER BY conversation")?;
        let rows = rows.query_map([], |r| {
            Ok(PutAway {
                conversation: ConversationKey::new(r.get::<_, String>(0)?),
                away: r.get(1)?,
                at: u(r.get(2)?),
                who: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
