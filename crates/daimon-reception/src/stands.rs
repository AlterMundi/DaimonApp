//! Where one message that the person gave stands now: `original.receipt`.
//!
//! It is read from who has it at that moment, and never from the index, since
//! somebody may act on it. Only what a door gave is told (`FlagStore::known`): it
//! is here, or it is of another person. Of any other, also one that came by the
//! Gateway, this door says that it does not know whether it arrived: neither that
//! it did, nor that there is no such message.

use std::path::Path;

use daimon_client::v1::{OriginalId, OriginalReceipt};
use daimon_core::model::{Author, Original, Turn, TurnResult, TurnState};
use daimon_engine_flag::{FlagError, FlagStore, identity};
use daimon_stream::{Conversation, words};
use serde_json::{Map, Value, json};

use crate::cores::{Cores, Lacks};
use crate::give::{binding, is_id};
use crate::grants::sha256;
use crate::{Config, Refusal};

/// Who it is of is not who asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stands {
    /// It is here.
    Here(Box<Here>),
    /// It is here, and another person wrote it.
    Foreign,
    /// No door gave it: whether it arrived is not known here.
    NotKnown,
}

/// No engine has it yet.
const JOURNALED: &str = "journaled";

/// What is known of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Here {
    topic: Option<String>,
    conversation: String,
    /// None: it is here, and its words are not kept any more.
    text: Option<String>,
    /// What they said aloud in it, once its conversation has it.
    said: Option<String>,
    phase: String,
    turn: Option<(String, &'static str)>,
}

/// Looks for it: whose it is and where it went, as it was given, and how far it is,
/// in the core of that conversation.
pub(crate) fn stands(
    config: &Config,
    journal: &Path,
    all: &[Conversation],
    cores: &mut Cores,
    id: &OriginalId,
) -> Result<Stands, Refusal> {
    if !is_id(&id.0) {
        return Err(Refusal::Invalid);
    }
    let unknown = |e: String| Refusal::Unavailable(format!("where a message stands: {e}"));
    let dedup = identity(&id.0);
    // Without its file it would be read as an empty one.
    if !journal.exists() {
        return Err(unknown("there is no journal".into()));
    }
    let read = || {
        let journal = FlagStore::read_only(journal)?;
        // Of one that no door gave nothing else is looked at.
        let Some(given) = journal.known(&dedup)? else {
            return Ok(None);
        };
        Ok(Some((given, journal.with_identity(&dedup)?)))
    };
    let read = read().map_err(|e: FlagError| unknown(e.to_string()))?;
    let Some((given, items)) = read else {
        return Ok(Stands::NotKnown);
    };
    if given.person != config.person {
        return Ok(Stands::Foreign);
    }
    let of = all.iter().find(|c| c.id == given.conversation);
    if let Some(of) = of
        && let Some(original) = cores.original(of, &id.0).map_err(unknown)?
    {
        return here(config, of, cores, &original);
    }
    // No engine has it: none took it yet, or it was an order, which none keeps.
    let item = (items.iter()).find(|i| i.conversation.as_str() == given.conversation);
    let text = item.and_then(|i| {
        let wrote = [&i.payload["typed"], &i.payload["text"]];
        wrote.into_iter().find_map(Value::as_str)
    });
    Ok(Stands::Here(Box::new(Here {
        topic: of.and_then(|c| c.topic.clone()),
        conversation: given.conversation,
        text: text.map(str::to_owned),
        said: None,
        phase: JOURNALED.into(),
        turn: None,
    })))
}

fn here(
    config: &Config,
    of: &Conversation,
    cores: &mut Cores,
    original: &Original,
) -> Result<Stands, Refusal> {
    if !matches!(&original.author, Author::Human { id } if id.0 == config.person) {
        return Ok(Stands::Foreign);
    }
    let turn = match original.attempts.last() {
        None => None,
        Some(attempt) => match cores.turn(of, &attempt.0) {
            Ok(turn) => Some((turn.id.0.clone(), state(&turn))),
            // Its turn is no longer kept: how far it went is.
            Err(Lacks::Gone) => None,
            Err(Lacks::Now(why)) => return Err(Refusal::Unavailable(why)),
        },
    };
    let phase = json!(original.phase)["phase"].as_str().map(str::to_owned);
    Ok(Stands::Here(Box::new(Here {
        topic: of.topic.clone(),
        conversation: of.id.clone(),
        text: words::of_original(original, None),
        said: Some(words::said(original).trim().to_owned()),
        phase: phase.unwrap_or_default(),
        turn,
    })))
}

/// Whether it works, or how it ended.
fn state(turn: &Turn) -> &'static str {
    match &turn.state {
        TurnState::Preparing | TurnState::Running | TurnState::Recovering => "running",
        TurnState::Withdrawn => "not_started",
        TurnState::Finished { result, .. } => match result {
            TurnResult::Completed { .. } => "completed",
            TurnResult::RefusedBeforeWork { .. } => "failed",
            TurnResult::Interrupted { .. } => "interrupted",
            TurnResult::Uncertain => "uncertain",
        },
    }
}

impl Here {
    /// The words of its recording, and not what was written beside it: None while they are
    /// not known, and none of them once its conversation has it without.
    pub(crate) fn words(&self) -> Option<&str> {
        self.said.as_deref()
    }

    /// As the contract says it. Its turn is of the new core, whose name is no
    /// number: it goes in `turn`.
    pub(crate) fn receipt(self, config: &Config, id: OriginalId) -> OriginalReceipt {
        let more = json!({
            "binding": binding(config), "engine": "new",
            "topic": self.topic, "conversation": self.conversation,
            "sha256": self.text.as_deref().map(sha256),
            "turn": self.turn.map(|(id, state)| json!({"id": id, "state": state})),
        });
        let more: Map<String, Value> = more.as_object().cloned().unwrap_or_default();
        OriginalReceipt {
            schema: "telecodex.conversation-input/v1".into(),
            id,
            text: self.text.unwrap_or_default(),
            phase: self.phase,
            local_turn: None,
            new_input: false,
            instructions: None,
            more,
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/stands.rs"]
mod tests;
