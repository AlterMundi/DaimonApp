//! What the person gives through a door for their apps, once whatever it is given
//! again (#1787).
//!
//! An app names each thing with an identity of its own, and sends it again under
//! it when it does not know whether it arrived. The journal knows an identity
//! within one conversation only, and forgets what was applied long ago. Here each
//! one is written with what it was, in the same transaction as its item: under it
//! nothing else is taken, in that conversation or in another.

use rusqlite::{OptionalExtension as _, params};
use serde_json::Value;

use crate::store::{FlagStore, i, journal_in};
use crate::{Admission, ConversationKey, EntryPoint, FlagError, IngressKind, JournalEntry};

/// The table, created with the store.
pub(crate) const GIVEN: &str = "CREATE TABLE IF NOT EXISTS given(
    dedup TEXT PRIMARY KEY, conversation TEXT NOT NULL, content TEXT NOT NULL,
    at INTEGER NOT NULL);
  CREATE INDEX IF NOT EXISTS given_at ON given(at)";

/// How long an identity is known, in milliseconds: an app that did not hear the
/// answer asks again within days.
const KNOWN: u64 = 90 * 24 * 3600 * 1000;

/// One thing that is given.
#[derive(Debug, Clone, Copy)]
pub struct Giving<'a> {
    /// The conversation that it is for.
    pub key: &'a ConversationKey,
    /// Its identity, whoever it is for.
    pub dedup: &'a str,
    /// What makes the same identity the same thing: a digest of all of it.
    pub content: &'a str,
    /// The item of the journal.
    pub item: &'a Value,
    /// Why it is not taken now. One that is there already is, all the same.
    pub refused: Option<&'static str>,
}

/// What became of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Given {
    /// It is in the journal now.
    Taken,
    /// It was there.
    Again,
    /// Another thing has its identity, here or in another conversation.
    Other,
    /// Something has its identity that does not say whether it is this.
    Unsure,
    /// It is not there, and it is not taken.
    Refused(&'static str),
}

impl FlagStore {
    /// Writes it in the journal of its conversation, for whoever serves it, if its
    /// identity is new.
    ///
    /// `same`: whether an item that came by another way, which says no content, is
    /// this one; `None` where it cannot be told.
    pub fn give(
        &mut self,
        it: Giving<'_>,
        now: u64,
        same: impl FnOnce(&JournalEntry) -> Option<bool>,
    ) -> Result<Given, FlagError> {
        let tx = self.tx()?;
        let known: Option<String> = tx
            .query_row(
                "SELECT content FROM given WHERE dedup = ?1",
                [it.dedup],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(content) = known {
            return Ok(if content == it.content {
                Given::Again
            } else {
                Given::Other
            });
        }
        if let Some(there) = crate::store::with_identity(&tx, it.dedup)?.pop() {
            return Ok(match same(&there) {
                Some(true) => Given::Again,
                Some(false) => Given::Other,
                None => Given::Unsure,
            });
        }
        if let Some(why) = it.refused {
            return Ok(Given::Refused(why));
        }
        let (by, kind) = (EntryPoint::Web, IngressKind::Human);
        let taken = journal_in(&tx, it.key, by, kind, it.dedup, it.item, now)?;
        // Not written, so not admitted either: this call ends with nothing done.
        let Admission::Journaled { .. } = taken else {
            return Ok(Given::Refused("nobody takes what is for it"));
        };
        tx.execute(
            "INSERT INTO given(dedup, conversation, content, at) VALUES(?1, ?2, ?3, ?4)",
            params![it.dedup, it.key.as_str(), it.content, i(now)],
        )?;
        tx.execute(
            "DELETE FROM given WHERE at < ?1",
            [i(now.saturating_sub(KNOWN))],
        )?;
        tx.commit()?;
        Ok(Given::Taken)
    }
}
