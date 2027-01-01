//! What the person gives through a door for their apps, once whatever it is given
//! again (#1787).
//!
//! An app names each thing with an identity of its own, and sends it again under
//! it when it does not know whether it arrived. The journal knows an identity
//! within one conversation only, and forgets what was applied long ago. Here each
//! one is written with what it was, in the same transaction as its item: under it
//! nothing else is taken, in that conversation or in another.
//!
//! Whether two things are one is decided here alone, for who gives one, for who
//! gives it again and for who asks where it is: by its author, by where it went,
//! by what kind it is and by what it has. What cannot be told of one of them is
//! not known of the whole, and the order in which they are found says nothing.

use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::commands::admit_command_in;
use crate::store::{FlagStore, i, journal_in, stop_first_in, with_identity};
use crate::{
    Admission, CommandAdmission, ConversationKey, EntryPoint, FlagError, IngressKind, JournalEntry,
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

/// What a person gives: all that makes the same identity the same thing, and
/// nothing of when or from where it came again.
#[derive(Debug, Clone, Copy)]
pub struct Gave<'a> {
    /// The person.
    pub person: &'a str,
    /// The conversation that it is for.
    pub to: &'a str,
    /// Whether they chose it in the app. Otherwise it went to the general one, or
    /// to the one that their words chose: said again after a name changed, the
    /// same words could choose another one, and they are the same thing.
    pub chosen: bool,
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
        let to = self.chosen.then_some(self.to);
        let it = json!([to, self.person, self.wrote(), self.recording, self.files]);
        format!("sha256:{:x}", Sha256::digest(it.to_string().as_bytes()))
    }

    /// Whether an item that came by another way, which says no digest, is this.
    /// None where one part of it cannot be told.
    #[must_use]
    pub fn is(&self, there: &JournalEntry) -> Option<bool> {
        let p = &there.payload;
        let whose = author(there).map(|a| a == self.person);
        let went = match there.conversation.as_str() == self.to {
            true => Some(true),
            // Its words chose it then, by the names that there were.
            false if self.typed.is_some() => None,
            false => Some(false),
        };
        let spoken = p["voice"] == true;
        let kind = Some(spoken == self.recording.is_some());
        let mine: Vec<_> = self.recording.into_iter().chain(self.files).collect();
        let theirs: Vec<_> = p["files"].as_array().into_iter().flatten().collect();
        let files = if spoken && theirs.is_empty() {
            None // it was written down, and its sound is not here
        } else if mine.len() != theirs.len() {
            Some(false)
        } else {
            let same = |(a, b): (&&Value, &&Value)| {
                let of = |f: &Value| f["sha256"].as_str().map(str::to_owned);
                Some(of(a)? == of(b)?)
            };
            all(mine.iter().zip(&theirs).map(same))
        };
        let words = if spoken {
            Some(true) // those that were heard in it
        } else {
            let (typed, text) = (p["typed"].as_str(), p["text"].as_str());
            // One that was sent on says only what was for that conversation.
            (typed.or(text))
                .map(|said| said == self.wrote() || typed.is_none() && said == self.text)
        };
        all([whose, went, kind, files, words])
    }
}

/// Whether all of them are so: one that is not says it for all, and one that is
/// not known leaves the rest unknown.
fn all(of: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut so = Some(true);
    for one in of {
        match one {
            Some(true) => {}
            Some(false) => return Some(false),
            None => so = None,
        }
    }
    so
}

/// Who wrote an item, as it says it: the number of a person.
#[must_use]
pub fn author(of: &JournalEntry) -> Option<String> {
    match &of.payload["author"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// There are several under one identity, and they are not one thing, or it cannot
/// be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Several;

/// The one thing that all of these are, if there is any.
pub fn one(of: &[JournalEntry]) -> Result<Option<&JournalEntry>, Several> {
    let Some((first, others)) = of.split_first() else {
        return Ok(None);
    };
    let of = |e: &JournalEntry| {
        let p = &e.payload;
        let files = p["files"].as_array().into_iter().flatten();
        let files: Vec<_> = files.map(|f| f["sha256"].clone()).collect();
        let wrote = [&p["typed"], &p["text"]]
            .into_iter()
            .find(|t| t.is_string());
        (
            e.conversation.clone(),
            author(e),
            wrote.cloned(),
            p["voice"] == true,
            files,
        )
    };
    let (this, known) = (of(first), author(first).is_some());
    if others.is_empty() || known && others.iter().all(|e| of(e) == this) {
        Ok(Some(first))
    } else {
        Err(Several)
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
    /// Something has its identity that does not say whether it is this.
    Unsure,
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
    /// identity is new.
    pub fn give(&mut self, it: Giving<'_>, now: u64) -> Result<Given, FlagError> {
        let (key, content) = (ConversationKey::new(it.gave.to), it.gave.content());
        let tx = self.tx()?;
        if let Some(known) = known_in(&tx, it.dedup)? {
            return Ok(if known.content == content {
                Given::Again
            } else {
                Given::Other
            });
        }
        match one(&with_identity(&tx, it.dedup)?) {
            Ok(None) => {}
            Ok(Some(there)) => {
                return Ok(match it.gave.is(there) {
                    Some(true) => Given::Again,
                    Some(false) => Given::Other,
                    None => Given::Unsure,
                });
            }
            Err(Several) => return Ok(Given::Unsure),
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
