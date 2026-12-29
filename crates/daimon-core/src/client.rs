//! The clients of the core (#1787): the word one is known by when the core
//! does not name it, and what each can do. A rule of the core asks for what a
//! client can do, never for which one it is.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize};

use crate::model::{ReturnAddress, Surface};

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

/// Where what is written to a client is seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// In the conversation's own place: the client has one for each.
    OfEach,
    /// In the client's one conversation, which takes the answers of all of
    /// them; what is in the conversation's own place is not seen in it.
    OfAll,
    /// Not known: nothing is taken as seen.
    Unknown,
}

/// What a client can do. The core says it of each: a client gets nothing by
/// saying it of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientCapabilities {
    /// The most UTF-16 code units one message holds, where there is a limit.
    pub text_limit: Option<usize>,
    /// A message already shown can be written again: what is told during a
    /// turn stands in one.
    pub edits: bool,
    /// A message can have buttons, and a reply to it says which one it answers.
    pub buttons: bool,
    /// Where what is written to it is seen.
    pub place: Place,
    /// Its door always knew which person wrote: true of a message that has no
    /// word of it. Whoever wrote a message that has one is known by that word.
    pub known_author: bool,
}

/// Of a client that the core does not name: the least of each.
const LEAST: ClientCapabilities = ClientCapabilities {
    text_limit: None,
    edits: false,
    buttons: false,
    place: Place::Unknown,
    known_author: false,
};

impl Surface {
    /// What this client can do.
    #[must_use]
    pub const fn capabilities(self) -> ClientCapabilities {
        match self {
            Self::Telegram => ClientCapabilities {
                text_limit: Some(4_096),
                edits: true,
                buttons: true,
                place: Place::OfEach,
                known_author: true,
            },
            Self::Web => ClientCapabilities {
                place: Place::OfAll,
                ..LEAST
            },
            Self::Matrix | Self::Internal => ClientCapabilities {
                known_author: true,
                ..LEAST
            },
            Self::Client(_) => LEAST,
        }
    }

    /// The most UTF-16 code units one message of it holds, where there is a
    /// limit.
    #[must_use]
    pub const fn text_limit(self) -> Option<usize> {
        self.capabilities().text_limit
    }
}

impl ReturnAddress {
    /// Whether a person sees what is written there as of the conversation
    /// `home`: in its place, or in the one conversation of a client that
    /// answers for all of them.
    #[must_use]
    pub fn shows(&self, home: &str) -> bool {
        match self.surface.capabilities().place {
            Place::OfEach => self.conversation == home,
            Place::OfAll => self.conversation != home,
            Place::Unknown => false,
        }
    }
}
