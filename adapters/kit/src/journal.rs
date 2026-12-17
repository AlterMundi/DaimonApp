//! The adapter's own journal of one native session: what it exposed, what
//! the harness acknowledged and how each turn ended. It survives the worker
//! and is the evidence reported when the core reopens the session.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use daimon_core::contract::{RecoveredTurn, SteerAck};
use daimon_core::ids::{AttemptId, TurnId};
use daimon_core::model::{EarlyStop, TurnResult};
use serde::{Deserialize, Serialize};

/// One attempt handed to the harness.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JAttempt {
    /// Attempt.
    pub attempt: AttemptId,
    /// The text written (for matching echoes and native history).
    pub text: String,
    /// Steered (true) or submitted.
    pub steer: bool,
    /// The harness's answer, once known.
    pub ack: Option<SteerAck>,
    /// The native history's position when it was written: evidence for it
    /// must come after this point. None: the position was unknown (history
    /// unreadable), so no native entry can be attributed to it.
    #[serde(default)]
    pub anchor: Option<u64>,
    /// The identifiable native entry the anchor stands after, where the
    /// history has one (see `Backend::anchor_id`).
    #[serde(default)]
    pub anchor_id: Option<String>,
}

/// For a turn written before `JTurn::given`.
const fn yes() -> bool {
    true
}

/// One turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JTurn {
    /// Turn.
    pub turn: TurnId,
    /// Attempts.
    pub attempts: Vec<JAttempt>,
    /// The outcome, once known.
    pub outcome: Option<TurnResult>,
    /// Its prompt may have reached the harness.
    #[serde(default = "yes")]
    pub given: bool,
    /// The outcome was never sent to the core.
    pub unreported: bool,
    /// The harness stopped the completed outcome early (#1637).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_early: Option<EarlyStop>,
}

impl JTurn {
    fn taken(&self) -> bool {
        let mut attempts = self.attempts.iter();
        attempts.any(|a| a.ack == Some(SteerAck::Incorporated))
    }
}

/// A text the native session wrote outside any turn (#1680), kept so that a
/// core that missed it gets it at the next open.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JLate {
    /// Its id for the core.
    pub id: String,
    /// The turn that started the work, when known.
    pub turn: Option<TurnId>,
    /// Text.
    pub text: String,
}

/// What a person typed in the harness (its record has it), kept so that a core
/// that missed it gets it at the next open.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JTyped {
    /// The record's own name for it, the same for every worker that reads it.
    pub id: String,
    /// Text.
    pub text: String,
    /// The harness was ended before it answered.
    pub cut: bool,
    /// It was written to a core that was there.
    #[serde(default)]
    pub told: bool,
}

/// The journal.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Journal {
    /// Native session.
    pub native: String,
    /// Workspace.
    pub workspace: String,
    /// Native transcript, where the harness keeps one.
    pub transcript: Option<String>,
    /// Turns, oldest first (bounded).
    pub turns: Vec<JTurn>,
    /// The goal revision the repeats count for.
    #[serde(default)]
    pub counted_revision: u64,
    /// The last continuation's answer (normalized; it may be empty), if one
    /// ran since the last input or work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_answer: Option<String>,
    /// How many continuations in a row repeated it.
    #[serde(default)]
    pub repeats: u32,
    /// The goal revision the brake stopped, if any.
    #[serde(default)]
    pub braked: Option<u64>,
    /// Test faults already used (once per original).
    pub faults: Vec<String>,
    /// A turn was running when the last adapter left.
    pub busy: Option<TurnId>,
    /// The last point of the native record where nothing ran and all before it
    /// was told (see `Backend::rest`): the next worker reads from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rest: Option<String>,
    /// The prompts given to the harness since, byte for byte.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub given: Vec<String>,
    /// What people typed in the harness, oldest first (those told are bounded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typed: Vec<JTyped>,
    /// Texts written outside any turn, oldest first (bounded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub late: Vec<JLate>,
}

const KEEP_TURNS: usize = 64;
const KEEP_LATE: usize = 64;

/// A file name for a native session.
pub fn safe(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl Journal {
    /// The journal's path.
    pub fn path(state_dir: &Path, native: &str) -> PathBuf {
        state_dir.join(format!("adapter-{}.json", safe(native)))
    }

    /// Loads a journal, if any. One that cannot be read, or not understood, is
    /// not one that is not there: it is an error, and stays as it is.
    pub fn load(path: &Path) -> std::io::Result<Option<Self>> {
        match std::fs::read(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            body => Ok(Some(serde_json::from_slice(&body?)?)),
        }
    }

    /// Writes the journal atomically, and returns once it is on the disk: it
    /// is the evidence of what the harness may have been given.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("tmp");
        let body = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let mut file = File::create(&tmp)?;
        file.write_all(&body)?;
        file.sync_data()?;
        std::fs::rename(&tmp, path)?;
        path.parent()
            .map_or(Ok(()), |dir| File::open(dir)?.sync_all())
    }

    /// The turn's record.
    pub fn turn(&mut self, id: &TurnId) -> Option<&mut JTurn> {
        self.turns.iter_mut().find(|t| &t.turn == id)
    }

    /// The harness showed that it took a turn of this session. What may have
    /// been given to it shows nothing.
    pub fn taken(&self) -> bool {
        self.turns.iter().any(JTurn::taken)
    }

    /// Adds a turn. The oldest goes, unless it is the only one that the
    /// harness showed that it took.
    pub fn push(&mut self, t: JTurn) {
        self.turns.push(t);
        while self.turns.len() > KEEP_TURNS {
            let (first, rest) = (&self.turns[0], &self.turns[1..]);
            let only = first.taken() && !rest.iter().any(JTurn::taken);
            self.turns.remove(usize::from(only));
        }
    }

    /// Adds a late text.
    pub fn push_late(&mut self, l: JLate) {
        self.late.push(l);
        let cut = self.late.len().saturating_sub(KEEP_LATE);
        self.late.drain(..cut);
    }

    /// Adds what a person typed, once.
    pub fn push_typed(&mut self, t: JTyped) {
        if self.typed.iter().all(|known| known.id != t.id) {
            self.typed.push(t);
        }
        let mut cut = self.typed.len().saturating_sub(KEEP_LATE);
        self.typed.retain(|t| {
            let drop = t.told && cut > 0;
            cut -= usize::from(drop);
            !drop
        });
    }

    /// Tells what people typed, again at each open (the core keeps each once).
    /// Whether some of it was told for the first time.
    pub fn tell_typed(&mut self, tell: fn(&JTyped) -> bool) -> bool {
        let mut first = false;
        for t in &mut self.typed {
            if tell(t) {
                first |= !std::mem::replace(&mut t.told, true);
            }
        }
        first
    }

    /// Evidence for one turn.
    pub fn evidence(t: &JTurn) -> RecoveredTurn {
        RecoveredTurn {
            turn: t.turn.clone(),
            attempts: t
                .attempts
                .iter()
                .filter_map(|a| a.ack.map(|ack| (a.attempt.clone(), ack)))
                .collect(),
            outcome: t.outcome.clone(),
            stopped_early: t.stopped_early.clone(),
            // A steer is written here before the harness gets it.
            given: Some(
                t.attempts
                    .iter()
                    .filter(|a| a.steer || t.given)
                    .map(|a| a.attempt.clone())
                    .collect(),
            ),
        }
    }
}
