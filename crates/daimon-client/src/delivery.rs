//! What a client owes the person (`delivery.*`): the documents of the owing
//! half of the API. One receiver for each client takes the items in order,
//! shows them as it can, and says what became of each one.
//!
//! An item says what is shown, never how. It names nothing by the client's own
//! names except what the client itself gave: a `receipt`, an original, a place.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Why a run is given nothing more: a later run of its client has its place.
pub const REPLACED: &str = "replaced";
/// Why a run is given nothing: the Gateway does not know it. It opens again.
pub const NOT_OPEN: &str = "not_open";

/// Names of the operations.
pub mod operation {
    /// The receiver says who it is and what it can show.
    pub const OPEN: &str = "delivery.open";
    /// The next item for it.
    pub const NEXT: &str = "delivery.next";
    /// What became of one.
    pub const RECEIPT: &str = "delivery.receipt";
    /// The receiver takes no more, and answered for all it had.
    pub const CLOSE: &str = "delivery.close";
}

/// What a conversation says. The first four create something the person sees
/// once, so they are owed. The others are the state of something that exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schemars(rename = "said")]
pub enum Said {
    /// A text.
    Message(Message),
    /// A file.
    File(File),
    /// A new place for a conversation. Its receipt is the place's name.
    PlaceNew {
        /// Its title.
        title: String,
    },
    /// What a person asked to change of the conversation's place.
    PlaceChange {
        /// Its title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Its icon, by the client's name for it. Empty: none of its own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
    },
    /// What a message says now.
    Live {
        /// The receipt of that message.
        receipt: String,
        /// Its whole text. `None`: it is there no more.
        words: Option<Words>,
    },
    /// How far one of the person's messages went.
    Stage {
        /// The client's name for that message.
        original: String,
        /// How far.
        stage: Stage,
    },
    /// The conversation works now.
    Working,
}

impl Said {
    /// Every kind, by its name.
    pub const KINDS: [&str; 7] = [
        "message",
        "file",
        "place_new",
        "place_change",
        "live",
        "stage",
        "working",
    ];

    /// The name of this one.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Message(_) => "message",
            Self::File(_) => "file",
            Self::PlaceNew { .. } => "place_new",
            Self::PlaceChange { .. } => "place_change",
            Self::Live { .. } => "live",
            Self::Stage { .. } => "stage",
            Self::Working => "working",
        }
    }
}

/// A text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "saidMessage")]
pub struct Message {
    /// Its words.
    pub words: Words,
    /// The client's name for the message it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<String>,
    /// It is shown and does not call the person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// What it offers to choose, in rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Vec<Choice>>,
}

/// The words of a text, with no markup of any client, and how they read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "saidWords")]
pub struct Words {
    /// All of them.
    pub text: String,
    /// The texts it is made of, in order: one has no mark of another's. What
    /// is after the last one is as it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made_of: Vec<Stretch>,
}

/// One of the texts that a text is made of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "saidStretch")]
pub struct Stretch {
    /// Where it ends, in bytes of the whole.
    pub end: usize,
    /// How it reads.
    pub reads: Reads,
}

/// How a text reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "saidReads")]
pub enum Reads {
    /// As it is.
    AsItIs,
    /// A daimon's markdown, and which part of a longer text it is.
    Markdown(Part),
    /// Who wrote what follows, and from where.
    Heading,
}

/// What a part of a longer text cannot say of itself, of its marks. The
/// default is a whole text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "saidPart")]
pub struct Part {
    /// The line that opened the block of code it begins in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
    /// The backticks of the longest line after it that may close a block.
    #[serde(default)]
    pub closes: usize,
    /// Its first line began in the part before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub begun: bool,
    /// Its last line goes on in the part after.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goes_on: bool,
}

/// One thing the person can choose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "choice")]
pub struct Choice {
    /// What it says.
    pub label: String,
    /// What the client gives back when it is chosen.
    pub value: String,
}

/// A file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "saidFile")]
pub struct File {
    /// Its name.
    pub name: String,
    /// Its media type.
    pub media_type: String,
    /// Its size.
    pub bytes: u64,
    /// The SHA-256 of its bytes.
    pub sha256: String,
    /// The client's name for the message it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<String>,
}

