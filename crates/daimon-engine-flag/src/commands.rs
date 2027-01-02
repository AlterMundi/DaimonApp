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
//! - one that nobody applies any more (an earlier entry serves the
//!   conversation, it changed owner since, even if it came back, or
//!   [`COMMAND_WAIT_MS`] passed) is closed for every entry and answered by
//!   the Gateway in the app: never applied late, never confirmed in silence.
//!
//! An entry reserves a command with the items it takes, and starts it
//! ([`FlagStore::start_command`]) only when its turn to be applied comes:
//! reserved behind an item that waits (a voice of a stopped conversation) it
//! still expires, and nothing of it was done.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

use crate::journal::JournalEntry;
use crate::store::{ENTRY_COLUMNS, FlagStore, entries, expire_in, handover_of, i, owner_in, u};
use crate::{ConversationKey, Engine, FlagError};

pub(crate) const COMMANDS: &str = "CREATE TABLE IF NOT EXISTS commands(seq INTEGER PRIMARY KEY,
        conversation TEXT NOT NULL, entry TEXT NOT NULL, kind TEXT NOT NULL, dedup TEXT NOT NULL,
        payload TEXT NOT NULL, at INTEGER NOT NULL, revision INTEGER NOT NULL,
        taken_by TEXT, started INTEGER, applied INTEGER NOT NULL DEFAULT 0, UNIQUE(conversation, dedup));
     CREATE TABLE IF NOT EXISTS takes_commands(conversation TEXT PRIMARY KEY, at INTEGER NOT NULL);
     CREATE TABLE IF NOT EXISTS renames(conversation TEXT PRIMARY KEY, name TEXT NOT NULL);
     CREATE INDEX IF NOT EXISTS journal_dedup ON journal(dedup);
     CREATE INDEX IF NOT EXISTS commands_dedup ON commands(dedup);";

/// How long a command waits for its entry to start it, and a started one for
/// its entry to confirm it.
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
    /// An entry had started it and did not confirm it: it may have been
    /// applied.
    pub uncertain: bool,
}

