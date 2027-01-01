//! Where one message that the person gave stands now: `original.receipt`.
//!
//! It is read from who has it at that moment, and never from the index, since
//! somebody may act on it. Four answers that nobody takes for one another: it is
//! here, it is of another person, it is not here, and it is not known. Whether
//! all that is there under its identity is one thing, and whose, is what
//! `daimon_engine_flag` says to who gives one too; the order in which things are
//! found decides nothing.

use std::path::Path;

use daimon_client::v1::{OriginalId, OriginalReceipt};
use daimon_core::model::{Author, Original, Turn, TurnResult, TurnState};
use daimon_engine_flag::{FlagStore, author, one};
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
    /// None: it is here, and its words are not kept any more.
    text: Option<String>,
    phase: String,
    turn: Option<(String, &'static str)>,
}

/// Looks for it: in the journal, where it is written first and which says whose
/// it is and where it went, and if that says nothing of it, in each core.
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
    let journal = FlagStore::read_only(journal)
        .and_then(|s| Ok((s.known(&dedup)?, s.with_identity(&dedup)?)));
    let (given, items) = journal.map_err(|e| unknown(e.to_string()))?;
    let item = one(&items).map_err(|_| unknown("more than one thing has its identity".into()))?;
    let went = (given.as_ref().map(|g| g.conversation.as_str()))
        .or_else(|| item.map(|i| i.conversation.as_str()));
    let Some(went) = went else {
        let mut found = None;
        for of in all {
            let Some(original) = cores.original(of, &dedup).map_err(unknown)? else {
                continue;
            };
            if found.replace((of, original)).is_some() {
                return Err(unknown("more than one conversation has it".into()));
            }
        }
        return match found {
            Some((of, original)) => here(config, of, cores, &original),
            None => Ok(Stands::Nowhere),
        };
    };
    let of = all.iter().find(|c| c.id == went);
    if let Some(of) = of
        && let Some(original) = cores.original(of, &dedup).map_err(unknown)?
    {
        return here(config, of, cores, &original);
    }
    // It is there, and no engine has it: none took it yet, or it was an order,
    // which none keeps.
    let whose = (given.as_ref().map(|g| g.person.clone())).or_else(|| author(item?));
    match whose {
        None => return Err(unknown("it does not say whose it is".into())),
        Some(whose) if whose != config.person => return Ok(Stands::Foreign),
        Some(_) => {}
    }
    let text = item.and_then(|i| {
        let wrote = [&i.payload["typed"], &i.payload["text"]];
        wrote.into_iter().find_map(Value::as_str)
    });
    Ok(Stands::Here(Box::new(Here {
        topic: of.and_then(|c| c.topic.clone()),
        conversation: went.to_owned(),
        text: text.map(str::to_owned),
        phase: "journaled".into(),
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
