//! The documents of Gateway client API v1, as they are served.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The identity of the API in its own answers.
pub const API: &str = "daimon.gateway-client/v1";
/// What this client understands of it. It goes up with a change that a client of
/// before would not understand, or would take for something else.
pub const UNDERSTANDS: u32 = 1;
/// The header where each request says it: a program that serves it may refuse an
/// older one.
pub const UNDERSTANDS_HEADER: &str = "x-client-understands";
/// The code of the 409 that answers a receipt of an original that the home does not
/// know of. No other answer says that one did not arrive.
pub const NOT_KNOWN: &str = "original_not_known";
/// The most events one page of the stream has.
pub const STREAM_PAGE: usize = 256;
/// The most instructions one read of `stream.events` may name.
pub const INSTRUCTION_READ: usize = 128;

/// The words of [`InstructionStatus`].
pub const INSTRUCTION_STATUSES: [&str; 11] = [
    "taken",
    "carried",
    "received",
    "queued",
    "submitting",
    "steering",
    "retained_unsent",
    "accepted",
    "uncertain",
    "rejected",
    "cancelled",
];

/// Names of the operations a client may be granted.
pub mod operation {
    /// Retained history of one topic.
    pub const TOPIC_HISTORY: &str = "topic.history";
    /// The same history as server-sent events.
    pub const TOPIC_EVENTS: &str = "topic.events";
    /// Retained originals of the conversation.
    pub const ORIGINAL_LIST: &str = "original.list";
    /// Hand over one original.
    pub const ORIGINAL_SUBMIT: &str = "original.submit";
    /// Read where one original stands.
    pub const ORIGINAL_RECEIPT: &str = "original.receipt";
    /// The saved routing observation of one original.
    pub const ORIGINAL_TRACE: &str = "original.trace";
    /// Native items of the turn of one original.
    pub const ORIGINAL_UPDATES: &str = "original.updates";
    /// The paired person's stream.
    pub const STREAM_EVENTS: &str = "stream.events";
    /// The whole text of one event of the stream.
    pub const EVENT_TEXT: &str = "event.text";
    /// The bytes of one file of an event of the stream.
    pub const FILE_READ: &str = "file.read";
    /// The conversations of the person, and how each one is now.
    pub const TOPIC_LIST: &str = "topic.list";
    /// Takes a conversation out of the list, or brings it back.
    pub const TOPIC_ARCHIVE: &str = "topic.archive";
    /// The commands that a conversation takes.
    pub const TOPIC_COMMANDS: &str = "topic.commands";
    /// Notices that something changed, as they happen.
    pub const CHANGES: &str = "changes";
    /// Keeps one file that an original will name.
    pub const FILE_UPLOAD: &str = "file.upload";
    /// Retains a recording as an original.
    pub const VOICE_SUBMIT: &str = "voice.submit";
    /// Reads a part of an answer aloud.
    pub const SPEECH_READ: &str = "speech.read";
    /// The voices that can read, and which one does.
    pub const VOICE_LIST: &str = "voice.list";
    /// A short sound of one of them.
    pub const VOICE_SAMPLE: &str = "voice.sample";
    /// The person chooses which one reads from now on.
    pub const VOICE_CHOOSE: &str = "voice.choose";
    /// Says what is so now, for a few seconds ([`crate::live`]).
    pub const LIVE_WRITE: &str = "live.write";
    /// What the conversations ask of the person.
    pub const REQUEST_LIST: &str = "request.list";
    /// One of them, whole.
    pub const REQUEST_READ: &str = "request.read";
    /// What came of a decision.
    pub const REQUEST_RECEIPT: &str = "request.receipt";
    /// The person's decision.
    pub const REQUEST_DECIDE: &str = "request.decide";
    /// What is wrong now that concerns the person.
    pub const ALERT_LIST: &str = "alert.list";
}

