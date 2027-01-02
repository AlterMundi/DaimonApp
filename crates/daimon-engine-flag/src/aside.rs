//! What is given to a conversation and an earlier release would take as something
//! else, or a second time ([`SINCE`]). Two rules keep it from one:
//!
//! - whoever opens an earlier release, with the entry of this one down, sets
//!   aside what waits of it in the journal ([`FlagStore::set_aside`]), in a table
//!   that the earlier one does not read, and it is put back as it was before this
//!   release serves again ([`FlagStore::put_back`]);
//! - in the same writes the store says what the release that serves reads, and a
//!   producer that asks ([`knows`]) in its own write gives nothing to one that does
//!   not know it: the programs may be newer than the entry. What was heard is
//!   refused ([`reads`]), and a notice, or what the person wrote by a door of their
//!   apps, is written where that one does not look ([`apart`]): who wrote a notice
//!   may take it back, and the words of a person are not lost nor answered twice.
//!
//! A conversation that sleeps has what waits here as what waits in its journal
//! ([`FlagStore::waiting`]): the release that opens it puts it back.

use rusqlite::{Connection, params};
use serde_json::json;

use crate::store::{FlagStore, u};
use crate::{ConversationKey, Engine, FlagError};

/// The first release that knows what a microphone heard, by the number that an
/// entry says of itself (`STATE`, `crates/daimon-entry/src/rollback.rs`).
pub const READS_HEARD: u32 = 6;

/// The first release that tells the person what a module says ([`crate::notice`]),
/// by the same number. An earlier one begins a turn with it.
pub const READS_NOTICE: u32 = 7;

/// The first release that knows what the person wrote by a door of their apps, by
/// the same number. An earlier one gives it another name in its core (`web:`, not
/// [`crate::identity`]): one that it was given already, and nobody confirmed, it
/// would give again.
const READS_DOOR: u32 = READS_NOTICE;

/// What the person wrote by a door, or said aloud: where it says which door
/// ([`crate::was_read`]). An order is not one: what became of it is known under its
/// place in the journal, the same in every release, and a Stop that waits is none.
pub(crate) const DOOR: &str = "door";
const OF_DOOR: &str =
    "entry = 'web' AND kind = 'human' AND json_type(payload, '$.' || ?2) = 'object'";
const OF_MODULE: &str = "entry = 'alert' AND json_extract(payload, '$.kind') = ?2";

/// Each kind of item that came after the first release, the first number whose
/// release knows it, and which ones they are (`?2`: the kind).
const SINCE: [(&str, u32, &str); 3] = [
    (crate::heard::MODULE, READS_HEARD, OF_MODULE),
    (crate::notice::KIND, READS_NOTICE, OF_MODULE),
    (DOOR, READS_DOOR, OF_DOOR),
];

/// The journal's own columns.
pub(crate) const ASIDE: &str = "CREATE TABLE IF NOT EXISTS journal_aside(seq INTEGER PRIMARY KEY,
    conversation TEXT NOT NULL, entry TEXT NOT NULL, kind TEXT NOT NULL, dedup TEXT NOT NULL,
    payload TEXT NOT NULL, at INTEGER NOT NULL, taken_by TEXT, applied INTEGER NOT NULL DEFAULT 0);";
const COLUMNS: &str = "seq, conversation, entry, kind, dedup, payload, at, taken_by, applied";

fn of(key: &ConversationKey) -> String {
    format!("reads:{key}")
}

fn says(conn: &Connection, key: &ConversationKey, number: u32) -> Result<(), FlagError> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES(?1, ?2)",
        params![of(key), json!(number).to_string()],
    )?;
    Ok(())
}

/// Whether the release that serves a conversation knows a kind of [`SINCE`]. It
/// does not where no entry ever said so.
pub(crate) fn knows(
    conn: &Connection,
    key: &ConversationKey,
    kind: &str,
) -> Result<bool, FlagError> {
    let number = crate::store::kept_in(conn, &of(key))?.and_then(|n| n.as_u64());
    let since = SINCE.iter().find(|(k, ..)| *k == kind).map_or(0, |k| k.1);
    let old = crate::store::owner_in(conn, key)?.engine == Some(Engine::Old);
    Ok(!old && number.is_some_and(|n| n >= u64::from(since)))
}

