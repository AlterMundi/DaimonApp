//! Module records (#1823, heartbeat design §9.2): one bounded, versioned
//! record per (conversation, module), changed only by one conditional
//! atomic commit that may also admit one original and charge a rolling
//! budget.
//!
//! A module (the attention module) polls its sources outside the core and
//! outside any ownership admission. What it learned is written back in one
//! [`Core::commit_module`]: the record, the original it offers (if any) and
//! the budget charge are committed together, in one [`Core::run`], or not at
//! all. The commit is valid only while every expectation the poll started
//! under still holds: the record's revision, the conversation's ownership
//! epoch (injected by the entry from the engine flag's owner revision), the
//! module's configuration digest, its control generation and its pending
//! batch. A stale expectation is a typed refusal, and nothing is written.
//!
//! The record is a conversation document: a handover exports, verifies and
//! imports it with the conversation, and an import replaces the
//! destination's record of the same module.

use serde::{Deserialize, Serialize};

use super::Core;
use crate::engine::Incoming;
use crate::error::CoreError;
use crate::ids::{ConversationId, OriginalId, Timestamp};
use crate::model::ModuleRecord;

/// The largest record body, serialized.
pub const MODULE_RECORD_MAX_BYTES: usize = 256 * 1024;

/// Charges kept in a record's rolling window, whatever its limit.
const MAX_CHARGES: usize = 1024;

/// What a commit expects to find: all must hold, or it is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleExpect {
    /// The record's revision the poll read (0: no record yet).
    pub record_revision: u64,
    /// The ownership epoch the poll started under (the engine flag's owner
    /// revision of the conversation).
    pub ownership_epoch: u64,
    /// The configuration digest the poll ran with. Ignored for the first
    /// commit (no record yet), which must be state-only, expect no pending
    /// batch and control generation 0.
    pub config_digest: String,
    /// The control generation the poll ran under.
    pub control_generation: u64,
    /// The batch the poll saw pending, if any.
    pub pending_batch: Option<String>,
}

/// The record as the commit leaves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleSet {
    /// The configuration digest it is written under.
    pub config_digest: String,
    /// The control generation it is written under.
    pub control_generation: u64,
    /// The batch pending after the commit, if any.
    pub pending_batch: Option<String>,
    /// The module's own state (cursors, backlog, controls, health), at most
    /// [`MODULE_RECORD_MAX_BYTES`] serialized.
    pub body: serde_json::Value,
}

/// A rolling-window admission budget, charged once per new original.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetCharge {
    /// New originals allowed per window.
    pub limit: u32,
    /// The window, in milliseconds.
    pub window_ms: u64,
}

/// One conditional atomic module commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleCommit {
    /// The conversation.
    pub conversation: ConversationId,
    /// The module (`[a-z0-9_-]`, at most 32 bytes).
    pub module: String,
    /// What the poll started under.
    pub expect: ModuleExpect,
    /// The ownership epoch now, read under the reacquired direct admission
    /// that is held through this commit.
    pub ownership_epoch: u64,
    /// The record after the commit.
    pub set: ModuleSet,
    /// An original admitted in the same commit (for this conversation).
    pub original: Option<Incoming>,
    /// The budget a new original is charged to.
    pub charge: Option<BudgetCharge>,
}

/// What a commit did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleCommitted {
    /// The record's revision now.
    pub record_revision: u64,
    /// The original, and whether it was a duplicate (an existing original of
    /// the same dedup key: nothing new was queued and nothing charged).
    pub original: Option<(OriginalId, bool)>,
}

