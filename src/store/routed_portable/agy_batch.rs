//! The Antigravity batch of queued messages: which originals may join a
//! turn's prompt, the proposal at preparation and how joined originals
//! settle with their root. Its cases are in `agy_batch_tests`.

use super::*;

/// Antigravity has no safe point to take a message into a running turn, so
/// the paired human's direct Telegram messages that queued behind it join the
/// next turn's prompt together, in capture order, as Codex and Claude take
/// them by steering at that turn's start. The budget bounds the rendered
/// prompt in bytes: the first message and every joined one with its header
/// and client-surface line.
pub(super) const AGY_BATCH_BUDGET: usize = 12 * 1024;

/// Header of each message that joined a turn after its first one.
pub(crate) const AGY_JOINED_MESSAGE: &str =
    "[Next message, sent while the previous turn was running]";

/// A plain direct Telegram text original of the paired human in its own
/// Antigravity topic: no files, album, voice, forward, Tribu source, command
/// or session author. Only such originals go together in one prompt.
pub(super) fn agy_batch_member_on(conn: &Connection, input: &Instruction) -> Result<bool> {
    if !input
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness == Harness::Antigravity)
        || input.text.trim().is_empty()
        || input.text.trim_start().starts_with('/')
    {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_instructions i
         JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
         JOIN incoming_updates tg ON tg.update_id=s.update_id
         WHERE i.id=?1 AND s.channel LIKE 'telegram:%'
           AND s.origin_chat=?3 AND s.origin_thread=?4 AND s.origin_message IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM interaction_session_authors a WHERE a.input_id=s.id)
           AND json_type(s.doc,'$.tribu_source') IS NULL
           AND json_type(s.doc,'$.transcription') IS NULL
           AND coalesce(json_array_length(s.doc,'$.telegram_files'),0)=0
           AND coalesce(json_array_length(s.doc,'$.telegram_album_members'),0)=0
           AND tg.forwarded_origin_json IS NULL AND tg.legacy_forward_context_json IS NULL
           AND json_valid(tg.payload_json)
           AND json_extract(tg.payload_json,'$.message.from.id')=?2
           AND coalesce(json_extract(tg.payload_json,'$.message.from.is_bot'),0)=0)",
        params![
            input.id,
            input.human_id,
            input.target.chat_id,
            input.target.thread_id
        ],
        |row| row.get(0),
    )?)
}

/// Whether the queued original `next` may still go with `root` in one
/// Antigravity prompt: unbound, of the same human, topic, route and Stop
/// generation, a plain direct text, currently admitted and no handoff
/// acknowledgement.
pub(super) fn agy_batch_member_current_on(
    conn: &Connection,
    root: &Instruction,
    next: &Instruction,
    writer: &str,
) -> Result<bool> {
    Ok(next.id != root.id
        && next.phase == Phase::Queued
        && next.local_turn.is_none()
        && next.human_id == root.human_id
        && next.target_session == root.target_session
        && next.target == root.target
        && next.target_execution == root.target_execution
        && next.admission_epoch.is_some()
        && next.admission_epoch == root.admission_epoch
        && agy_batch_member_on(conn, next)?
        && current_on(conn, next, writer)?
        && !super::session_requests::acknowledgements::exists_on(conn, &next.id)?)
}

