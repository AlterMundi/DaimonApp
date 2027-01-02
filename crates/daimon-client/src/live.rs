//! What is so now in a being, for a few seconds: `live.write`, and what a module of
//! the house reads of it.
//!
//! It is a state and never a message. It is said whole each time, it ends by itself,
//! nobody waits for it, and without it everything works as it does today. It opens no
//! turn, it is never stored, and by itself it drops nothing. What has to be waited
//! for, tried again or kept over a restart is a message, and goes as one.
//!
//! The door of the being keeps it in its memory. [`KINDS`] are all that there are:
//! another one is a row there and a state of [`State`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v1::OriginalId;

/// How long one lasts at most unless it is said again, in milliseconds.
pub const LASTS_MS: u64 = 15_000;
/// How long the end of one can be read, from the last that was said of it, in
/// milliseconds. Who reads it has the words of a recording only after they are
/// written down.
pub const ENDED_MS: u64 = 60_000;
/// How many times one may be said in a second.
pub const IN_A_SECOND: usize = 4;

/// Who writes or reads one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    /// An app of the person, with its grant.
    App,
    /// The module of the microphones of the house, by the socket of the door.
    Microphones,
}

/// Of what it is. What is of a conversation is read by who reads its messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Of the being.
    Being,
}

/// A kind: who says it, who reads it and of what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    /// How it is called.
    pub name: &'static str,
    /// Who says it.
    pub written_by: Who,
    /// Who reads it.
    pub read_by: Who,
    /// Of what it is.
    pub scope: Scope,
}

/// The person speaks to an app, which they opened by hand.
pub const DICTATING: &str = "dictating";

/// All of them.
pub const KINDS: &[Kind] = &[Kind {
    name: DICTATING,
    written_by: Who::App,
    read_by: Who::Microphones,
    scope: Scope::Being,
}];

/// What an app says. Of the same one, with a greater `revision` each time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "live_write", deny_unknown_fields)]
#[serde(deny_unknown_fields)]
pub struct Write {
    /// Which one it is, among those of this app.
    pub id: String,
    /// Which run of the app says it: another one begins again.
    pub boot: String,
    /// It only grows: an older one that arrives late is refused.
    pub revision: u64,
    /// What is so.
    pub state: State,
}

/// What is so, by its kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "live_state")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum State {
    /// The microphone of the app is open.
    Dictating(Dictating),
}

/// The microphone of an app, from when the person opens it. It never says for which
/// conversation. An app says ages and not hours: its clock may be another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "dictating", deny_unknown_fields)]
#[serde(deny_unknown_fields)]
pub struct Dictating {
    /// How long ago it was opened, in milliseconds.
    pub opened_ago_ms: u64,
    /// How it ended. Without it, it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<DictationEnded>,
}

/// How a recording ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "dictation_ended", deny_unknown_fields)]
#[serde(deny_unknown_fields)]
pub struct DictationEnded {
    /// What came of it.
    pub how: How,
    /// How long ago, in milliseconds.
    pub closed_ago_ms: u64,
    /// The message that it went as, if it went: the door finds there what was
    /// said, and nothing of what was written with it. Without it there are no words to compare.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<OriginalId>,
}

/// What came of a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "dictation_how")]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// The person sent it.
    Sent,
    /// It stays with what they write.
    Kept,
    /// They threw it away.
    Discarded,
}

/// What a module asks the socket of the door, once: a line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// The kinds that it reads.
    pub read: Vec<String>,
}

/// What it is told: a line with all that is so, at once and each time that it
/// changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "live")]
pub struct Live {
    /// The hour of the door, in milliseconds since 1970, as all those here.
    pub now: u64,
    /// All that is so. One that is not here any more ended by itself.
    pub live: Vec<Item>,
}

/// One that is so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "live_item")]
pub struct Item {
    /// Its kind.
    pub kind: String,
    /// Which one it is, among those of its source.
    pub id: String,
    /// Who says it, as the door knows it.
    pub source: String,
    /// Of what it is: `being`.
    pub scope: String,
    /// Which run of who says it.
    pub boot: String,
    /// It grows with each change.
    pub revision: u64,
    /// Until when it is so, unless it is said again.
    pub until: u64,
    /// `phone` or `computer`.
    pub device: String,
    /// When it was opened.
    pub opened_at: u64,
    /// How it ended; null while it is open.
    pub ended: Option<Ended>,
}

/// How it ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "live_ended")]
pub struct Ended {
    /// What came of it.
    pub how: How,
    /// When.
    pub closed_at: u64,
    /// The words of a recording that was sent, only to compare them; empty when it is
    /// known that there are none. Null while they are not known, and for one that was
    /// not sent, of which there are never any.
    pub text: Option<String>,
}