/// A topic of the paired person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[schemars(rename = "topic")]
pub struct Topic(#[schemars(regex(pattern = "^[a-f0-9]{24}$"))] pub String);

/// An opaque position in the history of one topic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[schemars(rename = "cursor")]
pub struct Cursor(#[schemars(regex(pattern = "^[a-f0-9]{64}:[0-9]{1,19}:[01]$"))] pub String);

/// The identity a client gives to one original, once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[schemars(rename = "original")]
pub struct OriginalId(
    #[schemars(regex(pattern = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"))]
    pub String,
);

/// The conversation as it is now; a write names the one it was read with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[schemars(rename = "binding")]
pub struct Binding(#[schemars(regex(pattern = "^[a-f0-9]{64}$"))] pub String);

/// How one operation is called.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "operation", deny_unknown_fields)]
pub struct Operation {
    /// The HTTP method.
    #[schemars(extend("enum" = ["GET", "POST"]))]
    pub method: String,
    /// The versioned path.
    #[schemars(regex(pattern = "^/api/gateway/v1/"))]
    pub path: String,
}

/// What the calling credential may use.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "descriptor", deny_unknown_fields)]
pub struct Descriptor {
    /// [`API`].
    #[schemars(extend("const" = API))]
    pub schema: String,
    /// The version of the API.
    #[schemars(extend("const" = 1))]
    pub api: u32,
    /// The caller.
    pub client: Caller,
    /// The operations it may use, by name (see [`operation`]).
    #[schemars(extend("propertyNames" = {"enum": [
        operation::TOPIC_HISTORY, operation::TOPIC_EVENTS, operation::ORIGINAL_LIST,
        operation::ORIGINAL_SUBMIT, operation::ORIGINAL_RECEIPT, operation::ORIGINAL_TRACE,
        operation::ORIGINAL_UPDATES, operation::STREAM_EVENTS, operation::EVENT_TEXT,
        operation::FILE_READ, operation::TOPIC_LIST, operation::TOPIC_ARCHIVE, operation::TOPIC_COMMANDS, operation::CHANGES, operation::FILE_UPLOAD, operation::VOICE_SUBMIT, operation::SPEECH_READ, operation::VOICE_LIST, operation::VOICE_SAMPLE, operation::VOICE_CHOOSE, operation::LIVE_WRITE, operation::REQUEST_LIST, operation::REQUEST_READ, operation::REQUEST_RECEIPT, operation::REQUEST_DECIDE, operation::ALERT_LIST]}))]
    pub operations: BTreeMap<String, Operation>,
    /// The routes of a topic's own being, which no client credential reaches.
    pub home_publisher: HomePublisher,
}

/// The kind of credential that called.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(inline, deny_unknown_fields)]
pub struct Caller {
    /// `browser` or `device`.
    #[schemars(extend("enum" = ["browser", "device"]))]
    pub kind: String,
    /// Of an app only: a name without a meaning for whose it is, by what the person's
    /// Home accepted it for. Two people of one Gateway have two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", regex(pattern = "^[a-f0-9]{64}$"))]
    pub person: Option<String>,
}

/// The scoped publisher of a topic's being.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(inline, deny_unknown_fields)]
pub struct HomePublisher {
    /// The credential it needs.
    #[schemars(extend("const" = "HomePublisher"))]
    pub credential: String,
    /// Its operations, by name.
    #[schemars(extend("propertyNames" = {"enum": ["home.read", "home.publish", "home.set-visibility"]}))]
    pub operations: BTreeMap<String, Operation>,
    /// Where a publication may be hidden.
    pub surfaces: Vec<Surface>,
}

/// A place where a Home publication is seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[schemars(rename = "surface")]
pub struct Surface(#[schemars(extend("enum" = ["web", "holodeck"]))] pub String);

/// One page of the retained history of one topic.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "historyPage", deny_unknown_fields)]
pub struct HistoryPage {
    /// The identity of this document.
    #[schemars(extend("const" = "daimon.gateway-history/v1"))]
    pub schema: String,
    /// Originals and answers, in the order of their turns.
    pub items: Vec<Value>,
    /// Originals that still wait.
    pub pending_items: Vec<Value>,
    /// Replies published outside a turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(with = "Vec<ConsoleReply>", length(max = 16))]
    pub console_replies: Vec<Value>,
    /// Originals whose turn ended without a confirmed delivery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(with = "Vec<UnconfirmedItem>", length(max = 8))]
    pub unconfirmed_items: Vec<Value>,
    /// Where the page before this one starts.
    pub earlier: Option<Cursor>,
    /// Where to go on reading.
    pub resume: Cursor,
    /// Whether there is more after this page.
    pub more: bool,
}

/// What the contract says of a console reply; the row has more.
#[derive(Serialize, JsonSchema)]
#[schemars(inline)]
struct ConsoleReply {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    timestamp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool", extend("const" = true))]
    timestamp_estimated: Option<bool>,
}

/// What the contract says of an unconfirmed original; the row has more.
#[derive(Serialize, JsonSchema)]
#[schemars(inline)]
struct UnconfirmedItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", extend("const" = "user"))]
    role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool", extend("const" = false))]
    pending: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timestamp: Option<String>,
}