/// The paired human's later queued originals that may join `root`'s
/// Antigravity prompt, in capture order. The first one that cannot join (a
/// file, a command, another route) ends the batch so no message overtakes an
/// earlier one. Only a proposal: nothing is bound until the exposure.
pub(super) fn propose_agy_batch_on(
    conn: &Connection,
    root: &Instruction,
    writer: &str,
) -> Result<Vec<Instruction>> {
    if !agy_batch_member_on(conn, root)?
        || super::session_requests::acknowledgements::exists_on(conn, &root.id)?
    {
        return Ok(Vec::new());
    }
    let ids = conn
        .prepare(
            "SELECT i.id FROM interaction_instructions i
             JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
             WHERE i.session_id=?1 AND i.phase='queued' AND i.id<>?3
               AND json_extract(i.doc,'$.local_turn') IS NULL
               AND i.sequence>(SELECT sequence FROM interaction_instructions WHERE id=?3)
             ORDER BY i.sequence",
        )?
        .query_map(
            params![root.target_session, root.human_id, root.id],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut proposal = Vec::new();
    for id in ids {
        let Some(next) = super::interaction::instruction_on(conn, &id, root.human_id)? else {
            break;
        };
        if !agy_batch_member_current_on(conn, root, &next, writer)? {
            break;
        }
        proposal.push(next);
    }
    Ok(proposal)
}

/// The originals that joined `root`'s Antigravity turn `local`, in capture
/// order, whatever their phase.
pub(super) fn agy_batch_on(
    conn: &Connection,
    root: &Instruction,
    local: i64,
) -> Result<Vec<Instruction>> {
    if !root
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness == Harness::Antigravity)
    {
        return Ok(Vec::new());
    }
    let ids = conn
        .prepare(
            "SELECT i.id FROM interaction_instructions i
             JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
             WHERE i.session_id=?1 AND i.id<>?3 AND json_extract(i.doc,'$.local_turn')=?4
             ORDER BY i.sequence",
        )?
        .query_map(
            params![root.target_session, root.human_id, root.id, local],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ids.into_iter()
        .map(|id| {
            super::interaction::instruction_on(conn, &id, root.human_id)?
                .context("Joined original missing")
        })
        .collect()
}

/// Whether a joined original follows its root from `joined` to `root`:
/// only one submitted with it, to a turn that took the prompt (answered,
/// interrupted or uncertain).
pub(super) fn joins_settlement(joined: Phase, root: Phase) -> bool {
    joined == Phase::Submitting
        && matches!(root, Phase::Accepted | Phase::Uncertain | Phase::Cancelled)
}

/// A joined original that never reached a turn which took the prompt (it was
/// never submitted, or the turn was refused before any work) returns to the
/// queue exactly as it was before it joined: unbound, with its own text,
/// attribution, admission and place in the order. Recovery after a refusal
/// (the quota continuation, supersession, Stop) then sees the same queue as
/// if the message had never joined.
pub(super) fn requeue_joined_on(tx: &Connection, joined: &Instruction) -> Result<()> {
    let mut queued = joined.clone();
    queued.phase = Phase::Queued;
    queued.local_turn = None;
    queued.native_thread = None;
    queued.native_turn = None;
    queued.native_input_accepted = false;
    tx.execute(
        "UPDATE interaction_instructions SET phase='queued',doc=?2
         WHERE id=?1 AND phase IN ('queued','submitting')",
        params![joined.id, serde_json::to_string(&queued)?],
    )?;
    Ok(())
}

/// The originals that joined `settled`'s turn `local` settle as their root
/// did when the turn took the prompt (answered, interrupted or uncertain).
/// Any other joined original goes back to the queue as if it never joined.
/// Settling again changes nothing: a settled original stays as it is.
pub(super) fn settle_batch_on(
    tx: &Connection,
    settled: &Instruction,
    local: i64,
    projection_entry: Option<SessionKey>,
) -> Result<()> {
    for joined in agy_batch_on(tx, settled, local)? {
        if !joins_settlement(joined.phase, settled.phase) {
            if matches!(joined.phase, Phase::Queued | Phase::Submitting)
                && !matches!(settled.phase, Phase::Queued | Phase::Submitting)
            {
                requeue_joined_on(tx, &joined)?;
            }
            continue;
        }
        let anchor = settled
            .native_turn
            .as_deref()
            .filter(|_| settled.phase == Phase::Accepted);
        let joined = super::super::interaction::transport_on(
            tx,
            &joined.id,
            settled.human_id,
            local,
            settled.phase,
            anchor,
        )?;
        if settled.phase == Phase::Accepted
            && let Some(entry) = projection_entry
        {
            super::super::topic_publications::accepted_portable_original_on(
                tx, &joined, local, entry,
            )?;
        }
    }
    Ok(())
}
