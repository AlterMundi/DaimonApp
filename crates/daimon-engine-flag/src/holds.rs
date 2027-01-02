//! What holds a conversation of this host (a Stop, the loop brake, its failed
//! turns), as its own entry says (#1998): the others ask it and do not see its
//! core. One row for each that is held, written when that changes and removed
//! when it ends. Facts alone: never what anybody wrote.
//!
//! A row counts only while the process that wrote it has its conversation's
//! writer lock. Others take that lock too: an entry that starts and wrote
//! nothing yet, one of an earlier release, which writes no row and removes none,
//! and what is done with the entry down. What is left of any other process, or
//! one that cannot be told apart, is not known to hold, nor not to.

use rusqlite::params;

use crate::store::{i, u};
use crate::{ConversationKey, Engine, FlagError, FlagStore};

/// The table, created with the store.
pub(crate) const HOLDS: &str = "CREATE TABLE IF NOT EXISTS holds(
    conversation TEXT PRIMARY KEY, pid INTEGER NOT NULL, started TEXT NOT NULL,
    kind TEXT NOT NULL, since INTEGER NOT NULL, lifts TEXT NOT NULL,
    person INTEGER NOT NULL, waiting INTEGER NOT NULL)";

/// When a process started, in the kernel's own count, which tells it from
/// another that has its number later. `None` where it cannot be read.
fn started(pid: u32) -> Option<String> {
    let line = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let line = String::from_utf8_lossy(&line);
    Some(line.rsplit_once(')')?.1.split_whitespace().nth(19)?.into())
}

/// What an entry says that holds its conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldSaid {
    /// What does, by its name in the core.
    pub kind: String,
    /// Since when.
    pub since: u64,
    /// What lifts it, in words.
    pub lifts: String,
    /// Whether only a person lifts it.
    pub person: bool,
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
    /// Whether the process that said it serves the conversation now.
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
        let pid = std::process::id();
        match said {
            Some(h) => self.conn.execute(
                "INSERT OR REPLACE INTO holds(conversation, pid, started, kind, since, lifts, person, waiting)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    key,
                    pid,
                    started(pid).unwrap_or_default(),
                    h.kind,
                    i(h.since),
                    h.lifts,
                    h.person,
                    i(h.waiting)
                ],
            )?,
            None => (self.conn).execute("DELETE FROM holds WHERE conversation = ?1", [key])?,
        };
        Ok(())
    }

    /// What was said of each conversation of the new engine that is held.
    pub fn holds(&self) -> Result<Vec<HoldRow>, FlagError> {
        let mut rows = self.conn.prepare(
            "SELECT h.conversation, c.name, h.kind, h.since, h.lifts, h.person, h.waiting, h.pid, h.started
             FROM holds h JOIN conversations c ON c.id = h.conversation ORDER BY h.conversation",
        )?;
        let rows = rows.query_map([], |r| {
            let wrote: (u32, String) = (r.get(7)?, r.get(8)?);
            let row = HoldRow {
                conversation: ConversationKey::new(r.get::<_, String>(0)?),
                name: r.get(1)?,
                said: HoldSaid {
                    kind: r.get(2)?,
                    since: u(r.get(3)?),
                    lifts: r.get(4)?,
                    person: r.get(5)?,
                    waiting: u(r.get(6)?),
                },
                current: false,
            };
            Ok((row, wrote))
        })?;
        let mut all = Vec::new();
        for row in rows {
            let row = row?;
            if self.owner(&row.0.conversation)?.engine == Some(Engine::New) {
                all.push(row);
            }
        }
        if !all.is_empty() {
            let locks = crate::pauses::locked()?;
            for (row, (pid, start)) in &mut all {
                row.current = self.holder(&row.conversation, &locks)? == Some(*pid)
                    && started(*pid).as_ref() == Some(start);
            }
        }
        Ok(all.into_iter().map(|(row, _)| row).collect())
    }
}