/// Why a commit was refused. Nothing was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum ModuleRefusal {
    /// The record changed since the poll read it.
    #[error("the record is at revision {found}, not {expected}")]
    StaleRevision {
        /// What the poll read.
        expected: u64,
        /// What is stored.
        found: u64,
    },
    /// The conversation's ownership changed since the poll started, or the
    /// record was written under a later ownership.
    #[error("ownership epoch {found} differs from the poll's {expected}")]
    StaleOwnership {
        /// The poll's epoch.
        expected: u64,
        /// The epoch now (or the record's later one).
        found: u64,
    },
    /// The module's configuration changed since the poll.
    #[error("the configuration changed since the poll")]
    StaleConfig,
    /// The module's controls changed since the poll.
    #[error("control generation {found} differs from the poll's {expected}")]
    StaleControls {
        /// The poll's generation.
        expected: u64,
        /// The stored generation.
        found: u64,
    },
    /// The pending batch changed since the poll.
    #[error("the pending batch changed since the poll")]
    StalePendingBatch,
    /// The rolling budget is spent: no new original now.
    #[error("{limit} new originals in the window already")]
    Throttled {
        /// The limit.
        limit: u32,
    },
    /// The record body exceeds its bound.
    #[error("the record is {bytes} bytes, over the bound")]
    RecordTooLarge {
        /// Its size.
        bytes: usize,
    },
    /// The module name or the original's conversation is not this commit's.
    #[error("malformed commit: {0}")]
    Malformed(String),
}

/// The document id of a module record.
pub(crate) fn record_id(conversation: &ConversationId, module: &str) -> String {
    format!("{module}@{}", conversation.0)
}

/// Why an imported module record may not be adopted for `conversation`
/// (#1823 review): a bundle carries only its own conversation's records,
/// under their canonical id, within the bounds a commit could have written.
pub(crate) fn import_problem(
    conversation: &ConversationId,
    id: &str,
    record: &ModuleRecord,
) -> Option<String> {
    if &record.conversation != conversation {
        return Some(format!("module {id} belongs to another conversation"));
    }
    if !valid_name(&record.module) {
        return Some(format!("module {id} has an invalid name"));
    }
    if record_id(&record.conversation, &record.module) != id {
        return Some(format!("module {id} names another record"));
    }
    if record.revision == 0 {
        return Some(format!("module {id} has revision 0"));
    }
    if record.charges.len() > MAX_CHARGES {
        return Some(format!("module {id} holds over {MAX_CHARGES} charges"));
    }
    match serde_json::to_vec(&record.body) {
        Ok(b) if b.len() <= MODULE_RECORD_MAX_BYTES => None,
        Ok(b) => Some(format!(
            "module {id} body is {} bytes, over the bound",
            b.len()
        )),
        Err(e) => Some(format!("module {id} body: {e}")),
    }
}

/// Whether a budget can be enforced: a limit the kept charges can reach
/// (1 to [`MAX_CHARGES`]) and a window of at least a millisecond.
fn supported(charge: BudgetCharge) -> bool {
    charge.limit >= 1 && charge.limit as usize <= MAX_CHARGES && charge.window_ms >= 1
}

