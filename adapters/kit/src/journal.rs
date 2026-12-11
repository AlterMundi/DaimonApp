//! The adapter's own journal of one native session: what it exposed, what
//! the harness acknowledged and how each turn ended. It survives the worker
//! and is the evidence reported when the core reopens the session.

use std::fs::File;
use std::path::{Path, PathBuf};

use daimon_core::contract::{RecoveredTurn, SteerAck};
use daimon_core::ids::{AttemptId, TurnId};
use daimon_core::model::TurnResult;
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
}

/// One turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JTurn {
    /// Turn.
    pub turn: TurnId,
    /// The native turn id, where the harness has one.
    pub native: Option<String>,
    /// Attempts.
    pub attempts: Vec<JAttempt>,
    /// The outcome, once known.
    pub outcome: Option<TurnResult>,
    /// The outcome was never sent to the core.
    pub unreported: bool,
}

/// The journal.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Journal {
    /// Native session.
    pub native: String,
    /// Workspace.
    pub workspace: String,
    /// Continuity seed not yet written into the session.
    pub seed_pending: Option<String>,
    /// The standing identity was written into the session (prompt channel).
    pub identity_sent: bool,
    /// Native transcript, where the harness keeps one.
    pub transcript: Option<String>,
    /// Turns, oldest first (bounded).
    pub turns: Vec<JTurn>,
    /// Goal continuations granted for the current objective.
    pub continuations: u32,
    /// The objective the continuations count for.
    pub counted_objective: String,
    /// Test faults already used (once per original).
    pub faults: Vec<String>,
    /// A turn was running when the last adapter left.
    pub busy: Option<TurnId>,
}

const KEEP_TURNS: usize = 64;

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

    /// Loads a journal, if any.
    pub fn load(path: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    /// Writes the journal atomically.
    pub fn save(&self, path: &Path) {
        let tmp = path.with_extension("tmp");
        if let Ok(body) = serde_json::to_vec_pretty(self)
            && std::fs::write(&tmp, body).is_ok()
        {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    /// Takes the one-writer lock of a native session, waiting for a
    /// previous worker of the same session to finish.
    pub fn lock(state_dir: &Path, native: &str) -> Option<File> {
        let f = File::create(state_dir.join(format!("adapter-{}.lock", safe(native)))).ok()?;
        f.lock().ok()?;
        Some(f)
    }

    /// The turn's record.
    pub fn turn(&mut self, id: &TurnId) -> Option<&mut JTurn> {
        self.turns.iter_mut().find(|t| &t.turn == id)
    }

    /// Adds a turn.
    pub fn push(&mut self, t: JTurn) {
        self.turns.push(t);
        if self.turns.len() > KEEP_TURNS {
            let cut = self.turns.len() - KEEP_TURNS;
            self.turns.drain(..cut);
        }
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
        }
    }
}
