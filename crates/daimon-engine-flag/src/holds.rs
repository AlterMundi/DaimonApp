//! What holds a conversation of this host (a Stop, the loop brake, its failed
//! turns), as its own entry says (#1998): the others ask it and do not see its
//! core. One row for each that is held, written when that changes and removed
//! when it ends. Facts alone: never what anybody wrote.
//!
//! A row counts only while the entry that wrote it serves. It says which one
//! that was by the instant at which it named its conversation
//! ([`FlagStore::register_entry`]): one of an earlier release, which writes no
//! row and removes none, names it at another. What is left of any other time
//! is not known to hold, nor not to.

use rusqlite::params;

use crate::store::{i, u};
use crate::{ConversationKey, Engine, FlagError, FlagStore};

/// The table, created with the store.
pub(crate) const HOLDS: &str = "CREATE TABLE IF NOT EXISTS holds(
    conversation TEXT PRIMARY KEY, entry INTEGER NOT NULL, kind TEXT NOT NULL,
    since INTEGER NOT NULL, lifts TEXT NOT NULL, waiting INTEGER NOT NULL)";

/// What an entry says that holds its conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldSaid {
    /// What does, by its name in the core.
    pub kind: String,
    /// Since when.
    pub since: u64,
    /// What lifts it, in words.
    pub lifts: String,
    /// How many requests of other conversations wait there.
    pub waiting: u64,
}

/// The same, as it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldRow {
    /// The conversation.
    pub conversation: ConversationKey,
    /// The name its entry gave it.
    pub name: String,
    /// What was said.
    pub said: HoldSaid,
    /// Whether who said it serves the conversation now.
    pub current: bool,
}

impl FlagStore {
    /// The entry of a conversation says what holds it now, or that nothing does.
    pub fn say_hold(
        &mut self,
        key: &ConversationKey,
        said: Option<&HoldSaid>,
    ) -> Result<(), FlagError> {
        let key = key.as_str();
        match said {
            Some(h) => self.conn.execute(
                "INSERT OR REPLACE INTO holds(conversation, entry, kind, since, lifts, waiting)
                 SELECT id, at, ?2, ?3, ?4, ?5 FROM conversations WHERE id = ?1",
                params![key, h.kind, i(h.since), h.lifts, i(h.waiting)],
            )?,
            None => (self.conn).execute("DELETE FROM holds WHERE conversation = ?1", [key])?,
        };
        Ok(())
    }

    /// What was said of each conversation of the new engine that is held.
    pub fn holds(&self) -> Result<Vec<HoldRow>, FlagError> {
        let mut rows = self.conn.prepare(
            "SELECT h.conversation, c.name, h.kind, h.since, h.lifts, h.waiting, h.entry = c.at
             FROM holds h JOIN conversations c ON c.id = h.conversation ORDER BY h.conversation",
        )?;
        let rows = rows.query_map([], |r| {
            Ok(HoldRow {
                conversation: ConversationKey::new(r.get::<_, String>(0)?),
                name: r.get(1)?,
                said: HoldSaid {
                    kind: r.get(2)?,
                    since: u(r.get(3)?),
                    lifts: r.get(4)?,
                    waiting: u(r.get(5)?),
                },
                current: r.get(6)?,
            })
        })?;
        let mut all = Vec::new();
        for row in rows {
            let row = row?;
            if self.owner(&row.conversation)?.engine == Some(Engine::New) {
                all.push(row);
            }
        }
        if !all.is_empty() {
            let locks = crate::pauses::locked();
            for row in &mut all {
                row.current &= self.holder(&row.conversation, &locks).is_some();
            }
        }
        Ok(all)
    }
}