/// The conversation has the owner the command was given to: a change of owner
/// counts one revision, an aborted handover none.
const SAME_OWNER: &str = "commands.revision = COALESCE((SELECT revision FROM owners o
    WHERE o.conversation = commands.conversation), 0)";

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
               AND taken_by {whose} AND {SAME_OWNER} ORDER BY seq"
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
            "UPDATE commands SET taken_by = '{GATEWAY}'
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

    /// The person renamed the conversation: the others find it by this name,
    /// and the app, whose names the Gateway keeps, is to show it
    /// ([`FlagStore::renames`]). Its entry stays the one that serves it.
    pub fn rename_conversation(
        &mut self,
        key: &ConversationKey,
        name: &str,
    ) -> Result<(), FlagError> {
        let tx = self.tx()?;
        tx.execute(
            "UPDATE conversations SET name = ?2 WHERE id = ?1",
            params![key.as_str(), name],
        )?;
        tx.execute(
            "INSERT INTO renames(conversation, name) VALUES(?1, ?2)
             ON CONFLICT(conversation) DO UPDATE SET name = excluded.name",
            params![key.as_str(), name],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The renames the Gateway has not taken yet: conversation and name.
    pub fn renames(&self) -> Result<Vec<(String, String)>, FlagError> {
        let mut q = self
            .conn
            .prepare("SELECT conversation, name FROM renames ORDER BY conversation")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The Gateway took this rename; a later one stays.
    pub fn rename_taken(&mut self, conversation: &str, name: &str) -> Result<(), FlagError> {
        self.conn.execute(
            "DELETE FROM renames WHERE conversation = ?1 AND name = ?2",
            params![conversation, name],
        )?;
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
        let admission = admit_command_in(&tx, key, dedup, payload, now)?;
        tx.commit()?;
        Ok(admission)
    }

    /// The item already admitted under `dedup`, in whatever conversation,
    /// journal and commands alike, or closed there: a submission sent again keeps the
    /// conversation it went to first.
    pub fn admitted(&self, dedup: &str) -> Result<Option<JournalEntry>, FlagError> {
        for table in ["journal", "told", "commands"] {
            let of = (table == "journal").then(|| format!("AND NOT {}", crate::heard::ROW));
            let of = of.unwrap_or_default();
            let found = entries(
                &self.conn,
                &format!(
                    "SELECT {ENTRY_COLUMNS} FROM {table} WHERE dedup = ?1 {of} ORDER BY seq LIMIT 1"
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
            &format!("COALESCE(started, at) < ?1 OR NOT {TAKES} OR NOT ({SAME_OWNER})"),
            &i(now.saturating_sub(COMMAND_WAIT_MS)),
        )?;
        // One started whose real answer was already handed over has it.
        tx.execute(
            &format!(
                "UPDATE commands SET applied = 1 WHERE applied = 0 AND taken_by = '{GATEWAY}'
                   AND started IS NOT NULL AND EXISTS(SELECT 1 FROM gateway_answers g
                     WHERE g.conversation = commands.conversation
                       AND g.message = json_extract(commands.payload, '$.client_id'))"
            ),
            [],
        )?;
        let mut closed = Vec::new();
        for uncertain in [false, true] {
            let found = entries(
                &tx,
                &format!(
                    "SELECT {ENTRY_COLUMNS} FROM commands WHERE applied = 0
                       AND taken_by = '{GATEWAY}' AND (started IS NOT NULL) = ?1 ORDER BY seq"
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

    /// The conversation's entry is about to apply a command it reserved.
    /// `applied`: it already did (its own record), and only confirms it.
    /// False: it is closed, or closes here because it is too late or not for
    /// this owner any more; the entry leaves it to the Gateway. A command that
    /// is not in the queue is not reserved.
    pub fn start_command(&mut self, seq: u64, applied: bool, now: u64) -> Result<bool, FlagError> {
        let tx = self.tx()?;
        let late = i(now.saturating_sub(COMMAND_WAIT_MS));
        let state: Option<(bool, bool)> = tx
            .query_row(
                &format!(
                    "SELECT applied = 0 AND taken_by = 'new', at >= ?2 AND {TAKES} AND {SAME_OWNER}
                     FROM commands WHERE seq = ?1"
                ),
                params![i(seq), late],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let go = state.is_some_and(|(reserved, current)| reserved && (applied || current));
        if go {
            tx.execute(
                "UPDATE commands SET started = COALESCE(started, ?2) WHERE seq = ?1",
                params![i(seq), i(now)],
            )?;
        } else {
            // Its entry knows it was not applied: started once or not.
            tx.execute(
                &format!(
                    "UPDATE commands SET started = NULL, taken_by = '{GATEWAY}'
                     WHERE seq = ?1 AND applied = 0 AND taken_by = 'new'"
                ),
                params![i(seq)],
            )?;
        }
        tx.commit()?;
        Ok(go)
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

/// [`FlagStore::admit_command`], within a write.
pub(crate) fn admit_command_in(
    tx: &Transaction<'_>,
    key: &ConversationKey,
    dedup: &str,
    payload: &Value,
    now: u64,
) -> Result<CommandAdmission, FlagError> {
    expire_in(tx, now)?;
    let known: Option<i64> = tx
        .query_row(
            "SELECT seq FROM commands WHERE conversation = ?1 AND dedup = ?2",
            params![key.as_str(), dedup],
            |r| r.get(0),
        )
        .optional()?;
    Ok(if let Some(seq) = known {
        CommandAdmission::Queued { seq: u(seq) }
    } else if handover_of(tx, key)?.is_some() {
        CommandAdmission::Moving
    } else if owner_in(tx, key)?.engine != Some(Engine::New) {
        CommandAdmission::OldEngine
    } else if !takes_in(tx, key)? {
        CommandAdmission::NotTaken
    } else {
        // A position of the journal, taken and left empty there.
        let place = format!("command:{dedup}");
        crate::heard::cede(tx, key, &place)?;
        tx.execute(
            "INSERT INTO journal(conversation, entry, kind, dedup, payload, at)
             VALUES(?1, 'web', 'control', ?2, 'null', ?3)",
            params![key.as_str(), place, i(now)],
        )?;
        let seq = tx.last_insert_rowid();
        tx.execute("DELETE FROM journal WHERE seq = ?1", [seq])?;
        tx.execute(
            "INSERT INTO commands(seq, conversation, entry, kind, dedup, payload, at, revision)
             VALUES(?1, ?2, 'web', 'control', ?3, ?4, ?5, ?6)",
            params![
                seq,
                key.as_str(),
                dedup,
                payload.to_string(),
                i(now),
                i(owner_in(tx, key)?.revision)
            ],
        )?;
        CommandAdmission::Queued { seq: u(seq) }
    })
}

/// Whether an entry ever served a conversation, of whatever release.
pub(crate) fn served(conn: &Connection, key: &ConversationKey) -> Result<bool, FlagError> {
    let sql = "SELECT EXISTS(SELECT 1 FROM takes_commands WHERE conversation = ?1)";
    Ok(conn.query_row(sql, [key.as_str()], |r| r.get(0))?)
}

fn takes_in(conn: &Connection, key: &ConversationKey) -> Result<bool, FlagError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM takes_commands t JOIN conversations n ON n.id = t.conversation
           AND n.at = t.at WHERE t.conversation = ?1)",
        [key.as_str()],
        |r| r.get(0),
    )?)
}