fn valid_name(module: &str) -> bool {
    !module.is_empty()
        && module.len() <= 32
        && module
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

impl Core {
    /// The module's record of a conversation, if any.
    pub fn module_record(
        &self,
        conversation: &ConversationId,
        module: &str,
    ) -> Option<ModuleRecord> {
        self.state
            .modules
            .get(&record_id(conversation, module))
            .cloned()
    }

    /// Commits a module record, with an optional original and its budget
    /// charge, in one operation: all or nothing. A stale expectation, a
    /// spent budget or an oversized record is refused with
    /// [`CoreError::ModuleRefused`] and nothing is written; any other error
    /// rolls the whole operation back as every operation does.
    pub fn commit_module(
        &mut self,
        now: Timestamp,
        commit: ModuleCommit,
    ) -> Result<ModuleCommitted, CoreError> {
        self.run(now, |core| core.commit_module_inner(commit))
    }

    fn commit_module_inner(&mut self, c: ModuleCommit) -> Result<ModuleCommitted, CoreError> {
        let refuse = |r: ModuleRefusal| Err(CoreError::ModuleRefused(r));
        if !valid_name(&c.module) {
            return refuse(ModuleRefusal::Malformed(format!("module {:?}", c.module)));
        }
        self.conversation(&c.conversation)?;
        if let Some(o) = &c.original
            && o.conversation != c.conversation
        {
            return refuse(ModuleRefusal::Malformed(
                "the original belongs to another conversation".into(),
            ));
        }
        if let Some(charge) = c.charge
            && !supported(charge)
        {
            return refuse(ModuleRefusal::Malformed(format!(
                "unsupported budget: limit {} (1 to {MAX_CHARGES}), window {} ms (at least 1)",
                charge.limit, charge.window_ms
            )));
        }
        let bytes = serde_json::to_vec(&c.set.body)?.len();
        if bytes > MODULE_RECORD_MAX_BYTES {
            return refuse(ModuleRefusal::RecordTooLarge { bytes });
        }
        if c.expect.ownership_epoch != c.ownership_epoch {
            return refuse(ModuleRefusal::StaleOwnership {
                expected: c.expect.ownership_epoch,
                found: c.ownership_epoch,
            });
        }
        let id = record_id(&c.conversation, &c.module);
        let stored = self.state.modules.get(&id).cloned();
        let found = stored.as_ref().map_or(0, |r| r.revision);
        if found != c.expect.record_revision {
            return refuse(ModuleRefusal::StaleRevision {
                expected: c.expect.record_revision,
                found,
            });
        }
        if stored.is_none() {
            // The first write creates the record, as a state-only commit with
            // nothing pending and control generation 0: configuration and
            // controls exist before any poll can offer an original, and a
            // poll that began before them is refused by the revision.
            if c.original.is_some() {
                return refuse(ModuleRefusal::Malformed(
                    "a module record is created by a state-only commit".into(),
                ));
            }
            if c.expect.pending_batch.is_some() {
                return refuse(ModuleRefusal::StalePendingBatch);
            }
            if c.expect.control_generation != 0 {
                return refuse(ModuleRefusal::StaleControls {
                    expected: c.expect.control_generation,
                    found: 0,
                });
            }
        }
        if let Some(r) = &stored {
            if r.ownership_epoch > c.ownership_epoch {
                return refuse(ModuleRefusal::StaleOwnership {
                    expected: c.ownership_epoch,
                    found: r.ownership_epoch,
                });
            }
            if r.config_digest != c.expect.config_digest {
                return refuse(ModuleRefusal::StaleConfig);
            }
            if r.control_generation != c.expect.control_generation {
                return refuse(ModuleRefusal::StaleControls {
                    expected: c.expect.control_generation,
                    found: r.control_generation,
                });
            }
            if r.pending_batch != c.expect.pending_batch {
                return refuse(ModuleRefusal::StalePendingBatch);
            }
        }
        let mut charges: Vec<Timestamp> = stored.map(|r| r.charges).unwrap_or_default();
        if let Some(charge) = c.charge {
            // A charge counts until its window has passed (one at time 0
            // too).
            let now = self.now.0;
            charges.retain(|t| t.0.saturating_add(charge.window_ms) > now);
        }
        let mut original = None;
        if let Some(incoming) = c.original {
            incoming.admitted()?;
            let received = self.receive_inner(incoming)?;
            if !received.duplicate
                && let Some(charge) = c.charge
            {
                if charges.len() >= charge.limit as usize {
                    // The whole operation rolls back, the original with it.
                    return refuse(ModuleRefusal::Throttled {
                        limit: charge.limit,
                    });
                }
                charges.push(self.now);
                let excess = charges.len().saturating_sub(MAX_CHARGES);
                charges.drain(..excess);
            }
            original = Some((received.original, received.duplicate));
        }
        let record = ModuleRecord {
            conversation: c.conversation,
            module: c.module,
            revision: found + 1,
            ownership_epoch: c.ownership_epoch,
            config_digest: c.set.config_digest,
            control_generation: c.set.control_generation,
            pending_batch: c.set.pending_batch,
            charges,
            body: c.set.body,
            updated_at: self.now,
        };
        let revision = record.revision;
        self.put_module(id, record);
        Ok(ModuleCommitted {
            record_revision: revision,
            original,
        })
    }
}