/// The current status of an original, said once by the provider; a reader
/// shows it and combines nothing. The first that applies: taken: the new core
/// has it, and it was sent. carried: it was never sent itself, and a later
/// packet that was taken in carried it; it does not say that it was answered.
/// received: its session has it and works on it. Otherwise, the phase of its
/// instruction. A reader shows a word it does not know as not known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[schemars(rename = "instructionStatus")]
pub struct InstructionStatus(#[schemars(extend("enum" = INSTRUCTION_STATUSES))] pub String);

impl InstructionStatus {
    /// The word, when this version of the contract has it.
    pub fn known(&self) -> Option<&'static str> {
        INSTRUCTION_STATUSES
            .into_iter()
            .find(|word| *word == self.0)
    }
}

/// Where one instruction stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(inline, deny_unknown_fields)]
pub struct Standing {
    /// Its status now.
    pub status: InstructionStatus,
    /// The turn it is bound to now; null when it has none.
    pub local_turn: Option<i64>,
}

/// Where instructions stand now, by identity. The phase of an event or of a
/// route is history: it may be past, and it is read only for an instruction
/// that is not named here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
#[schemars(rename = "instructions")]
pub struct Instructions(pub BTreeMap<String, Standing>);

/// Result of `stream.events` with `instructions=ID,ID`: only where those
/// instructions of the paired owner stand now, at most 128. One it does not
/// have is absent.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "streamInstructions", deny_unknown_fields)]
pub struct StreamInstructions {
    /// The identity of this document.
    #[schemars(extend("const" = "daimon.gateway-stream/v1"))]
    pub schema: String,
    /// Where they stand.
    pub instructions: Instructions,
}

/// One recorded event: an observation of a row, not proof of delivery or
/// completion.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(inline, deny_unknown_fields)]
pub struct StreamEvent {
    /// Its place in the stream, in capture order.
    #[schemars(range(min = 1))]
    pub seq: i64,
    /// The person's topic, when its session is one of theirs.
    pub topic: Option<Topic>,
    /// The session it was recorded in.
    pub session_id: Option<i64>,
    /// `original`, `reply` or `status`.
    #[schemars(extend("enum" = ["original", "reply", "status"]))]
    pub kind: String,
    /// The kind of row it was recorded from.
    pub source: String,
    /// That row's identity.
    pub key: String,
    /// When it was recorded, or written if that is known.
    pub at: String,
    /// All its words. Whoever draws it shortens what it does not show at once.
    pub text: Option<String>,
    /// What the source says of the event: its links and facts. Additive: files
    /// names what came with it; `file.read` gives the bytes while they are kept.
    /// chars says how many characters a long text has. cut, of an earlier
    /// release, says that text is only the beginning, and `event.text` gives the
    /// whole; `only_start` says that the beginning is all that is kept.
    #[schemars(with = "Option<StreamDoc>")]
    pub doc: Option<Map<String, Value>>,
}

impl StreamEvent {
    /// The files that came with it. One that is not said as the contract says
    /// is passed over, and the rest of the event is read all the same.
    pub fn files(&self) -> Vec<StreamFile> {
        let said = self.doc.as_ref().and_then(|doc| doc.get("files"));
        said.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|file| StreamFile::deserialize(file).ok())
            .collect()
    }

    /// Whether its text is only the beginning; `event.text` gives the whole.
    pub fn cut(&self) -> bool {
        let said = self.doc.as_ref().and_then(|doc| doc.get("cut"));
        said.and_then(Value::as_bool).unwrap_or(false)
    }
}

