//! Where one message that the person gave stands now: `original.receipt`.
//!
//! It is read from who has it at that moment, and never from the index, since
//! somebody may act on it. Four answers that nobody takes for one another: it is
//! here, it is of another person, it is not here, and it is not known.

use std::path::Path;

use daimon_client::v1::{OriginalId, OriginalReceipt};
use daimon_core::model::{Author, Original, Turn, TurnResult, TurnState};
use daimon_engine_flag::FlagStore;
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
    /// Nobody has it.
    Nowhere,
}

/// What is known of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Here {
    topic: Option<String>,
    conversation: String,
    text: String,
    phase: String,
    turn: Option<(String, &'static str)>,
}

/// Looks for it: in the journal, where it is written first and which says whose
/// it is, and if it is not there any more, in each core.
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
    let dedup = format!("web:{}", id.0);
    // Without its file it would be read as an empty one.
    if !journal.exists() {
        return Err(unknown("there is no journal".into()));
    }
    let journal = FlagStore::read_only(journal).and_then(|s| s.journaled(&dedup));
    let item = journal.map_err(|e| unknown(e.to_string()))?.pop();
    if let Some(item) = item {
        let its = item.conversation.as_str();
        let of = all.iter().find(|c| c.id == its);
        if let Some(of) = of
            && let Some(original) = cores.original(of, &dedup).map_err(unknown)?
        {
            return here(config, of, cores, &original);
        }
        // It is there, and no engine took it yet.
        let author = &item.payload["author"];
        let author = author
            .as_str()
            .map_or_else(|| author.to_string(), str::to_owned);
        if author != config.person {
            return Ok(Stands::Foreign);
        }
        return Ok(Stands::Here(Box::new(Here {
            topic: of.and_then(|c| c.topic.clone()),
            conversation: its.to_owned(),
            text: (item.payload["text"].as_str().unwrap_or_default()).to_owned(),
            phase: "journaled".into(),
            turn: None,
        })));
    }
    for of in all {
        if let Some(original) = cores.original(of, &dedup).map_err(unknown)? {
            return here(config, of, cores, &original);
        }
    }
    Ok(Stands::Nowhere)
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
        text: words::of_original(original, None).unwrap_or_default(),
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
    /// As the contract says it. Its turn is of the new core, whose name is no
    /// number: it goes in `turn`.
    pub(crate) fn receipt(self, config: &Config, id: OriginalId) -> OriginalReceipt {
        let more = json!({
            "binding": binding(config), "engine": "new",
            "topic": self.topic, "conversation": self.conversation,
            "sha256": sha256(&self.text),
            "turn": self.turn.map(|(id, state)| json!({"id": id, "state": state})),
        });
        let more: Map<String, Value> = more.as_object().cloned().unwrap_or_default();
        OriginalReceipt {
            schema: "telecodex.conversation-input/v1".into(),
            id,
            text: self.text,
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
