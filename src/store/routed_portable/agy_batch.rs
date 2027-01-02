//! The Antigravity batch of queued messages: which originals may join a
//! turn's prompt, the proposal at preparation and how joined originals
//! settle with their root. Its cases are in `agy_batch_tests`.

use super::*;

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