/// What the contract names of [`StreamEvent::doc`], for the schema: the event
/// has more, by its source.
#[derive(Serialize, JsonSchema)]
#[schemars(inline)]
struct StreamDoc {
    /// What came with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<StreamFile>")]
    files: Option<Vec<StreamFile>>,
    /// The text is only the beginning.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool", extend("const" = true))]
    cut: Option<bool>,
    /// How many characters the whole text has.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "i64", range(min = 1))]
    chars: Option<i64>,
    /// Only the beginning of the text is kept: there is no more to ask for.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool", extend("const" = true))]
    only_start: Option<bool>,
}

/// A file of an event of the stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(inline)]
pub struct StreamFile {
    /// Its name, as the person sees it.
    pub name: String,
    /// Its media type.
    pub media_type: String,
    /// How many bytes it has.
    pub bytes: u64,
    /// Their SHA-256.
    #[schemars(regex(pattern = "^[a-f0-9]{64}$"))]
    pub sha256: String,
}

/// Result of `event.text`: the whole text of one event of the paired owner's
/// stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "eventText", deny_unknown_fields)]
pub struct EventText {
    /// The identity of this document.
    #[schemars(extend("const" = "daimon.gateway-stream/v1"))]
    pub schema: String,
    /// The event.
    #[schemars(range(min = 1))]
    pub seq: i64,
    /// Its whole text.
    pub text: String,
}

/// Result of `stream.events`: one page of the paired owner's integrator
/// stream, oldest first. Gateway records every original, reply and status of
/// every topic at ingest time; SQLite triggers on the source tables are its
/// only writer. Resume with after; a read with before (0: the newest) returns
/// the latest events before that sequence, still oldest first, with before and
/// earlier. topic is the owner's topic identity when the event's session is
/// one of the owner's bindings. An event is an observation of a recorded row,
/// not proof of delivery or completion.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "streamPage", deny_unknown_fields)]
pub struct StreamPage {
    /// The identity of this document.
    #[schemars(extend("const" = "daimon.gateway-stream/v1"))]
    pub schema: String,
    /// The events.
    #[schemars(length(max = STREAM_PAGE))]
    pub items: Vec<StreamEvent>,
    /// Where the instructions that the events name stand now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Instructions")]
    pub instructions: Option<Instructions>,
    /// Where to go on reading.
    #[schemars(range(min = 0))]
    pub after: i64,
    /// Whether there is more after this page.
    pub more: bool,
    /// Additive: present on a read with before; the page's first sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "i64", range(min = 0))]
    pub before: Option<i64>,
    /// Additive: present on a read with before; older events exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool")]
    pub earlier: Option<bool>,
    /// Additive: present on a read with before and topic; the only topic of its
    /// events. before and earlier are then that topic's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Topic")]
    pub topic: Option<Topic>,
}

/// The voices that can read what the daimon says, and which one does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "voices", deny_unknown_fields)]
pub struct Voices {
    /// The version of this document.
    #[schemars(extend("const" = "daimon.gateway-voices/v1"))]
    pub schema: String,
    /// All that there are.
    pub voices: Vec<Voice>,
    /// The name of the one that reads, on each device of the person.
    pub voice: String,
    /// When the person chose it, in seconds since 1970; null when it is the one that the home came with.
    pub chosen_at: Option<i64>,
}

/// One of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "voice", deny_unknown_fields)]
pub struct Voice {
    /// Which one it is. It is chosen by it.
    pub name: String,
    /// How a person calls it.
    pub label: String,
}

/// What is wrong now that concerns the person, in plain words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "alerts", deny_unknown_fields)]
pub struct Alerts {
    /// The version of this document.
    #[schemars(extend("const" = "daimon.gateway-alerts/v1"))]
    pub schema: String,
    /// `known`, or `unknown` when the last look is old or failed: then none is here,
    /// and it is not said that all is well.
    #[schemars(extend("enum" = ["known", "unknown"]))]
    pub state: String,
    /// When it was last looked at, in seconds since 1970; null before the first look.
    pub observed_at: Option<f64>,
    /// For how many seconds from this answer it holds without another one, as the Gateway decides;
    /// null when it is not known. After them it cannot be known, since `observed_at`.
    pub valid_for: Option<f64>,
    /// Each one, the oldest first. Never what the daimon handles by itself, nor how much that is.
    pub alerts: Vec<Alert>,
}

