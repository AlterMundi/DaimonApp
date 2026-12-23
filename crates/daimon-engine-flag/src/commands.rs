//! Commands a person gives in the app for a conversation of the new engine
//! (`/status` with a Topic selected), beside the journal and never in it.
//!
//! An entry of an earlier release reads the journal: it would answer a
//! command it does not know on Telegram, not in the app, and confirm it. So
//! the order of installation is not what protects a command:
//!
//! - it is queued only for an entry that said, when it started, that it
//!   takes commands ([`FlagStore::register_entry`]). An earlier entry names
//!   its conversation too, which ends what a later one said;
//! - it waits here, in the journal's order (its position is one of the
//!   journal's), where an earlier entry does not look;
//! - one that nobody takes any more (an earlier entry serves the
//!   conversation, the old engine has it back, or [`COMMAND_WAIT_MS`]
//!   passed) is closed for every entry and answered by the Gateway in the
//!   app: never applied late, never confirmed in silence.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

use crate::journal::JournalEntry;
use crate::store::{ENTRY_COLUMNS, FlagStore, entries, expire_in, handover_of, i, owner_in, u};
use crate::{ConversationKey, Engine, FlagError};

pub(crate) const COMMANDS: &str = "CREATE TABLE IF NOT EXISTS commands(seq INTEGER PRIMARY KEY,
        conversation TEXT NOT NULL, entry TEXT NOT NULL, kind TEXT NOT NULL, dedup TEXT NOT NULL,
        payload TEXT NOT NULL, at INTEGER NOT NULL, taken_by TEXT, applied INTEGER NOT NULL DEFAULT 0,
        uncertain INTEGER NOT NULL DEFAULT 0, UNIQUE(conversation, dedup));
     CREATE TABLE IF NOT EXISTS takes_commands(conversation TEXT PRIMARY KEY, at INTEGER NOT NULL);
     CREATE INDEX IF NOT EXISTS journal_dedup ON journal(dedup);
     CREATE INDEX IF NOT EXISTS commands_dedup ON commands(dedup);";

/// How long a command waits for its entry to take it.
pub const COMMAND_WAIT_MS: u64 = 5 * 60 * 1000;

/// Who closed a command nobody took: the Gateway, which answers it.
const GATEWAY: &str = "gateway";

/// The entry that serves the conversation now said it takes commands.
const TAKES: &str =
    "EXISTS(SELECT 1 FROM takes_commands t JOIN conversations n ON n.id = t.conversation
    AND n.at = t.at WHERE t.conversation = commands.conversation)";

/// What became of a command given for a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAdmission {
    /// It waits for the conversation's entry, at this position.
    Queued {
        /// Its position.
        seq: u64,
    },
    /// Nothing was queued: the entry that serves the conversation did not
    /// say it takes commands.
    NotTaken,
    /// Nothing was queued: the conversation is moving between engines.
    Moving,
    /// Nothing was queued: the old engine has the conversation.
    OldEngine,
}

/// A command closed without an entry to answer it.
#[derive(Debug, Clone, PartialEq)]
pub struct ClosedCommand {
    /// The command.
    pub command: JournalEntry,
    /// An entry had taken it and did not confirm it: it may have been
    /// applied.
    pub uncertain: bool,
}

/// Commands of the conversation waiting for the new engine (`taken`: those
/// its entry took and did not confirm).
pub(crate) fn waiting_in(
    conn: &Connection,
    key: &ConversationKey,
    engine: Engine,
    taken: bool,
) -> Result<Vec<JournalEntry>, FlagError> {
    if engine != Engine::New {
        return Ok(Vec::new());
    }
    let whose = if taken { "= 'new'" } else { "IS NULL" };
    entries(
        conn,
        &format!(
            "SELECT {ENTRY_COLUMNS} FROM commands WHERE conversation = ?1 AND applied = 0
               AND taken_by {whose} ORDER BY seq"
        ),
        &[&key.as_str()],
    )
}

/// The conversation's entry takes the command.
pub(crate) fn take_in(tx: &Transaction<'_>, seq: u64) -> Result<(), FlagError> {
    tx.execute(
        "UPDATE commands SET taken_by = 'new' WHERE seq = ?1",
        params![i(seq)],
    )?;
    Ok(())
}

/// Closes, for every entry, the commands `which` names.
fn close_in(tx: &Transaction<'_>, which: &str, arg: &dyn rusqlite::ToSql) -> Result<(), FlagError> {
    tx.execute(
        &format!(
            "UPDATE commands SET uncertain = (taken_by IS NOT NULL), taken_by = '{GATEWAY}'
             WHERE applied = 0 AND (taken_by IS NULL OR taken_by = 'new') AND ({which})"
        ),
        [arg],
    )?;
    Ok(())
}

