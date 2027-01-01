//! What holds the conversations of this host (#1998), by the row that each
//! entry keeps in the store that all share while its own is held
//! (`daimon_engine_flag::HoldRow`). This one writes its row when that changes,
//! also as it starts; its core asks for that of whom it asks; and `/pending`
//! of the general conversation lists them all. Nothing here lifts anything.

use std::sync::Arc;

use daimon_core::Core;
use daimon_core::engine::{HoldKind, Holding, HoldingSeen};
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_engine_flag::{ConversationKey, HoldRow, HoldSaid};
use serde_json::Value;

use crate::{Config, Flag, call, ledger, role};

/// The last that this process wrote; `None`: nothing yet.
pub(crate) type Said = Option<Option<HoldSaid>>;

/// One pass: what holds this conversation now, written where it changed.
pub(crate) fn pass(handle: &HostHandle, config: &Config, flag: &Flag, said: &mut Said) {
    let conv = ConversationId::new(&config.conversation.id);
    let Some(now) = call(handle, move |core, _| core.holding(&conv)) else {
        return;
    };
    let now = now.map(row);
    if said.as_ref() == Some(&now) {
        return;
    }
    let key = ConversationKey::new(&config.conversation.id);
    match flag.with(|s| s.say_hold(&key, now.as_ref())) {
        Some(Ok(())) => *said = Some(now),
        failed => eprintln!("daimon-entry: what holds it was not written: {failed:?}"),
    }
}

fn row(h: Holding) -> HoldSaid {
    let kind = serde_json::to_value(h.kind).unwrap_or_default();
    HoldSaid {
        kind: kind.as_str().unwrap_or_default().into(),
        since: h.since.0,
        lifts: h.lifts,
        waiting: h.waiting,
    }
}

/// What a row says; `None`: a kind of another release.
fn read(said: &HoldSaid) -> Option<Holding> {
    let kind: HoldKind = serde_json::from_value(Value::from(said.kind.as_str())).ok()?;
    Some(Holding {
        kind,
        since: Timestamp(said.since),
        lifts: said.lifts.clone(),
        waiting: said.waiting,
    })
}

/// Before the core is served: whom it asks what holds another conversation.
pub(crate) fn before_serving(core: &mut Core, flag: &Arc<Flag>) {
    let asked = flag.clone();
    core.ask_holdings(Box::new(move |to| seen(&asked, to)));
}

/// What the conversation of this name says of itself. One that the store does
/// not name is the old engine's, which says nothing.
fn seen(flag: &Flag, to: &ConversationId) -> HoldingSeen {
    let row = flag.with(|s| {
        let Some((key, _)) = s.conversation_named(to.as_str())? else {
            return Ok(None);
        };
        Ok::<_, daimon_engine_flag::FlagError>(
            s.holds()?.into_iter().find(|h| h.conversation == key),
        )
    });
    match row {
        Some(Ok(None)) => HoldingSeen::Nothing,
        Some(Ok(Some(row))) => (read(&row.said).filter(|_| row.current))
            .map_or(HoldingSeen::NotKnown, HoldingSeen::Held),
        failed => {
            eprintln!("daimon-entry: what holds {to} could not be read: {failed:?}");
            HoldingSeen::NotKnown
        }
    }
}

/// The other conversations that are held, a line each, for `/pending`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Elsewhere {
    /// Those that wait for the person.
    pub theirs: Vec<String>,
    /// Those that need nothing of them, or of which it is not known.
    pub ours: Vec<String>,
}

/// What the general conversation lists; any other, nothing.
pub(crate) fn elsewhere(config: &Config) -> Elsewhere {
    let general = matches!(&config.role, Some(r) if r.name == role::Name::General);
    let Some(flag) = ledger::installed().filter(|_| general) else {
        return Elsewhere::default();
    };
    match flag.with(|s| s.holds()) {
        Some(Ok(rows)) => listed(&rows, &config.conversation.id),
        failed => {
            eprintln!("daimon-entry: what is held could not be read: {failed:?}");
            Elsewhere {
                ours: vec!["- Which conversations are held is not known now.".into()],
                ..Elsewhere::default()
            }
        }
    }
}

/// A Stop and the loop brake wait for the person, as in their own `/pending`;
/// one held for its failed turns tries by itself.
fn listed(rows: &[HoldRow], home: &str) -> Elsewhere {
    let mut all = Elsewhere::default();
    for row in rows.iter().filter(|r| r.conversation.as_str() != home) {
        let name = row.name.trim_start_matches('#');
        match read(&row.said) {
            Some(h) if row.current => {
                let line = format!(
                    "- #{name} is {}. Requests that wait there: {}. {}",
                    h.told(),
                    h.waiting,
                    h.lifts
                );
                match h.kind {
                    HoldKind::Stop | HoldKind::LoopBrake => all.theirs.push(line),
                    HoldKind::FailedTurns => all.ours.push(line),
                }
            }
            _ => (all.ours).push(format!("- #{name}: whether it is held is not known now.")),
        }
    }
    all
}

#[cfg(test)]
#[path = "../tests/unit/holds.rs"]
mod tests;