/// Something that is wrong, while it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "alert", deny_unknown_fields)]
pub struct Alert {
    /// The same each time for the same one. It has no meaning.
    #[schemars(regex(pattern = "^[a-f0-9]{32}$"))]
    pub id: String,
    /// Since when, in seconds since 1970.
    #[schemars(range(min = 0))]
    pub since: i64,
    /// Whether it ends only with something that the person does.
    pub needs_you: bool,
    /// What is affected.
    pub title: String,
    /// What it means for the person.
    pub meaning: String,
    /// Who does what next.
    pub next: String,
}

/// The person's conversations, as the web's list has them. It has more fields
/// than these, and is not in the schema yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversations {
    /// Each one, the last used first.
    pub sessions: Vec<Conversation>,
    /// The other fields.
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// Whether a conversation is out of the list: what is asked, and what came of it.
/// It stops nothing of what goes on there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archived {
    /// Whether it is out.
    pub archived: bool,
}

/// One conversation of the person and how it is now.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversation {
    /// Its topic, as the stream names it.
    pub id: Topic,
    /// Its name.
    pub title: String,
    /// When something was last said in it, in seconds since 1970.
    pub last_activity_at: Option<f64>,
    /// `working`, `idle`, `queued` or `unknown`.
    pub execution: String,
    /// Whether it has a question or a permission open for the person.
    #[serde(default)]
    pub human_action_pending: Option<bool>,
    /// How many messages wait in it.
    #[serde(default)]
    pub waiting_count: Option<i64>,
    /// `active` while it has a goal of its own.
    #[serde(default)]
    pub goal_state: Option<String>,
    /// What to name in `reply` so that an original goes to it.
    #[serde(default)]
    pub destination: Option<Reference>,
    /// Whether it is the one that integrates the others.
    #[serde(default)]
    pub is_entry: bool,
    /// The harness and the model that serve it.
    #[serde(default)]
    pub runtime: Option<Map<String, Value>>,
    /// The other fields.
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// Something kept that a message can be about or go to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    /// What it is.
    pub source: String,
    /// The one that was seen.
    pub revision: String,
}

/// A file that goes with an original, kept first with `file.upload`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginalFile {
    /// Its identity in this original: a UUID.
    pub file_id: String,
    /// The digest of its bytes, in hexadecimal.
    pub sha256: String,
    /// Its name, at most 240 bytes and without a path.
    pub name: String,
    /// Its media type, without parameters.
    pub mime: String,
    /// Its bytes: at most 20 MiB, and 40 MiB all those of an original.
    pub size: u64,
    /// Whether it is a recording of what the person said for this message: it is written
    /// down beside their words. Of one file at most. `daimon-reception` takes it; one
    /// that does not know it gives the sound as a file. Not for `dashboard`, which takes
    /// no field that it does not know.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spoken: bool,
}

/// What is said of a recording that is an original.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceOriginal {
    /// The conversation it was said in.
    pub binding: Binding,
    /// Its identity, as that of a written one.
    pub id: OriginalId,
    /// `audio/ogg;codecs=opus`, `audio/mp4`, `audio/webm`, `audio/wav` or `audio/mpeg`.
    pub media_type: String,
    /// What it answers or where it goes.
    pub reply: Option<Reference>,
}

/// Where the person writes from: context for the daimon, never authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(inline, deny_unknown_fields)]
pub struct ClientSurface {
    /// The client.
    #[schemars(extend("enum" = ["telegram", "daimonapp", "daimonapp-web", "holodeck", "voice"]))]
    pub surface: String,
    /// The kind of device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", extend("enum" = ["phone", "tablet", "desktop", "headset"]))]
    pub device: Option<String>,
}

/// Body of `original.submit`. The web also sends `reply`, `visual`,
/// `playback`, `files` and `target`, which this contract does not describe yet:
/// they are in [`Self::more`], and are sent as they were given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "originalSubmit")]
pub struct OriginalSubmit {
    /// The conversation it was written in.
    pub binding: Binding,
    /// Its identity. The same one with the same words is the same original.
    pub id: OriginalId,
    /// The person's words, at most 32 KiB.
    pub text: String,
    /// Where it was written from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientSurface>,
    /// How long ago the person gave it, in milliseconds, by the steady clock of
    /// their device, when the request was written. The Gateway adds what the
    /// request took to come in, and what is late is not an order. [`Client`]
    /// writes it from the press that a submission asks for.
    ///
    /// [`Client`]: crate::Client
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_ago_ms: Option<u64>,
    /// The other fields. None is dropped: what they select or attach is part of
    /// what the person sends, and the Gateway refuses one that it does not take.
    /// One that this type has already is said twice ([`Self::said_twice`]).
    #[serde(flatten)]
    #[schemars(skip)]
    pub more: Map<String, Value>,
}

