//! What the person gives through a door for their apps, once whatever it is given
//! again (#1787).
//!
//! An app names each thing with an identity of its own, and sends it again under
//! it when it does not know whether it arrived. The journal knows an identity
//! within one conversation only, and forgets what was applied long ago. Here each
//! one is written with what it was, in the same transaction as its item: under it
//! nothing else is taken, in that conversation or in another.
//!
//! It is a family of its own ([`identity`]), and nothing else is looked at: an app
//! may have given the same thing by the web before, under the same id, and neither
//! way knows the other's (#2197). That it is not given twice is of the app, which
//! changes of way with nothing in doubt.
//!
//! Nor does an earlier release know it, and it would give a second time, under its
//! own name, what it was given and nobody confirmed. So nothing is taken while one
//! that may come to have it does not know it ([`crate::installed`]).

use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::commands::admit_command_in;
use crate::store::{FlagStore, i, journal_in, stop_first_in};
use crate::{
    Admission, CommandAdmission, ConversationKey, EntryPoint, FlagError, IngressKind, installed,
};

/// The table, created with the store.
pub(crate) const GIVEN: &str = "CREATE TABLE IF NOT EXISTS given(
    dedup TEXT PRIMARY KEY, conversation TEXT NOT NULL, person TEXT NOT NULL,
    content TEXT NOT NULL,
    at INTEGER NOT NULL);
  CREATE INDEX IF NOT EXISTS given_at ON given(at)";

/// How long an identity is known, in milliseconds: an app that did not hear the
/// answer asks again within days.
const KNOWN: u64 = 90 * 24 * 3600 * 1000;

/// What a door calls the thing that an app gave it under `id`, in every store
/// and as the message that its answer goes to.
#[must_use]
pub fn identity(id: &str) -> String {
    format!("door:{id}")
}

/// What a person gives: all that makes the same identity the same thing, and
/// nothing of when or from where it came again.
#[derive(Debug, Clone, Copy)]
pub struct Gave<'a> {
    /// The person.
    pub person: &'a str,
    /// The conversation that it is for.
    pub to: &'a str,
    /// The one that they chose in the app, as the app names it. It is part of what
    /// they gave, and where that went is not: said again after a conversation moved
    /// or changed its name, it is the same thing and it is where it was.
    pub chosen: Option<&'a str>,
    /// The words, for that conversation.
    pub text: &'a str,
    /// All that they wrote, where its beginning chose the conversation.
    pub typed: Option<&'a str>,
    /// The file of what they said aloud, in place of words.
    pub recording: Option<&'a Value>,
    /// The files that go with it, each with its `sha256`.
    pub files: &'a [Value],
}

impl Gave<'_> {
    /// All that they wrote.
    fn wrote(&self) -> &str {
        self.typed.unwrap_or(self.text)
    }

    /// The digest of it all.
    #[must_use]
    pub fn content(&self) -> String {
        let it = json!([
            self.chosen,
            self.person,
            self.wrote(),
            self.recording,
            self.files
        ]);
        format!("sha256:{:x}", Sha256::digest(it.to_string().as_bytes()))
    }
}

/// How it is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// For the conversation: what was written, or said.
    Words,
    /// A Stop, or what takes it back: of who serves it, and no model reads it.
    Control,
    /// Another order to who serves it, which answers it ([`FlagStore::admit_command`]).
    Command,
}

/// One thing that is given.
#[derive(Debug, Clone, Copy)]
pub struct Giving<'a> {
    /// Its identity, whoever it is for.
    pub dedup: &'a str,
    /// What it is.
    pub gave: Gave<'a>,
    /// How it is taken.
    pub way: Way,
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
    /// It is not there, and it is not taken.
    Refused(&'static str),
}

/// What is known of one that a door gave, also after the journal forgot its item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    /// The conversation that it went to.
    pub conversation: String,
    /// Who gave it.
    pub person: String,
    /// What it was ([`Gave::content`]).
    pub content: String,
}

fn known_in(conn: &Connection, dedup: &str) -> Result<Option<Known>, FlagError> {
    let sql = "SELECT conversation, person, content FROM given WHERE dedup = ?1";
    let of = |r: &rusqlite::Row<'_>| {
        Ok(Known {
            conversation: r.get(0)?,
            person: r.get(1)?,
            content: r.get(2)?,
        })
    };
    Ok(conn.query_row(sql, [dedup], of).optional()?)
}

impl FlagStore {
    /// What was given by a door under an identity.
    pub fn known(&self, dedup: &str) -> Result<Option<Known>, FlagError> {
        // A reader opens also the store of a release that has no such table.
        let sql =
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'given')";
        if self.conn.query_row(sql, [], |r| r.get::<_, bool>(0))? {
            known_in(&self.conn, dedup)
        } else {
            Ok(None)
        }
    }

    /// Writes it in the journal of its conversation, for whoever serves it, if its
    /// identity is new. This is the one way in, whichever door it is.
    ///
    /// # Errors
    /// A release that may come to have it would give it a second time, or is not
    /// known ([`FlagError::NotYet`]): nothing is written. Or the store.
    pub fn give(&mut self, it: Giving<'_>, releases: &Path, now: u64) -> Result<Given, FlagError> {
        let (key, content) = (ConversationKey::new(it.gave.to), it.gave.content());
        // Until this is written no other release comes to serve. Of one that is
        // there already it is not asked.
        let _held = match known_in(&self.conn, it.dedup)? {
            Some(_) => None,
            None => Some(installed::all_know(&installed::DOOR, self, releases)?),
        };
        let tx = self.tx()?;
        if let Some(known) = known_in(&tx, it.dedup)? {
            return Ok(if known.content == content {
                Given::Again
            } else {
                Given::Other
            });
        }
        if let Some(why) = it.refused {
            return Ok(Given::Refused(why));
        }
        // What is not written is not admitted either: this call ends with nothing
        // done.
        if it.way == Way::Command {
            let why = match admit_command_in(&tx, &key, it.dedup, it.item, now)? {
                CommandAdmission::Queued { .. } => None,
                CommandAdmission::NotTaken => Some(
                    "the release that serves that conversation does not take it. Nothing was changed",
                ),
                CommandAdmission::Moving => Some(
                    "that conversation is changing engine now. Nothing was changed; send it again in a moment",
                ),
                CommandAdmission::OldEngine => {
                    Some("nobody that takes it serves that conversation. Nothing was changed")
                }
            };
            if let Some(why) = why {
                return Ok(Given::Refused(why));
            }
        } else {
            let kind = match it.way {
                Way::Control => IngressKind::Control,
                _ => IngressKind::Human,
            };
            if it.item["op"] == "stop" {
                stop_first_in(&tx, &key, now)?;
            }
            let taken = journal_in(&tx, &key, EntryPoint::Web, kind, it.dedup, it.item, now)?;
            let Admission::Journaled { .. } = taken else {
                return Ok(Given::Refused("nobody takes what is for it"));
            };
        }
        tx.execute(
            "INSERT INTO given(dedup, conversation, person, content, at) VALUES(?1, ?2, ?3, ?4, ?5)",
            params![it.dedup, key.as_str(), it.gave.person, content, i(now)],
        )?;
        tx.execute(
            "DELETE FROM given WHERE at < ?1",
            [i(now.saturating_sub(KNOWN))],
        )?;
        tx.commit()?;
        Ok(Given::Taken)
    }
}