/// How far a message of the person went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "stage")]
pub enum Stage {
    /// The conversation has it.
    Received,
    /// A turn works with it.
    Incorporated,
    /// It has its answer.
    Answered,
    /// It has none, and will not by itself.
    Failed,
    /// It waits: the conversation is stopped.
    Held,
    /// The person took it back: nothing is shown.
    Withdrawn,
}

/// What became of an item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
#[schemars(rename = "deliveryResult")]
pub enum Outcome {
    /// It is shown.
    Published {
        /// The client's name for what it shows. Empty where it has none.
        receipt: String,
    },
    /// Known not shown.
    Failed {
        /// What kind of failure.
        failure: Failed,
        /// Why, in the client's words.
        reason: String,
        /// The client takes nothing for this long, where it said so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_ms: Option<u64>,
    },
    /// It may be shown. An owed one is never given again by itself.
    Uncertain {
        /// Why it is not known.
        reason: String,
    },
}

/// Why something is known not to be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "deliveryFailure")]
pub enum Failed {
    /// Not now: the same one may go later.
    Later,
    /// What it changes is not there any more.
    Gone,
    /// The client does not take it, now or later.
    Refused,
}

/// Body of `delivery.open`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "deliveryOpen")]
pub struct Open {
    /// The client (`telegram`).
    pub client: String,
    /// This run of it: the latest one that says so is its receiver.
    pub run: String,
    /// The kinds of [`Said`] it shows.
    pub kinds: Vec<String>,
}

/// Body of `delivery.next`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "deliveryNext")]
pub struct Next {
    /// The client.
    pub client: String,
    /// This run of it.
    pub run: String,
    /// The numbers of all it has and has not answered for: one given to it that
    /// is not here never reached it, and is given again.
    pub in_hand: Vec<u64>,
    /// How long the answer may wait for an item.
    #[serde(default)]
    pub wait_ms: u64,
}

/// Body of `delivery.close`: what was given to this run and is not in its hand
/// is given to the next one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "deliveryClose")]
pub struct Close {
    /// The client.
    pub client: String,
    /// This run of it.
    pub run: String,
    /// The numbers of all it has and could not answer for.
    pub in_hand: Vec<u64>,
}

/// One item, as `delivery.next` gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "deliveryItem")]
pub struct Item {
    /// Its number, of this time alone: if it cannot be shown now and is given
    /// again later, it has another one.
    pub number: u64,
    /// The conversation that says it.
    pub conversation: String,
    /// Its id within the conversation, the same each time.
    pub id: String,
    /// Where in the client.
    pub place: String,
    /// Whether its receipt is waited for.
    pub answered: bool,
    /// What it says.
    pub said: Said,
    /// Where its bytes are, for a receiver on the same host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Body of `delivery.receipt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "deliveryReceipt")]
pub struct Receipt {
    /// The client.
    pub client: String,
    /// This run of it.
    pub run: String,
    /// The number of the item.
    pub number: u64,
    /// What became of it.
    pub outcome: Outcome,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_said_names_its_kind_and_reads_back() -> Result<(), serde_json::Error> {
        let file = File {
            name: "a.pdf".into(),
            media_type: "application/pdf".into(),
            bytes: 3,
            sha256: "0".repeat(64),
            answers: None,
        };
        let live = Said::Live {
            receipt: "9".into(),
            words: None,
        };
        let stage = Said::Stage {
            original: "7".into(),
            stage: Stage::Received,
        };
        let title = Some("new".to_owned());
        let all = [
            Said::Message(Message::default()),
            Said::File(file),
            Said::PlaceNew {
                title: "new".into(),
            },
            Said::PlaceChange { title, icon: None },
            live,
            stage,
            Said::Working,
        ];
        for (said, kind) in all.iter().zip(Said::KINDS) {
            let document = serde_json::to_value(said)?;
            assert_eq!((document["kind"].as_str(), said.kind()), (Some(kind), kind));
            assert_eq!(serde_json::from_value::<Said>(document)?, *said);
        }
        assert_eq!(
            serde_json::to_value(&all[0])?,
            json!({"kind": "message", "words": {"text": ""}})
        );
        Ok(())
    }
}