impl OriginalSubmit {
    /// A field of this type that is also in [`Self::more`]: a reader would take
    /// either. Reading a document never leaves one.
    pub fn said_twice(&self) -> Option<&'static str> {
        // Every field, by name: a new one does not compile until it is here.
        let Self {
            binding: _,
            id: _,
            text: _,
            client: _,
            given_ago_ms: _,
            more,
        } = self;
        ["binding", "id", "text", "client", "given_ago_ms"]
            .into_iter()
            .find(|name| more.contains_key(*name))
    }
}

/// The answer of `original.submit`: the original was retained, by one of the
/// two engines of the Gateway.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(rename = "originalSubmitted")]
pub enum OriginalSubmitted {
    /// It has a receipt.
    Receipt(Box<OriginalReceipt>),
    /// The new core answers this conversation, and has it in its journal.
    Journaled(OriginalJournaled),
}

impl OriginalSubmitted {
    /// The original that was retained.
    pub fn id(&self) -> &OriginalId {
        match self {
            Self::Receipt(receipt) => &receipt.id,
            Self::Journaled(journaled) => &journaled.id,
        }
    }
}

/// An original in the journal of the new core. The same one sent again has the
/// same answer. Its answers and where it stands come in `stream.events`, and
/// `daimon-reception` also says it in `original.receipt`. It has more fields
/// than these.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "originalJournaled")]
pub struct OriginalJournaled {
    /// The original.
    pub id: OriginalId,
    /// The conversation it was written in.
    pub binding: Binding,
    /// `journaled`.
    pub phase: Journaled,
    /// The other fields.
    #[serde(flatten)]
    #[schemars(skip)]
    pub more: Map<String, Value>,
}

/// The phase of an [`OriginalJournaled`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum Journaled {
    /// It is in the journal.
    Journaled,
}

/// Where one retained original stands: the answer of `original.receipt`, and of
/// `original.submit` ([`OriginalSubmitted`]). It has more fields than these.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "originalReceipt")]
pub struct OriginalReceipt {
    /// The identity of this document.
    #[schemars(extend("const" = "telecodex.conversation-input/v1"))]
    pub schema: String,
    /// The original.
    pub id: OriginalId,
    /// The person's words, as they were retained.
    pub text: String,
    /// How far it went. [`Self::instructions`] says more when it names it.
    pub phase: String,
    /// The turn it is bound to.
    pub local_turn: Option<i64>,
    /// Whether this very request was the one that retained it.
    pub new_input: bool,
    /// Where the instructions it names stand now. Absent when that could not be
    /// read: the original is retained all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Instructions")]
    pub instructions: Option<Instructions>,
    /// The other fields.
    #[serde(flatten)]
    #[schemars(skip)]
    pub more: Map<String, Value>,
}

/// One original in a list. It has more fields than these.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(inline)]
pub struct OriginalRow {
    /// The original.
    pub id: OriginalId,
    /// Its place in the list.
    pub sequence: i64,
    /// The start of the person's words.
    pub preview: String,
    /// How far it went.
    pub phase: String,
    /// The turn it is bound to.
    pub local_turn: Option<i64>,
    /// The other fields.
    #[serde(flatten)]
    #[schemars(skip)]
    pub more: Map<String, Value>,
}

/// Result of `original.list`: the newest originals first. It has more fields
/// than these.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "originalPage")]
pub struct OriginalPage {
    /// The identity of this document.
    #[schemars(extend("const" = "telecodex.conversation-input-list/v1"))]
    pub schema: String,
    /// The conversation as it is now, for the next write.
    pub binding: Binding,
    /// The originals.
    pub items: Vec<OriginalRow>,
    /// Whether there is more in the direction of the read.
    pub more: bool,
    /// Where the instructions they name stand now.
    #[serde(default)]
    pub instructions: Instructions,
}

