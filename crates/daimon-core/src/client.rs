//! The word a client is known by when it is none of those the core names
//! (#1787): so that a new client needs no new release of the core.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize};

/// The most characters the word of a client has.
pub const CLIENT_ID_MAX: usize = 32;

/// The word of a client: lowercase letters, digits and hyphens, at most
/// [`CLIENT_ID_MAX`].
///
/// [`ClientId::new`] is the only way in for a word from outside. What is
/// already stored is read as it is and written back as it was, also when it is
/// no such word: a record never keeps the core from opening. That one is not
/// shown ([`ClientId::as_str`]) and no new message takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ClientId(&'static str);

/// Each word is kept once, for as long as the process runs: a surface stays a
/// value that is copied. They are as many as the clients of the record.
static WORDS: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

impl ClientId {
    /// The client of that word, where it is one.
    #[must_use]
    pub fn new(word: &str) -> Option<Self> {
        valid(word).then(|| Self::kept(word))
    }

    /// Whether it is a word that a message may come with.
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

    fn kept(word: &str) -> Self {
        let mut words = WORDS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = words.get(word) {
            return Self(known);
        }
        let known: &'static str = Box::leak(word.into());
        words.insert(known);
        Self(known)
    }
}

fn valid(word: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (1..=CLIENT_ID_MAX).contains(&word.len()) && word.chars().all(plain)
}

impl<'de> Deserialize<'de> for ClientId {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Cow::<'de, str>::deserialize(from).map(|word| Self::kept(&word))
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