impl FlagStore {
    /// An entry that takes commands names the conversation it serves, once
    /// at start ([`FlagStore::register_conversation`]). What waited while an
    /// earlier entry, which takes none, served it is closed.
    pub fn register_entry(
        &mut self,
        key: &ConversationKey,
        name: &str,
        now: u64,
    ) -> Result<(), FlagError> {
        let tx = self.tx()?;
        close_in(
            &tx,
            &format!("conversation = ?1 AND NOT {TAKES}"),
            &key.as_str(),
        )?;
        // Never the instant an earlier entry named: what it says of itself
        // is told apart by it.
        let last: Option<i64> = tx
            .query_row(
                "SELECT at FROM conversations WHERE id = ?1",
                [key.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        let at = last.map_or(now, |last| now.max(u(last) + 1));
        tx.execute(
            "INSERT INTO conversations(id, name, at) VALUES(?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, at = excluded.at",
            params![key.as_str(), name, i(at)],
        )?;
        tx.execute(
            "INSERT INTO takes_commands(conversation, at) VALUES(?1, ?2)
             ON CONFLICT(conversation) DO UPDATE SET at = excluded.at",
            params![key.as_str(), i(at)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A command of the app for a conversation of the new engine: queued for
    /// its entry when it takes commands, once per `dedup`. Otherwise nothing
    /// is recorded and the caller answers it where it was given.
    pub fn admit_command(
        &mut self,
        key: &ConversationKey,
        dedup: &str,
        payload: &Value,
        now: u64,
    ) -> Result<CommandAdmission, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        let known: Option<i64> = tx
            .query_row(
                "SELECT seq FROM commands WHERE conversation = ?1 AND dedup = ?2",
                params![key.as_str(), dedup],
                |r| r.get(0),
            )
            .optional()?;
        let admission = if let Some(seq) = known {
            CommandAdmission::Queued { seq: u(seq) }
        } else if handover_of(&tx, key)?.is_some() {
            CommandAdmission::Moving
        } else if owner_in(&tx, key)?.engine != Engine::New {
            CommandAdmission::OldEngine
        } else if !takes_in(&tx, key)? {
            CommandAdmission::NotTaken
        } else {
            // A position of the journal, taken and left empty there.
            tx.execute(
                "INSERT INTO journal(conversation, entry, kind, dedup, payload, at)
                 VALUES(?1, 'web', 'control', ?2, 'null', ?3)",
                params![key.as_str(), format!("command:{dedup}"), i(now)],
            )?;
            let seq = tx.last_insert_rowid();
            tx.execute("DELETE FROM journal WHERE seq = ?1", [seq])?;
            tx.execute(
                "INSERT INTO commands(seq, conversation, entry, kind, dedup, payload, at)
                 VALUES(?1, ?2, 'web', 'control', ?3, ?4, ?5)",
                params![seq, key.as_str(), dedup, payload.to_string(), i(now)],
            )?;
            CommandAdmission::Queued { seq: u(seq) }
        };
        tx.commit()?;
        Ok(admission)
    }

    /// The item already admitted under `dedup`, in whatever conversation,
    /// journal and commands alike: a submission sent again keeps the
    /// conversation it went to first.
    pub fn admitted(&self, dedup: &str) -> Result<Option<JournalEntry>, FlagError> {
        for table in ["journal", "commands"] {
            let found = entries(
                &self.conn,
                &format!(
                    "SELECT {ENTRY_COLUMNS} FROM {table} WHERE dedup = ?1 ORDER BY seq LIMIT 1"
                ),
                &[&dedup],
            )?;
            if let Some(found) = found.into_iter().next() {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// The commands the Gateway owes an answer for: those no entry takes any
    /// more, closed here in the same transaction (an entry that takes one at
    /// the same time has it, or finds it closed), each until
    /// [`FlagStore::command_answered`].
    pub fn closed_commands(&mut self, now: u64) -> Result<Vec<ClosedCommand>, FlagError> {
        let tx = self.tx()?;
        expire_in(&tx, now)?;
        close_in(
            &tx,
            &format!(
                "(taken_by IS NULL AND at < ?1)
                 OR (NOT EXISTS(SELECT 1 FROM handovers h WHERE h.conversation = commands.conversation)
                     AND (NOT {TAKES} OR COALESCE((SELECT engine FROM owners o
                          WHERE o.conversation = commands.conversation), 'old') = 'old'))"
            ),
            &i(now.saturating_sub(COMMAND_WAIT_MS)),
        )?;
        let mut closed = Vec::new();
        for uncertain in [false, true] {
            let found = entries(
                &tx,
                &format!(
                    "SELECT {ENTRY_COLUMNS} FROM commands WHERE applied = 0
                       AND taken_by = '{GATEWAY}' AND uncertain = ?1 ORDER BY seq"
                ),
                &[&uncertain],
            )?;
            closed.extend(
                found
                    .into_iter()
                    .map(|command| ClosedCommand { command, uncertain }),
            );
        }
        tx.commit()?;
        Ok(closed)
    }

    /// The Gateway answered a closed command in the app.
    pub fn command_answered(&mut self, seq: u64) -> Result<(), FlagError> {
        self.conn.execute(
            &format!("UPDATE commands SET applied = 1 WHERE seq = ?1 AND taken_by = '{GATEWAY}'"),
            params![i(seq)],
        )?;
        Ok(())
    }

    /// Every command given for a conversation (observation).
    pub fn commands(&self, key: &ConversationKey) -> Result<Vec<JournalEntry>, FlagError> {
        entries(
            &self.conn,
            &format!("SELECT {ENTRY_COLUMNS} FROM commands WHERE conversation = ?1 ORDER BY seq"),
            &[&key.as_str()],
        )
    }
}

fn takes_in(conn: &Connection, key: &ConversationKey) -> Result<bool, FlagError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM takes_commands t JOIN conversations n ON n.id = t.conversation
           AND n.at = t.at WHERE t.conversation = ?1)",
        [key.as_str()],
        |r| r.get(0),
    )?)
}