/// That it knows it ([`knows`]).
///
/// # Errors
/// It does not, or the store's.
pub(crate) fn reads(
    conn: &Connection,
    key: &ConversationKey,
    kind: &'static str,
) -> Result<(), FlagError> {
    if knows(conn, key, kind)? {
        return Ok(());
    }
    Err(FlagError::NotRead(key.clone(), kind))
}

/// Moves the item of this DEDUP out of the journal, to where an earlier release
/// does not look.
pub(crate) fn apart(
    conn: &Connection,
    key: &ConversationKey,
    dedup: &str,
) -> Result<(), FlagError> {
    moves(
        conn,
        "conversation = ?1 AND dedup = ?2",
        [key.as_str(), dedup],
    )?;
    Ok(())
}

fn moves(conn: &Connection, those: &str, of: [&str; 2]) -> Result<usize, FlagError> {
    conn.execute(
        &format!(
            "INSERT INTO journal_aside({COLUMNS}) SELECT {COLUMNS} FROM journal WHERE {those}"
        ),
        of,
    )?;
    Ok(conn.execute(&format!("DELETE FROM journal WHERE {those}"), of)?)
}

impl FlagStore {
    /// How many messages of the person wait for a release that says more than
    /// `number` of itself: those that are set aside, and those that would be.
    ///
    /// # Errors
    /// The store's.
    pub fn for_later(&self, key: &ConversationKey, number: u32) -> Result<u64, FlagError> {
        if number >= READS_DOOR {
            return Ok(0);
        }
        let waits = format!("conversation = ?1 AND applied = 0 AND {OF_DOOR}");
        let sql = format!(
            "SELECT (SELECT COUNT(*) FROM journal WHERE {waits}) + (SELECT COUNT(*) FROM journal_aside WHERE {waits})"
        );
        let n = |r: &rusqlite::Row<'_>| r.get(0);
        Ok(u(self.conn.query_row(&sql, [key.as_str(), DOOR], n)?))
    }

    /// A release that says `number` of itself is to serve this conversation, and
    /// no entry does now: what waits there that it does not know is set aside.
    /// Returns how many.
    ///
    /// # Errors
    /// The store's: nothing is changed then.
    pub fn set_aside(&mut self, key: &ConversationKey, number: u32) -> Result<u64, FlagError> {
        let tx = self.tx()?;
        let mut n = 0;
        for (kind, _, those) in SINCE.iter().filter(|(_, since, _)| number < *since) {
            let waits = format!("conversation = ?1 AND applied = 0 AND {those}");
            n += moves(&tx, &waits, [key.as_str(), kind])?;
        }
        says(&tx, key, number)?;
        tx.commit()?;
        Ok(n as u64)
    }

    /// A release that says `number` of itself is about to serve this
    /// conversation, and no other entry does: what was set aside and it knows is
    /// in the journal again, as it was. What the earlier one took since leaves no
    /// place behind: its engine has it as taken and not applied, which it
    /// applies. Returns how many are back.
    ///
    /// # Errors
    /// The store's: nothing is changed then.
    pub fn put_back(&mut self, key: &ConversationKey, number: u32) -> Result<u64, FlagError> {
        let tx = self.tx()?;
        let taken = crate::store::cursor_in(&tx, key, Engine::New)?;
        let mut n = 0;
        for (kind, _, those) in SINCE.iter().filter(|(_, since, _)| number >= *since) {
            let mut aside = tx.prepare(&format!(
                "SELECT seq FROM journal_aside WHERE conversation = ?1 AND {those}"
            ))?;
            let seqs = aside.query_map(params![key.as_str(), kind], |r| r.get::<_, i64>(0))?;
            for seq in seqs.collect::<Result<Vec<_>, _>>()? {
                // Another under its id stays the one that there is: this one is kept.
                n += tx.execute(
                    &format!("INSERT OR IGNORE INTO journal({COLUMNS}) SELECT {COLUMNS} FROM journal_aside WHERE seq = ?1"),
                    [seq],
                )?;
                if u(seq) <= taken {
                    tx.execute(
                        "UPDATE journal SET taken_by = ?1 WHERE seq = ?2",
                        params![Engine::New.as_str(), seq],
                    )?;
                }
                tx.execute(
                    "DELETE FROM journal_aside WHERE seq = ?1 AND EXISTS(SELECT 1 FROM journal WHERE seq = ?1)",
                    [seq],
                )?;
            }
        }
        says(&tx, key, number)?;
        tx.commit()?;
        Ok(n as u64)
    }
}
