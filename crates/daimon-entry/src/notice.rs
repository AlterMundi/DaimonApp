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
use daimon_core::ids::{ConversationId, DeliveryId, Timestamp};
use daimon_core::model::{
    Audience, Delivery, DeliveryKind, DeliveryState, ResolveAction, ReturnAddress,
};
use daimon_core::{Core, CoreError};
use serde_json::{Value, json};

use crate::call;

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

/// Room for a part's number ("12/34" and a blank line).
const PART_LABEL: usize = 24;

/// A text for the person at `home`, pending until this core publishes it,
/// under `first`. One over the surface's limit is in ordered parts,
/// as any answer is: the first under it, the next ones under it with
/// `-p000002`, `-p000003`... (a fixed width: parts are published in the order
/// of their ids).
fn notices(
    conversation: &ConversationId,
    home: &ReturnAddress,
    first: &str,
    text: &str,
) -> Vec<Delivery> {
    // Several parts carry their number: one sent again later can be placed.
    let limit = home.surface.text_limit().unwrap_or(usize::MAX);
    let mut texts = daimon_core::segment::segments(text, limit);
    if texts.len() > 1 {
        texts = daimon_core::segment::segments(text, limit - PART_LABEL);
        let of = texts.len();
        for (i, t) in texts.iter_mut().enumerate() {
            *t = format!("{}/{of}\n\n{t}", i + 1);
        }
    }
    let parts = u32::try_from(texts.len()).unwrap_or(u32::MAX);
    let created_at = Timestamp::now();
    (0u32..)
        .zip(texts)
        .map(|(part, text)| Delivery {
            id: DeliveryId::new(if part == 0 {
                first.to_owned()
            } else {
                format!("{first}-p{:06}", part + 1)
            }),
            conversation: Some(conversation.clone()),
            turn: None,
            covers: Vec::new(),
            destination: home.clone(),
            audience: Audience::Everyone,
            part,
            parts,
            kind: DeliveryKind::Notice,
            text,
            file: None,
            state: DeliveryState::Pending,
            created_at,
            late: None,
            said: None,
            progress: None,
            quiet: false,
            speaks_to: None,
            cut: None,
            aloud: None,
        })
        .collect()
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
