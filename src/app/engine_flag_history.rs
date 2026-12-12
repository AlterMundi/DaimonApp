//! Core M5 (C3 on the way back): after R3 the old engine resumes its own
//! native session from before the move, which has not seen what was said
//! while the other engine served the conversation. Those turns are in this
//! store's history (the R3 import added them); before the next turn's input
//! they are given to the native session once, as attributed history.

use anyhow::Result;

use super::{AppShared, QueuedTurn};

pub(super) fn prepare(shared: &AppShared, queued: &mut QueuedTurn) -> Result<()> {
    if let Some(block) = shared
        .store
        .engine_flag_history_take(queued.request.session_key)?
    {
        queued.request.prompt = format!("{block}\n\n{}", queued.request.prompt);
    }
    Ok(())
}
