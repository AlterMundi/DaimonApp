//! The word a client is known by when it is none of those the core names
//! (#1787): so that a new client needs no new release of the core.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::error::CoreError;
use crate::model::Surface;

/// The most characters the word of a client has.
pub const CLIENT_ID_MAX: usize = 32;

/// The word of a client: lowercase letters, digits and hyphens, at most
/// [`CLIENT_ID_MAX`].
///
/// [`ClientId::new`] checks a word from outside. What is already stored is read
/// as it is and written back as it was, also when it is no such word: a record
/// never keeps the core from opening. That one is not shown
/// ([`ClientId::as_str`]) nor told to an adapter as a client.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ClientId(&'static str);

/// The most bytes that all the words of a process have together. Each is kept
/// once and for as long as it runs, so that a surface is a value that is copied:
/// what has no room is not read, as before there was any other client.
const WORDS_MAX: usize = 64 * 1024;

static WORDS: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

impl ClientId {
    /// The client of that word, where it is one and not one of those the core
    /// names: a client has one identity, and that is theirs.
    #[must_use]
    pub fn new(word: &str) -> Option<Self> {
        if valid(word) && !named(word) {
            Self::kept(word)
        } else {
            None
        }
    }

    fn kept(word: &str) -> Option<Self> {
        let mut words = WORDS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = words.get(word) {
            return Some(Self(known));
        }
        let used: usize = words.iter().map(|known| known.len()).sum();
        if used + word.len() > WORDS_MAX {
            return None;
        }
        let known: &'static str = Box::leak(word.into());
        words.insert(known);
        Some(Self(known))
    }

    /// Whether it is a word, and not what a damaged record has in its place.
    #[must_use]
    pub fn is_valid(self) -> bool {
        valid(self.0)
    }

    /// The word, as it may be shown and told to a harness.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        if self.is_valid() {
            self.0
        } else {
            "a client not known"
        }
    }
}

impl Surface {
    /// Whether the core takes something new from this client or for it: this
    /// release, from the ones it names and no other. What it takes is written,
    /// and an earlier release opens no record that has another word: the first
    /// one that takes more changes this and raises `STATE` of the entry
    /// (`rollback.rs`). What is already in the record is served all the same.
    pub(crate) fn admitted(self) -> Result<(), CoreError> {
        match self {
            Self::Client(id) => Err(CoreError::Rejected(format!(
                "nothing is taken from or for the client {id:?} yet"
            ))),
            Self::Telegram | Self::Web | Self::Matrix | Self::Internal => Ok(()),
        }
    }
}

impl fmt::Debug for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// Whether the core names the client of that word.
fn named(word: &str) -> bool {
    let named = [
        Surface::Telegram,
        Surface::Web,
        Surface::Matrix,
        Surface::Internal,
    ];
    named.iter().any(|surface| surface.client() == word)
}

fn valid(word: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (1..=CLIENT_ID_MAX).contains(&word.len()) && word.chars().all(plain)
}

impl<'de> Deserialize<'de> for ClientId {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let word = Cow::<'de, str>::deserialize(from)?;
        if named(&word) {
            return Err(D::Error::custom("the core names this client"));
        }
        Self::kept(&word).ok_or_else(|| D::Error::custom("no room for another client"))
    }
}

impl JsonSchema for ClientId {
    fn schema_name() -> Cow<'static, str> {
        "ClientId".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "The word of a client that the core does not name.",
            "pattern": format!("^[a-z0-9-]{{1,{CLIENT_ID_MAX}}}$"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What it keeps has an end: past it a new word is not read, and those that
    /// are known stand. No other unit test reads a client that is not named.
    #[test]
    fn the_words_that_are_kept_have_a_limit() {
        let read = |word: &str| serde_json::from_value::<Surface>(word.into()).ok();
        let first = read("Bad 0");
        assert!(first.is_some());
        let long = "x".repeat(1_000);
        let kept = (1..1_000).take_while(|n| read(&format!("Bad {n} {long}")).is_some());
        assert!((60..=65).contains(&kept.count()));
        assert_eq!(read("Bad 0"), first);
        assert_eq!(read("telegram"), Some(Surface::Telegram));
    }
}
