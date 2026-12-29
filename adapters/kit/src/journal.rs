//! The adapter's own journal of one native session: what it exposed, what
//! the harness acknowledged and how each turn ended. It survives the worker
//! and is the evidence reported when the core reopens the session.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use daimon_core::contract::{RecoveredTurn, SteerAck};
use daimon_core::ids::{AttemptId, TurnId};
use daimon_core::model::{EarlyStop, RefusalReason, TurnResult};
use serde::{Deserialize, Serialize};

use crate::driver::BackgroundTask;

/// One attempt handed to the harness.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JAttempt {
    /// Attempt.
    pub attempt: AttemptId,
    /// The text written. Nothing reads it but an earlier version of the
    /// adapter, which takes a journal without it for a damaged one.
    pub text: String,
    /// Steered (true) or submitted.
    pub steer: bool,
    /// The harness's answer, once known.
    pub ack: Option<SteerAck>,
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

/// The journal.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Journal {
    /// Native session.
    pub native: String,
    /// Workspace.
    pub workspace: String,
    /// Turns, oldest first (bounded).
    pub turns: Vec<JTurn>,
    /// Test faults already used (once per original).
    pub faults: Vec<String>,
    /// A turn was running when the last adapter left.
    pub busy: Option<TurnId>,
    /// Texts written outside any turn, oldest first (bounded).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub late: Vec<JLate>,
    /// What the last worker left behind, with nobody there to be told.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cut: Vec<BackgroundTask>,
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

    /// The turns whose outcome, or a later text, the file at `path` does not
    /// have as this does; none for a text of no turn. An error where that
    /// cannot be told.
    pub fn unwritten(&self, path: &Path) -> std::io::Result<Vec<Option<TurnId>>> {
        let disk = Self::load(path)?.unwrap_or_default();
        let has = |t: &JTurn| {
            let mut there = disk.turns.iter();
            there.any(|d| d.turn == t.turn && d.outcome == t.outcome)
        };
        let ended = self.turns.iter().filter(|t| t.outcome.is_some());
        let ended = ended.filter(|t| !has(t)).map(|t| Some(t.turn.clone()));
        let told = |l: &JLate| disk.late.iter().any(|d| d.id == l.id);
        let late = self.late.iter().filter(|l| !told(l));
        Ok(ended.chain(late.map(|l| l.turn.clone())).collect())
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

    /// How many turns just before this one were refused, for quota or by a busy
    /// provider, once their prompt may have reached the harness. A continuation
    /// is passed over: it is written as given before it goes anywhere, and
    /// nothing here tells one that was refused from one that never left.
    pub fn refused_before(&self, turn: &TurnId) -> usize {
        let refused = |t: &&JTurn| {
            let reason = match &t.outcome {
                Some(TurnResult::RefusedBeforeWork { reason, .. }) => *reason,
                _ => return false,
            };
            t.given && matches!(reason, RefusalReason::Quota | RefusalReason::Busy)
        };
        let of_messages = |t: &&JTurn| t.attempts.iter().any(|a| !a.steer);
        let before = self.turns.iter().rev().skip_while(|t| &t.turn == turn);
        let before = before.filter(|t| of_messages(t) || !refused(t));
        before.take_while(refused).count()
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
