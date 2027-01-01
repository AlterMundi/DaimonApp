//! What a module of this being tells its person, with no model in between
//! (#1787): an alert in words, which the entry of the conversation says as any
//! notice of its core.
//!
//! It is an item of the journal, of the family of `alert` and different in its
//! `kind` alone: `alert` asks the daimon to act and begins a turn, `notice` is
//! shown to the person and begins none.
//!
//! Each one is told in one way, and which way is one fact of this store. It is
//! written, and then once, in one transaction, it is either **taken** by the entry
//! ([`FlagStore::claim_conversation`], before it tells it) or **withdrawn** by who
//! wrote it ([`FlagStore::withdraw_notice`]), and whoever comes second finds it
//! done. One that was withdrawn left the journal, so no entry tells it, of this
//! release or of an earlier one, and the same DEDUP given again is nothing. Only
//! after that may who wrote it tell it in another way: the alert may be that this
//! entry is down.
//!
//! One that was taken cannot be withdrawn, also where the entry ended before it
//! was told: it tells it when it comes back.
//!
//! An earlier release does not know what this is, and would begin a turn with it.
//! One that is written while such a release serves, or waits when one is opened,
//! is kept where that one does not look ([`crate::aside`]). It is written all the
//! same: who wrote it may take it back, and if nobody does, the next entry that
//! knows it tells it.

use std::path::Path;

use rusqlite::{OptionalExtension as _, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::store::{FlagStore, i, journal_in};
use crate::{ConversationKey, EntryPoint, FlagError, IngressKind, aside, heard};

/// What the item says that it is.
pub const KIND: &str = "notice";

/// Why it left the journal, where it is kept a while (`told`).
const WITHDRAWN: &str = "withdrawn";

/// The longest one, in characters.
const TEXT: usize = 4_000;

/// Where a notice is, as this store knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stands {
    /// This store has none under that DEDUP, or has it no more.
    None,
    /// Written, and nobody took it.
    Written,
    /// The entry took it: it tells it, and knows how it went.
    Taken,
    /// Who wrote it took it back: no entry tells it.
    Withdrawn,
}

impl FlagStore {
    /// Writes one, once for its DEDUP. Where it stands then.
    ///
    /// # Errors
    /// It says nothing or too much, another one has its DEDUP, or the store.
    pub fn journal_notice(
        &mut self,
        key: &ConversationKey,
        dedup: &str,
        text: &str,
        now: u64,
    ) -> Result<Stands, String> {
        if dedup.trim().is_empty() || text.trim().is_empty() || text.chars().count() > TEXT {
            return Err(format!(
                "it has a DEDUP, and a TEXT of 1 to {TEXT} characters"
            ));
        }
        let said = json!({"module": "alerts", "kind": KIND, "dedup": dedup, "text": text});
        let wrong = |e: FlagError| e.to_string();
        let tx = self.tx().map_err(wrong)?;
        let (by, kind) = (EntryPoint::Alert, IngressKind::Return);
        let mut is = there(&tx, key, dedup).map_err(wrong)?;
        if is.1.is_none() {
            journal_in(&tx, key, by, kind, dedup, &said, now).map_err(wrong)?;
            if !aside::knows(&tx, key, KIND).map_err(wrong)? {
                aside::apart(&tx, key, dedup).map_err(wrong)?;
            }
            is = there(&tx, key, dedup).map_err(wrong)?;
        }
        let (stands, there) = is;
        if there.is_some_and(|there| there != said) {
            return Err("another one has that DEDUP".into());
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(stands)
    }

    /// Where it stands.
    pub fn notice_stands(&self, key: &ConversationKey, dedup: &str) -> Result<Stands, FlagError> {
        // One reading: which store it is, and what it has.
        let tx = self.conn.unchecked_transaction()?;
        self.is_that()?;
        Ok(there(&tx, key, dedup)?.0)
    }

    /// Takes it back, if nobody took it. Where it stands then: only when that is
    /// [`Stands::Withdrawn`] may it be told in another way.
    pub fn withdraw_notice(
        &mut self,
        key: &ConversationKey,
        dedup: &str,
        now: u64,
    ) -> Result<Stands, FlagError> {
        let tx = self.tx()?;
        let (mut stands, _) = there(&tx, key, dedup)?;
        if stands == Stands::Written {
            // It is in one of them.
            for table in ["journal", "journal_aside"] {
                let those = format!("FROM {table} WHERE conversation = ?1 AND dedup = ?2");
                tx.execute(
                    &format!("INSERT INTO told SELECT seq, conversation, entry, kind, dedup, payload, at, ?3, ?4 {those}"),
                    params![key.as_str(), dedup, WITHDRAWN, i(now)],
                )?;
                tx.execute(&format!("DELETE {those}"), params![key.as_str(), dedup])?;
            }
            stands = Stands::Withdrawn;
        }
        tx.commit()?;
        Ok(stands)
    }
}

/// Where the notice of a DEDUP stands, and the item that has that DEDUP, which
/// may be of another kind.
fn there(
    conn: &rusqlite::Connection,
    key: &ConversationKey,
    dedup: &str,
) -> Result<(Stands, Option<Value>), FlagError> {
    let sql = "SELECT payload, CASE WHEN taken_by IS NULL THEN 0 ELSE 1 END FROM journal
          WHERE conversation = ?1 AND dedup = ?2
        UNION ALL SELECT payload, CASE WHEN taken_by IS NULL THEN 0 ELSE 1 END FROM journal_aside
          WHERE conversation = ?1 AND dedup = ?2
        UNION ALL SELECT payload, 2 FROM told WHERE conversation = ?1 AND dedup = ?2";
    let found = conn.query_row(sql, params![key.as_str(), dedup], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    });
    let Some((said, at)) = found.optional()? else {
        return Ok((Stands::None, None));
    };
    let said: Value = serde_json::from_str(&said)?;
    let stands = match at {
        _ if said["kind"] != KIND => Stands::None,
        0 => Stands::Written,
        1 => Stands::Taken,
        _ => Stands::Withdrawn,
    };
    Ok((stands, Some(said)))
}

/// How one that the entry took went, as the entry at this door says it:
/// `pending`, `delivered`, `dropped`, `in_doubt`, or `taken` where it did not
/// queue it yet.
///
/// # Errors
/// No entry answers there, or it refuses.
pub fn went(door: &Path, key: &ConversationKey, dedup: &str) -> Result<Value, String> {
    let asked = json!({"notice": {"of": key, "dedup": dedup}});
    heard::ask(door, key, &asked, 0)
}
