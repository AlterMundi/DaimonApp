//! The clients of the core (#1787): the word one is known by when the core
//! does not name it, and what each can do. A rule of the core asks for what a
//! client can do, never for which one it is.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::error::CoreError;
use crate::model::{ReturnAddress, Surface};

/// The most characters the word of a client has.
pub const CLIENT_ID_MAX: usize = 32;

/// The word of a client: lowercase letters, digits and hyphens, at most
/// [`CLIENT_ID_MAX`].
///
/// A word from outside that is none is not read. What the record already has in
/// the place of one is read as it is and written back as it was
/// ([`stored`]): a record never keeps the core from opening. It is not shown
/// ([`ClientId::as_str`]) nor told to an adapter as a client.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientId(Word);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Word {
    /// A word, and how many of these bytes it has.
    Valid([u8; CLIENT_ID_MAX], usize),
    /// What a record has in the place of one.
    Damaged(&'static str),
}

/// What records have in the place of a word: each is kept once and for as long
/// as the process runs, so that a surface is a value that is copied. Only
/// [`stored`] adds to it, and the core has all that it reads in memory anyway.
static DAMAGED: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

thread_local! {
    static STORED: Cell<bool> = const { Cell::new(false) };
}

/// Reads a document of the record: one that has no word where a client goes is
/// read all the same.
pub(crate) fn stored<T>(read: impl FnOnce() -> T) -> T {
    /// Back to what it was, also when the reading panics.
    struct Before(bool);
    impl Drop for Before {
        fn drop(&mut self) {
            STORED.set(self.0);
        }
    }
    let _before = Before(STORED.replace(true));
    read()
}

impl ClientId {
    /// The client of that word, where it is one and not one of those the core
    /// names: a client has one identity, and that is theirs.
    #[must_use]
    pub fn new(word: &str) -> Option<Self> {
        if !valid(word) || named(word) {
            return None;
        }
        let mut bytes = [0; CLIENT_ID_MAX];
        bytes
            .get_mut(..word.len())?
            .copy_from_slice(word.as_bytes());
        Some(Self(Word::Valid(bytes, word.len())))
    }

    fn damaged(word: &str) -> Self {
        let mut all = DAMAGED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = all.get(word) {
            return Self(Word::Damaged(known));
        }
        let known: &'static str = Box::leak(word.into());
        all.insert(known);
        Self(Word::Damaged(known))
    }

    /// Whether it is a word, and not what a damaged record has in its place.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        matches!(self.0, Word::Valid(..))
    }

    /// The word, as it may be shown and told to a harness.
    #[must_use]
    pub fn as_str(&self) -> &str {
        if self.is_valid() {
            self.written()
        } else {
            UNKNOWN
        }
    }

    /// As the record has it.
    fn written(&self) -> &str {
        match &self.0 {
            Word::Valid(bytes, length) => bytes
                .get(..*length)
                .and_then(|word| std::str::from_utf8(word).ok())
                .unwrap_or(UNKNOWN),
            Word::Damaged(word) => word,
        }
    }
}

/// What is shown of a client that has no word.
const UNKNOWN: &str = "a client not known";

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
    NAMED.iter().any(|surface| surface.client() == word)
}

const NAMED: [Surface; 4] = [
    Surface::Telegram,
    Surface::Web,
    Surface::Matrix,
    Surface::Internal,
];

fn valid(word: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (1..=CLIENT_ID_MAX).contains(&word.len()) && word.chars().all(plain)
}

impl Serialize for ClientId {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(self.written())
    }
}

impl<'de> Deserialize<'de> for ClientId {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let word = Cow::<'de, str>::deserialize(from)?;
        match Self::new(&word) {
            Some(client) => Ok(client),
            None if STORED.get() && !named(&word) => Ok(Self::damaged(&word)),
            None => Err(D::Error::custom("no word of a client that is not named")),
        }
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
            "not": { "enum": NAMED },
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

#[cfg(test)]
mod tests {
    use super::*;

    fn read(word: &str) -> Option<Surface> {
        serde_json::from_value(word.into()).ok()
    }

    /// Only what a record has is kept, whatever its size: nothing that comes
    /// from outside counts for what the next record may have.
    #[test]
    fn what_is_no_word_is_read_from_the_record_alone() {
        let long = "X".repeat(1 << 20);
        for word in ["Not a word", "", &long] {
            assert_eq!(read(word), None);
            let kept = stored(|| read(word));
            assert!(kept.is_some());
            assert_eq!(serde_json::to_value(kept).ok(), Some(word.into()));
            assert_eq!(kept, stored(|| read(word)), "one identity");
            assert_eq!(read(word), None);
        }
        assert_eq!(stored(|| read("telegram")), Some(Surface::Telegram));
        assert_eq!(stored(|| read("native-app")), read("native-app"));
        let known = DAMAGED.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(known.len(), 3);
    }
}
