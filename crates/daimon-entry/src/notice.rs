//! What a module of this being tells its person (`daimon-engine-flag STORE
//! notice`, `daimon_engine_flag::notice`), said by this core: a notice in the
//! home of the conversation like any other, which begins no turn.
//!
//! The entry has it from its journal, so it was taken before it is told here and
//! nobody tells it in another way. That it was queued is kept by the commit that
//! queues it, under the DEDUP: a cut on either side neither loses it nor tells it
//! twice. How it went is what its delivery says.

use daimon_core::files::digest;
use daimon_core::host::HostHandle;
use daimon_core::ids::{ConversationId, Timestamp};
use daimon_core::model::{DeliveryState, ResolveAction, ReturnAddress};
use daimon_core::{Core, CoreError};
use serde_json::{Value, json};

use crate::call;
use crate::handover::notices;

/// The id of its delivery, and of its parts before their number.
fn id(dedup: &str) -> String {
    let digest = digest(dedup.as_bytes());
    format!("d-notice-{}", &digest["sha256:".len()..][..32])
}

/// Queues it, once.
pub(crate) fn tell(
    core: &mut Core,
    now: Timestamp,
    conv: &ConversationId,
    home: &ReturnAddress,
    dedup: &str,
    text: &str,
) -> Result<(), CoreError> {
    let id = id(dedup);
    core.notice_once(now, &id, notices(conv, home, &id, text))
}

/// How it went, for who gave it.
pub(crate) fn went(handle: &HostHandle, dedup: &str) -> Result<Value, String> {
    let id = id(dedup);
    let state = call(handle, move |core, _| state(core, &id)).ok_or("the entry is stopping")?;
    Ok(json!({ "state": state }))
}

/// Of one in several parts, what is worst of them: it is delivered when all are.
fn state(core: &Core, id: &str) -> &'static str {
    let part = |d: &str| {
        d.strip_prefix(id)
            .is_some_and(|p| p.is_empty() || p.starts_with("-p"))
    };
    let all = core.deliveries().filter(|d| part(&d.id.0));
    let how = |state: &DeliveryState| match state {
        DeliveryState::Uncertain { .. } => 4,
        DeliveryState::Pending
        | DeliveryState::Sending { .. }
        | DeliveryState::Resolved {
            action: ResolveAction::SendAgain,
        } => 3,
        DeliveryState::Resolved {
            action: ResolveAction::Dismissed,
        } => 2,
        DeliveryState::Published { .. }
        | DeliveryState::Resolved {
            action: ResolveAction::Settled,
        } => 1,
    };
    let worst = all.map(|d| how(&d.state)).max().unwrap_or(0);
    ["taken", "delivered", "dropped", "pending", "in_doubt"][worst]
}

#[cfg(test)]
#[path = "../tests/unit/notice.rs"]
mod tests;
