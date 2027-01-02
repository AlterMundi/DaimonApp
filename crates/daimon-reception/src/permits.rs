//! What may be done here now, and who decides it: one answer, for every path
//! that reads, writes, announces or hands something over ([`Authority::may`]).
//!
//! An app of a person can what they can, and no more. What that is, the Home says
//! for this application, in the same settings that the dashboard reads: which Home
//! and which application it is, who the person is there, what its shared sign-in
//! gives (`[shared_auth]`), and, in the settings of the Gateway that those name,
//! who the paired person is and that they are let in. All of it is read with each
//! thing that is asked: whatever changes there, changes here at once, with no need
//! to accept the device again. What is not said there is not given.

use std::path::{Path, PathBuf};

use daimon_client::v1::operation;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::Unknown;
use crate::grants::sha256;

/// What is asked to be done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// See what is said in the conversation, and what came of each message.
    See,
    /// Open a file of an answer.
    OpenFile,
    /// See what is wrong.
    SeeAlerts,
    /// See the conversations that there are.
    SeeTopics,
    /// Put one of them away, or bring it back.
    Archive,
    /// Write, to the general conversation or to the one that the words choose.
    Write,
    /// Write to one that they chose in the app.
    WriteTo,
    /// Leave a file that a message will name.
    Attach,
    /// Hear a part of what was said.
    Listen,
}

impl Act {
    /// The one that an operation of the contract is, where it may be one of more,
    /// the one that needs least.
    pub(crate) fn of(name: &str) -> Self {
        match name {
            operation::FILE_READ => Self::OpenFile,
            operation::ALERT_LIST => Self::SeeAlerts,
            operation::TOPIC_LIST => Self::SeeTopics,
            operation::TOPIC_ARCHIVE => Self::Archive,
            operation::ORIGINAL_SUBMIT | operation::VOICE_SUBMIT | operation::LIVE_WRITE => {
                Self::Write
            }
            operation::FILE_UPLOAD => Self::Attach,
            operation::SPEECH_READ | operation::VOICE_SAMPLE | operation::VOICE_CHOOSE => {
                Self::Listen
            }
            _ => Self::See,
        }
    }

    /// Whether it changes something, or costs: an app says with it that it is
    /// itself who asks.
    pub(crate) fn is_told(self) -> bool {
        !matches!(
            self,
            Self::See | Self::OpenFile | Self::SeeAlerts | Self::SeeTopics
        )
    }
}

/// What the shared sign-in gives beside the conversation itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gives {
    /// The files of an answer.
    pub files: bool,
    /// What is wrong.
    pub alerts: bool,
    /// The conversations: to see them, and to do something in one of them.
    pub topics: bool,
}

/// Whose Home it is now, which application, who the person is, and what they can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authority {
    /// The address of the Home.
    pub origin: String,
    /// The application, as the Home has it registered.
    pub binding: String,
    /// The person, as the Home names them.
    pub human_ref: String,
    /// The number of the person.
    pub person: i64,
    /// What its sign-in gives.
    pub gives: Gives,
}

impl Authority {
    /// Whether it may be done now. This is the only place where it is decided.
    #[must_use]
    pub fn may(&self, what: Act) -> bool {
        let Gives {
            files,
            alerts,
            topics,
        } = self.gives;
        match what {
            Act::See | Act::Write | Act::Attach => true,
            Act::OpenFile => files,
            Act::SeeAlerts => alerts,
            // Each one reaches into a conversation that is named.
            Act::SeeTopics | Act::Archive | Act::WriteTo | Act::Listen => topics,
        }
    }

    /// What a device was accepted for: the same words as the dashboard
    /// (`HomeAuth.authority`).
    pub(crate) fn digest(&self) -> String {
        let of = json!([
            "app",
            self.origin,
            self.binding,
            self.human_ref,
            self.person
        ]);
        sha256(of.to_string())
    }
}

/// Where it is said: the settings of the application, as the dashboard has them.
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct Permits(pub PathBuf);

/// Of those settings, what is read here.
#[derive(Deserialize)]
struct Settings {
    origin: String,
    #[serde(default)]
    prefix: Option<String>,
    #[serde(default)]
    application_id: Option<String>,
    receiver_config: PathBuf,
    #[serde(default)]
    shared_auth: Option<Shared>,
}

#[derive(Deserialize)]
#[allow(clippy::struct_excessive_bools)]
struct Shared {
    #[serde(default)]
    enabled: bool,
    home_origin: String,
    #[serde(default)]
    human_ref: Option<String>,
    #[serde(default)]
    artifact_access: bool,
    #[serde(default)]
    alerts_access: bool,
    #[serde(default)]
    workspace_access: bool,
}

/// Of the settings of the Gateway.
#[derive(Deserialize)]
struct Receiver {
    /// Who it lets in when it starts.
    #[serde(default)]
    startup_admin_ids: Vec<i64>,
    session_control: Paired,
}

#[derive(Deserialize)]
struct Paired {
    human_id: i64,
}

impl Permits {
    /// How it is now, for this person. [`Unknown::Nobody`]: they are not the
    /// paired person, or are not let in, or no shared sign-in gives anything.
    pub fn now(&self, person: i64) -> Result<Authority, Unknown> {
        let said: Settings = read(&self.0)?;
        let Some(shared) = said.shared_auth.filter(|s| s.enabled) else {
            return Err(Unknown::Nobody);
        };
        let receiver: Receiver = read(&said.receiver_config)?;
        let paired = receiver.session_control.human_id == person;
        if !paired || !receiver.startup_admin_ids.contains(&person) {
            return Err(Unknown::Nobody);
        }
        let prefix = said.prefix.as_deref().unwrap_or("/sessions");
        let mut binding = format!("{}{prefix}", said.origin);
        // One with an identity of its own names its person, who is not worked out.
        let human_ref = match (said.application_id, shared.human_ref) {
            (Some(id), Some(of)) => {
                binding = format!("{binding}:{id}:{of}");
                of
            }
            (Some(_), None) => return Err(Unknown::Nobody),
            (None, of) => of.unwrap_or_else(|| format!("human:telegram:{person}")),
        };
        Ok(Authority {
            origin: shared.home_origin,
            binding,
            human_ref,
            person,
            gives: Gives {
                files: shared.artifact_access,
                alerts: shared.alerts_access,
                topics: shared.workspace_access,
            },
        })
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T, Unknown> {
    let wrong = |e: &dyn std::fmt::Display| {
        Unknown::Now(format!("what is allowed: {}: {e}", path.display()))
    };
    let said = std::fs::read_to_string(path).map_err(|e| wrong(&e))?;
    // Its words are not told: there may be a secret beside them.
    toml::from_str(&said).map_err(|e| wrong(&e.message()))
}

#[cfg(test)]
#[path = "../tests/unit/permits.rs"]
pub(crate) mod tests;
