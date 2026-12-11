//! The handover of R2/R3 (core-spec §5.1, review B1).

use serde::{Deserialize, Serialize};

use crate::{ConversationKey, Engine, FlagError, Owner};

/// The steps of a handover, in order. Each one is recorded durably before
/// the next may be taken; a stop or a crash before [`Step::Flipped`] leaves
/// the conversation with its current owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// A hold is placed; from now on every ingress item is journaled and no
    /// engine takes journal items.
    Begun,
    /// The outgoing engine is at rest: no running turn, no submitting
    /// original, native goal continuation suppressed.
    AtRest,
    /// The adapter's evidence that an external writer yielded, or the
    /// adapter declares no external writer.
    WriterYielded,
    /// The outgoing engine exported the conversation's continuity bundle.
    Exported,
    /// The journal position up to which the outgoing engine received items
    /// is recorded.
    Positioned,
    /// The incoming engine imported the bundle (held, not running).
    Imported,
    /// Verify of the import against the bundle was clean.
    Verified,
    /// Owner and revision were changed by the conditional write.
    Flipped,
}

impl Step {
    pub(crate) const ORDER: [Step; 8] = [
        Step::Begun,
        Step::AtRest,
        Step::WriterYielded,
        Step::Exported,
        Step::Positioned,
        Step::Imported,
        Step::Verified,
        Step::Flipped,
    ];

    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Step::Begun => "begun",
            Step::AtRest => "at_rest",
            Step::WriterYielded => "writer_yielded",
            Step::Exported => "exported",
            Step::Positioned => "positioned",
            Step::Imported => "imported",
            Step::Verified => "verified",
            Step::Flipped => "flipped",
        }
    }

    pub(crate) fn parse(s: &str) -> Result<Self, FlagError> {
        Self::ORDER
            .into_iter()
            .find(|step| step.as_str() == s)
            .ok_or_else(|| FlagError::Corrupt(format!("unknown handover step {s}")))
    }

    /// The step that must be recorded before this one.
    pub fn previous(self) -> Option<Step> {
        let i = Self::ORDER.iter().position(|s| *s == self)?;
        i.checked_sub(1).map(|p| Self::ORDER[p])
    }
}

/// Evidence about a second writer of the native session (§6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "writer")]
pub enum WriterEvidence {
    /// The adapter does not declare `external_writer`: nobody else writes.
    NotDeclared,
    /// The adapter declares `external_writer` and proved that the writer
    /// yielded (a quiet console is not evidence).
    Yielded {
        /// The adapter's evidence, as it reported it.
        evidence: String,
    },
}

/// A handover in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handover {
    /// Its id.
    pub id: String,
    /// The conversation.
    pub conversation: ConversationKey,
    /// The engine that owns it now.
    pub from: Engine,
    /// The engine it moves to.
    pub to: Engine,
    /// The owner revision the conditional write expects.
    pub expected_revision: u64,
    /// The last recorded step.
    pub step: Step,
    /// The recorded journal position (from [`Step::Positioned`]).
    pub position: Option<u64>,
    /// The digest of the exported bundle (from [`Step::Exported`]).
    pub bundle: Option<String>,
    /// The external-writer evidence (from [`Step::WriterYielded`]).
    pub writer: Option<WriterEvidence>,
    /// The hold's lease: past it, the handover is an orphan and is aborted
    /// (§6.6), unless it already flipped.
    pub lease_until: u64,
    /// When it began.
    pub started_at: u64,
}

/// What a human stop did to the conversation's handover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum StopOutcome {
    /// A handover was in progress and is aborted; the conversation stays
    /// with its owner, which must also stop it.
    Aborted {
        /// The aborted handover.
        handover: Handover,
        /// The owner (unchanged).
        owner: Owner,
    },
    /// The handover had already committed its conditional write: the stop
    /// belongs to the new owner.
    AfterFlip {
        /// The owner (the incoming engine).
        owner: Owner,
    },
    /// No handover: the stop belongs to the owner.
    NoHandover {
        /// The owner.
        owner: Owner,
    },
}

impl StopOutcome {
    /// The engine that must stop the conversation now.
    pub fn owner(&self) -> Owner {
        match self {
            StopOutcome::Aborted { owner, .. }
            | StopOutcome::AfterFlip { owner }
            | StopOutcome::NoHandover { owner } => *owner,
        }
    }
}