/// Result of `original.updates`: native reply and progress items associated
/// with one retained original, oldest first, at most eight. The same object is
/// returned by the HTTP route and by the owner-local `LocalClient`. An item is
/// an observation; it is not proof of completion or delivery.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "originalUpdates", deny_unknown_fields)]
pub struct OriginalUpdates {
    /// The identity of this document.
    #[schemars(extend("const" = "daimon.gateway-original-updates/v1"))]
    pub schema: String,
    /// The original.
    pub original: OriginalId,
    /// Its turn, once it has one.
    pub turn: Option<OriginalTurn>,
    /// What was said in it.
    #[schemars(length(max = 8))]
    pub items: Vec<OriginalUpdate>,
}

/// The turn of one original.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(inline, deny_unknown_fields)]
pub struct OriginalTurn {
    /// How it stands.
    pub status: String,
    /// When it ended.
    pub completed_at: Value,
}

/// One thing said in the turn of an original.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(inline, deny_unknown_fields)]
pub struct OriginalUpdate {
    /// Its identity.
    #[schemars(regex(pattern = "^native:[0-9]+$"))]
    pub source: String,
    /// Its text.
    pub text: String,
    /// The harness's thread.
    pub native_thread: Value,
    /// The harness's turn.
    pub native_turn: Value,
    /// The harness's item.
    pub item: Value,
    /// `commentary` or `final_answer`, when that is known.
    #[schemars(extend("enum" = ["commentary", "final_answer", null]))]
    pub phase: Option<String>,
    /// When it was observed.
    pub observed_at: Value,
}

/// The body of an answer that is not a success.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "failure")]
pub struct Failure {
    /// What happened: words for a person, or the fields that were not valid.
    pub detail: Value,
    /// A word for the client. `not_submitted`: the Gateway refused the original.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub code: Option<String>,
    /// Why it was not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub reason: Option<String>,
    /// False: this attempt wrote nothing. It does not say whether an earlier one
    /// with the same identity did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool")]
    pub submission_attempted: Option<bool>,
    /// Of `speech.read`: another voice can read it, if the person asks for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "bool")]
    pub backup_available: Option<bool>,
    /// Which one: the `speech_provider` to ask for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub backup_provider: Option<String>,
}

/// Body of `home.publish` and `home.set-visibility`. args is Home's own action
/// input; Home validates it and makes the access decision.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "homeToolInput", deny_unknown_fields)]
pub struct HomeToolInput {
    /// The revision it was decided on.
    #[schemars(length(min = 1, max = 128))]
    pub expected_revision: String,
    /// The identity of this action.
    #[schemars(regex(pattern = "^[A-Za-z0-9._:-]{1,128}$"))]
    pub idempotency_key: String,
    /// Home's own input.
    #[schemars(with = "HomeArgs")]
    pub args: Map<String, Value>,
}

/// What the contract says of Home's own input; it has more.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(inline)]
struct HomeArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<Surface>", extend("uniqueItems" = true))]
    hidden_on: Option<Vec<Surface>>,
}

/// The answer of a `home.*` operation: `home` for a read, `action` and
/// `result` for a write.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "homeResult", deny_unknown_fields,
    extend("oneOf" = [{"required": ["home"]}, {"required": ["action", "result"]}]))]
pub struct HomeResult {
    /// [`API`].
    #[schemars(extend("const" = API))]
    pub schema: String,
    /// True.
    #[schemars(extend("const" = true))]
    pub ok: bool,
    /// The topic whose being called.
    pub topic: Topic,
    /// The Home, on a read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Map<String, Value>")]
    pub home: Option<Map<String, Value>>,
    /// What was done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", extend("enum" = ["home.publish", "home.set-visibility"]))]
    pub action: Option<String>,
    /// What came of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Map<String, Value>")]
    pub result: Option<Map<String, Value>>,
}

/// A typed refusal of a `home.*` operation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "refusal", deny_unknown_fields)]
pub struct Refusal {
    /// [`API`].
    #[schemars(extend("const" = API))]
    pub schema: String,
    /// False.
    #[schemars(extend("const" = false))]
    pub ok: bool,
    /// Why, in one word.
    #[schemars(regex(pattern = "^[a-z_]{1,80}$"))]
    pub reason: String,
}
