//! Direct portable workers use the canonical routed instruction and result.
use super::*;
use crate::{
    execution::Harness,
    interaction::{Instruction, SourceInput, TransportPhase as Phase},
};
use serde_json::Value;

pub(super) fn telegram_original_epoch(
    conn: &Connection,
    source: &SourceInput,
    target: SessionKey,
) -> Result<Option<String>> {
    telegram_original_epoch_on(conn, source, target, None, true)
}

pub(super) fn telegram_original_epoch_for_parent(
    conn: &Connection,
    source: &SourceInput,
    parent: &Instruction,
) -> Result<Option<String>> {
    let accepted_parent = if parent.phase == Phase::Accepted {
        parent
            .local_turn
            .zip(parent.native_thread.as_deref())
            .zip(parent.native_turn.as_deref())
            .map(|((local, thread), turn)| (local, thread, turn))
    } else {
        None
    };
    telegram_original_epoch_on(conn, source, parent.target, accepted_parent, false)
}

const MAX_TELEGRAM_ALBUM_MEMBERS: usize = crate::files::MAX_TELEGRAM_ALBUM_FILES;

fn compatible_album_member(
    update: &crate::telegram::Update,
    anchor: &crate::telegram::Message,
    human: i64,
) -> bool {
    update.direct_human_attachment
        && update.message.as_ref().is_some_and(|message| {
            message.chat.id == anchor.chat.id
                && message.message_thread_id == anchor.message_thread_id
                && message.media_group_id == anchor.media_group_id
                && message
                    .from
                    .as_ref()
                    .is_some_and(|sender| sender.id == human && !sender.is_bot)
                && message.reply_to_message.as_ref().is_none_or(|reply| {
                    anchor
                        .reply_to_message
                        .as_ref()
                        .is_some_and(|first| first.message_id == reply.message_id)
                })
        })
}

pub(crate) fn album_text<'a>(captions: impl IntoIterator<Item = &'a str>) -> String {
    captions
        .into_iter()
        .filter(|caption| !caption.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn newer_quota_original_on(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_instructions prior
          JOIN interaction_sources x ON x.id=prior.input_id
          JOIN sessions s ON s.id=prior.session_id
          WHERE prior.id=?1 AND (EXISTS(SELECT 1 FROM incoming_updates newer
            WHERE newer.update_id>x.update_id
              AND json_extract(newer.payload_json,'$.message.from.id')=x.human_id
              AND json_extract(newer.payload_json,'$.message.chat.id')=s.chat_id
              AND json_extract(newer.payload_json,'$.message.message_thread_id')=s.thread_id)
          OR EXISTS(SELECT 1 FROM conversation_inputs newer
            WHERE newer.session_id=s.id AND newer.human_id=x.human_id AND newer.retired=0
              AND julianday(newer.created_at)>julianday(x.created_at)
              AND json_extract(newer.doc,'$.paired_actor')=1)))",
        [id],
        |r| r.get(0),
    )?)
}

/// The quota refusal `i` of turn `t` (an instruction and a turn) is armed for
/// one automatic continuation nobody claimed yet. The probes, the claims, the
/// notice and the status all read this, so they cannot disagree.
const QUOTA_ARMED: &str = "t.session_id=i.session_id AND t.status='failed'
    AND t.native_thread_id IS NOT NULL
    AND t.execution_generation=(SELECT g.generation FROM conversation_entry_generations g
                                WHERE g.session_id=i.session_id)
    AND (CASE WHEN t.execution_harness='claude'
         THEN i.phase IN ('rejected','uncertain')
              AND coalesce(json_extract(i.doc,'$.quota_recovery.profile'),
                           json_extract(i.doc,'$.quota_recovery.arm.profile')) IS NOT NULL
         ELSE i.phase='rejected' AND json_extract(i.doc,'$.quota_recovery.profile') IS NOT NULL
              AND json_extract(i.doc,'$.native_claude_quota_resume_observed.turn')=t.id
              AND json_extract(i.doc,'$.subscription_limit.window')='provider_tier' END)
    AND json_extract(i.doc,'$.quota_recovery.claim') IS NULL
    AND NOT EXISTS(SELECT 1 FROM interaction_instructions newer
        JOIN interaction_sources x ON x.id=newer.input_id
        WHERE newer.session_id=i.session_id AND newer.sequence>i.sequence
          AND (x.channel='conversation' OR x.channel LIKE 'telegram:%'))";

/// The capacity probes after the reset are bounded per harness.
const QUOTA_PROBES_LEFT: &str = "coalesce(json_extract(i.doc,'$.quota_recovery.probes'),0)
    <(CASE t.execution_harness WHEN 'claude' THEN 4 ELSE 24 END)";

/// The last probe can still claim the continuation: its answer is accepted for
/// 30 s, so until then the last one of all leaves it pending.
const QUOTA_PROBE_OPEN: &str = "coalesce(json_extract(i.doc,'$.quota_recovery.last_probe'),0)
    >=CAST(strftime('%s','now') AS INTEGER)-30";

/// What the automatic continuation of a quota refusal does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuotaContinuation {
    /// Nothing continues this input.
    None,
    /// It starts by itself once there is quota again, or is on its way.
    Pending,
    /// Its turn was accepted.
    Done,
}

/// Whether the continuation of `prior` can still be claimed: armed, selected
/// by the owner, and its human, session and admission are the ones it had.
/// What passes by itself (a busy session, a held writer) is not read here.
fn quota_continuation_armed_on(
    conn: &Connection,
    cfg: &crate::interaction::InteractionConfig,
    prior: &Instruction,
    writer: &str,
) -> Result<bool> {
    let Some((engine, _)) = cfg.portable_route(prior.target) else {
        return Ok(false);
    };
    let topic = prior.target.thread_id;
    let selected = match engine {
        crate::interaction::ForegroundEngine::Claude => cfg.claude_quota_resume(topic),
        engine => cfg.provider_quota_resume(engine, topic),
    };
    Ok(selected
        && conn.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM interaction_instructions i
                 JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
                 WHERE i.id=?1 AND t.execution_harness=?2 AND {QUOTA_ARMED})"
            ),
            params![prior.id, engine.harness().name()],
            |row| row.get::<_, bool>(0),
        )?
        && !newer_quota_original_on(conn, &prior.id)?
        && source_admitted_on(conn, prior, writer)?
        && super::interaction::target_execution_allowed_on(conn, prior)?
        && prior.admission_epoch.as_deref()
            == Some(super::stopping::admission_epoch_on(conn, prior.target)?.as_str()))
}

/// What becomes of the quota continuation of one instruction, from the fact
/// its claim reads and what is left of its probes and its day after the reset.
pub(super) fn quota_continuation_on(
    conn: &Connection,
    cfg: &crate::interaction::InteractionConfig,
    id: &str,
    human: i64,
    writer: &str,
) -> Result<QuotaContinuation> {
    let Some(prior) = super::interaction::instruction_on(conn, id, human)? else {
        return Ok(QuotaContinuation::None);
    };
    let claim: Option<String> = conn.query_row(
        "SELECT (SELECT next.phase FROM interaction_instructions next
                 WHERE next.id=json_extract(i.doc,'$.quota_recovery.claim'))
         FROM interaction_instructions i WHERE i.id=?1",
        [id],
        |row| row.get(0),
    )?;
    match claim.as_deref() {
        Some("queued" | "submitting" | "steering") => return Ok(QuotaContinuation::Pending),
        Some("accepted") => return Ok(QuotaContinuation::Done),
        _ => {}
    }
    let pending = quota_continuation_armed_on(conn, cfg, &prior, writer)?
        && conn.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM interaction_instructions i
                 JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
                 WHERE i.id=?1 AND (json_extract(i.doc,'$.subscription_limit.resets_at')>?2
                   OR (json_extract(i.doc,'$.subscription_limit.resets_at')>=?2-86400
                       AND ({QUOTA_PROBES_LEFT} OR {QUOTA_PROBE_OPEN}))))"
            ),
            params![id, Utc::now().timestamp()],
            |row| row.get::<_, bool>(0),
        )?;
    Ok(if pending {
        QuotaContinuation::Pending
    } else {
        QuotaContinuation::None
    })
}

/// Recheck the one-shot continuation against its frozen owner after admission.
pub(super) fn quota_continuation_allowed_on(
    conn: &Connection,
    input: &Instruction,
    author: &Value,
) -> Result<bool> {
    if author["kind"] != "quota_recovery"
        || author["authorized_human"].as_i64() != Some(input.human_id)
    {
        return Ok(false);
    }
    let Some(prior) = author["original_instruction"].as_str() else {
        return Ok(false);
    };
    let exposed = input.phase == Phase::Submitting;
    if !exposed && newer_quota_original_on(conn, prior)? {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM interaction_instructions prior
         JOIN turns cut ON cut.id=json_extract(prior.doc,'$.local_turn')
         JOIN conversation_entry_generations g ON g.session_id=cut.session_id
           AND cut.execution_generation=g.generation
         WHERE prior.id=?1 AND prior.session_id=?2 AND prior.phase IN ('rejected','uncertain')
           AND cut.status='failed' AND cut.execution_harness IN ('claude','muse','antigravity')
           AND json_extract(prior.doc,'$.quota_recovery.claim')=?4
           AND (CASE WHEN json_type(prior.doc,'$.quota_recovery.arm')='object'
              THEN EXISTS(SELECT 1 FROM turns pin
                  WHERE pin.id=json_extract(prior.doc,'$.quota_recovery.arm.pinned_turn')
                    AND pin.session_id=cut.session_id AND pin.execution_generation=cut.execution_generation
                    AND pin.status='completed' AND pin.execution_harness='claude'
                    AND pin.native_thread_id=?3 AND pin.execution_native_scope=?5
                    AND pin.execution_native_scope=cut.execution_native_scope)
              ELSE cut.native_thread_id=?3 END)
           AND (?6 OR NOT EXISTS(SELECT 1 FROM interaction_instructions newer
             JOIN interaction_sources original ON original.id=newer.input_id
             WHERE newer.session_id=prior.session_id AND newer.sequence>prior.sequence
               AND (original.channel='conversation' OR original.channel LIKE 'telegram:%'))))",
        params![
            author["original_instruction"].as_str(),
            input.target_session,
            author["pinned_native_session"].as_str(),
            input.id,
            author["pinned_native_scope"].as_str(),
            exposed,
        ],
        |row| row.get(0),
    )?)
}

impl Store {
    pub(crate) fn telegram_album_member_handled(&self, update: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM incoming_updates
             WHERE update_id=?1 AND instance_id=?2 AND status='handled')",
            params![update, self.instance_id],
            |row| row.get(0),
        )?)
    }
}

fn telegram_album_matches_on(
    conn: &Connection,
    source: &SourceInput,
    anchor_id: i64,
    anchor: &crate::telegram::Message,
    epoch: &str,
) -> Result<bool> {
    if source.telegram_album_members.is_empty() {
        return Ok(anchor.attachment_caption() == source.text);
    }
    if anchor.media_group_id.is_none()
        || source.telegram_album_members.len() >= MAX_TELEGRAM_ALBUM_MEMBERS
        || source.telegram_files.len() <= source.telegram_album_members.len()
    {
        return Ok(false);
    }
    let mut previous = anchor_id;
    let mut captions = vec![anchor.attachment_caption().to_owned()];
    let mut query = conn.prepare(
        "SELECT i.payload_json, e.value, i.media_group_id FROM incoming_updates i
         JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
         WHERE i.update_id=?1 AND i.status IN ('received','handled')",
    )?;
    for id in &source.telegram_album_members {
        if *id <= previous {
            return Ok(false);
        }
        previous = *id;
        let retained: Option<(String, String, Option<String>)> = query
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .optional()?;
        let Some((raw, member_epoch, group)) = retained else {
            return Ok(false);
        };
        let member = crate::telegram::Update::from_journal(&raw, group)?;
        if member_epoch != epoch || !compatible_album_member(&member, anchor, source.human_id) {
            return Ok(false);
        }
        captions.push(
            member
                .message
                .expect("validated album member")
                .attachment_caption()
                .to_owned(),
        );
    }
    Ok(album_text(captions.iter().map(String::as_str)) == source.text)
}

mod agy_batch;
use agy_batch::*;

fn telegram_forward_on(conn: &Connection, source: &SourceInput) -> Result<Option<Value>> {
    let Some(update) = source
        .update_id
        .filter(|_| source.channel.starts_with("telegram:"))
    else {
        return Ok(None);
    };
    let retained: Option<String> = conn
        .query_row(
            "SELECT coalesce(forwarded_origin_json,legacy_forward_context_json) FROM incoming_updates
         WHERE update_id=?1 AND (forwarded_origin_json IS NOT NULL OR legacy_forward_context_json IS NOT NULL)",
            [update],
            |row| row.get(0),
        )
        .optional()?;
    retained
        .map(|raw| serde_json::from_str(&raw).map_err(Into::into))
        .transpose()
}

fn telegram_original_epoch_on(
    conn: &Connection,
    source: &SourceInput,
    target: SessionKey,
    accepted_parent: Option<(i64, &str, &str)>,
    allow_forwarded: bool,
) -> Result<Option<String>> {
    let Some(update) = source.update_id else {
        return Ok(None);
    };
    // Match the exact Telegram original. A cross-topic route additionally
    // requires retained native acceptance in the owned source conversation.
    if source.event_id != update.to_string()
        || source.tribu_source.is_some()
        || source.origin.chat_id != target.chat_id
        || source.text.len() > 16 * 1024
    {
        return Ok(None);
    }
    type RetainedTelegramUpdate = (String, String, String, Option<i64>, Option<String>);
    let retained: Option<RetainedTelegramUpdate> = conn
        .query_row(
            "SELECT i.payload_json, e.value, i.status, i.turn_id, i.media_group_id FROM incoming_updates i
         JOIN bot_state e ON e.key='stop_input_epoch:'||i.update_id
         JOIN bot_state b ON b.key='telegram_identity'
         WHERE i.update_id=?1
           AND ?2='telegram:'||json_extract(b.value,'$.id')",
            params![update, source.channel],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((raw, epoch, status, retained_turn, group)) = retained else {
        return Ok(None);
    };
    let original = crate::telegram::Update::from_journal(&raw, group)?;
    let forwarded = allow_forwarded
        && source.origin.thread_id == target.thread_id
        && telegram_forward_on(conn, source)?.is_some();
    let matching_voice = if let Some(proof) = &source.transcription {
        source.origin.thread_id == target.thread_id
            && crate::voice::original_clip_matches(&source.telegram_files, &proof.audio_sha256)
            && original.direct_human_attachment
            && super::voice::portable_generation_matches_on(conn, update, target, source.human_id)?
            && super::voice::content_on(conn, &original, source.human_id).is_ok_and(
                |(text, observed)| text == source.text && observed.as_ref() == Some(proof),
            )
    } else {
        false
    };
    // A committed voice clip's only file is its own retained original,
    // matched with the transcript proof above; it is never an album.
    let matching_album = if source.transcription.is_some() {
        source.telegram_album_members.is_empty()
    } else if !source.telegram_files.is_empty() {
        match original.message.as_ref() {
            Some(anchor) => telegram_album_matches_on(conn, source, update, anchor, &epoch)?,
            None => false,
        }
    } else {
        source.telegram_album_members.is_empty()
    };
    let matching = matching_album
        && original.update_id == update
        && original.message.is_some_and(|message| {
            Some(message.message_id) == source.origin.message_id
                && message.chat.id == target.chat_id
                && message.message_thread_id == Some(source.origin.thread_id)
                && message
                    .from
                    .as_ref()
                    .is_some_and(|user| user.id == source.human_id && !user.is_bot)
                && if source.transcription.is_some() {
                    matching_voice
                } else if source.telegram_files.is_empty() {
                    message.text.as_deref() == Some(source.text.as_str())
                        && ((forwarded && !message.has_own_attachment())
                            || (original.direct_human_text && message.is_text_only()))
                } else {
                    (original.direct_human_attachment || forwarded)
                        && source.origin.thread_id == target.thread_id
                        && message.has_own_attachment()
                }
        });
    if !matching {
        return Ok(None);
    }
    if source.origin.thread_id == target.thread_id {
        let accepted_parent = if let Some((local, thread, turn)) = accepted_parent
            && Some(local) == retained_turn
        {
            match status.as_str() {
                "started" | "settled" => true,
                // Reattaching a collector can leave the Telegram transport
                // uncertain after native input acceptance was already retained.
                "undetermined" => conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM native_input_receipts
                     WHERE update_id=?1 AND native_thread=?2 AND native_turn=?3)",
                    params![update, thread, turn],
                    |row| row.get(0),
                )?,
                _ => false,
            }
        } else {
            false
        };
        return Ok(
            (matches!(status.as_str(), "processing" | "handled") || accepted_parent)
                .then_some(epoch),
        );
    }
    let origin = SessionKey::new(source.origin.chat_id, Some(source.origin.thread_id));
    let native: Option<String> = conn
        .query_row(
            "SELECT codex_thread_id FROM sessions WHERE chat_id=?1 AND thread_id=?2
             AND creator_user_id=?3 AND force_fresh_thread=0",
            params![origin.chat_id, origin.thread_id, source.human_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(native) = native else {
        return Ok(None);
    };
    let accepted =
        super::dialogue::entry_inputs_on(conn, origin, source.human_id, &native, Some(update))?;
    Ok((!accepted.is_empty()).then_some(epoch))
}

pub(super) fn current_on(conn: &Connection, input: &Instruction, writer: &str) -> Result<bool> {
    Ok(source_admitted_on(conn, input, writer)?
        && receiving_binding_current_on(conn, input, writer)?)
}

/// Source and channel admission shared by every routed original.
fn source_admitted_on(conn: &Connection, input: &Instruction, writer: &str) -> Result<bool> {
    if super::session_archive::session_archived_on(conn, input.target_session)? {
        return Ok(false);
    }
    let source = super::routing::source_on(conn, &input.id, input.human_id)?;
    let allowed = if source.channel == "conversation" {
        source.tribu_source.is_none()
            && source.update_id.is_none()
            && super::dialogue::dispatched_source_on(conn, &input.id, input.human_id, writer)?
    } else if source.channel == "local-quota-recovery" {
        let author = super::session_requests::author_on(conn, &input.input_id)?;
        match author {
            Some(author) => quota_continuation_allowed_on(conn, input, &author)?,
            None => false,
        }
    } else if source.channel == super::rollout_continuation::ROLLOUT_CHANNEL {
        match super::session_requests::author_on(conn, &input.input_id)? {
            Some(author) => {
                super::rollout_continuation::continuation_allowed_on(conn, input, &author)?
            }
            None => false,
        }
    } else if source.channel == super::gateway_goals::GOAL_CHANNEL {
        match super::session_requests::author_on(conn, &input.input_id)? {
            Some(author) => super::gateway_goals::continuation_allowed_on(conn, input, &author)?,
            None => false,
        }
    } else if source.channel == super::late_originals::LATE_CHANNEL {
        match super::session_requests::author_on(conn, &input.input_id)? {
            Some(author) => super::late_originals::late_packet_allowed_on(conn, input, &author)?,
            None => false,
        }
    } else if source.channel == super::FLAG_RETURN_CHANNEL {
        super::session_requests::author_on(conn, &input.input_id)?
            .is_some_and(|author| author["kind"] == "attention_return")
            && super::session_requests::session_input_allowed_on(conn, &input.id, input.human_id)?
    } else if matches!(
        source.channel.as_str(),
        "local-session" | "local-session-result"
    ) {
        let expected = if source.channel == "local-session" {
            "session_request"
        } else {
            "session_result"
        };
        super::session_requests::author_on(conn, &input.input_id)?
            .is_some_and(|value| value["kind"] == expected)
            && super::session_requests::session_input_allowed_on(conn, &input.id, input.human_id)?
    } else {
        telegram_original_epoch(conn, &source, input.target)?
            .as_ref()
            .is_some_and(|epoch| Some(epoch) == input.admission_epoch.as_ref())
    };
    Ok(allowed)
}

pub(super) fn handoff_current_on(
    conn: &Connection,
    input: &Instruction,
    writer: &str,
) -> Result<bool> {
    if input
        .target_execution
        .as_ref()
        .is_none_or(|binding| binding.harness != Harness::Codex)
    {
        return current_on(conn, input, writer);
    }
    Ok(
        super::routing::source_on(conn, &input.id, input.human_id)?.channel == "local-session"
            && super::session_requests::session_input_allowed_on(conn, &input.id, input.human_id)?
            && paired_host_access_on(conn, input)?
            && writer_binding_current_on(conn, input, writer)?,
    )
}

fn receiving_binding_current_on(
    conn: &Connection,
    input: &Instruction,
    writer: &str,
) -> Result<bool> {
    Ok(input
        .target_execution
        .as_ref()
        .is_some_and(|binding| binding.harness.is_portable())
        && writer_binding_current_on(conn, input, writer)?)
}

fn writer_binding_current_on(conn: &Connection, input: &Instruction, writer: &str) -> Result<bool> {
    Ok(super::interaction::target_execution_allowed_on(conn, input)?
        && input.admission_epoch.as_deref()
            == Some(super::stopping::admission_epoch_on(conn, input.target)?.as_str())
        && !super::stopping::fenced_on(conn, input.target)?
        && !super::maintenance_writer_held_on(conn, input.target)?
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [writer],
            |row| row.get::<_, bool>(0),
        )?)
}

fn paired_host_access_on(conn: &Connection, input: &Instruction) -> Result<bool> {
    let source = super::routing::source_on(conn, &input.id, input.human_id)?;
    match source.channel.as_str() {
        "conversation" => {
            Ok(
                super::conversation_inputs::read_on(conn, &source.event_id, input.human_id)?
                    .paired_actor,
            )
        }
        "local-session" => super::session_requests::paired_request_parent_on(conn, input),
        "local-session-result" => super::session_requests::paired_result_parent_on(conn, input),
        _ => Ok(true),
    }
}

pub(super) fn controller_parent_eligible_steer_on(
    conn: &Connection,
    input: &Instruction,
    instance: &str,
) -> Result<bool> {
    Ok(
        super::session_requests::author_on(conn, &input.input_id)?.is_none()
            && paired_host_access_on(conn, input)?
            && current_on(conn, input, instance)?,
    )
}

/// The inputs of one routed portable controller turn, root first: the one
/// rule for what the turn's tools list as its inputs and for what a session
/// request may name as its parent. Beside the verified root, an input counts
/// only as a current, accepted member of this very execution: the paired
/// human's own input, bound by the same writer to the same local turn,
/// native thread and route binding, and either a Claude steer accepted into
/// the root's native turn or an Antigravity message that joined the root's
/// prompt in its Stop generation and whose submission the native input
/// confirmed. A proposed, unaccepted, stale or other-turn input is not one,
/// and no input stands in for another.
#[allow(clippy::too_many_arguments)]
pub(super) fn controller_turn_inputs_on(
    conn: &Connection,
    caller: SessionKey,
    human: i64,
    native: &str,
    turn: &str,
    local: i64,
    instance: &str,
) -> Result<Vec<Instruction>> {
    let Some(root) = super::interaction::instruction_on(conn, turn, human)? else {
        return Ok(Vec::new());
    };
    if !controller_parent_on(conn, &root, caller, human, native, turn, local, instance)? {
        return Ok(Vec::new());
    }
    let ids = conn
        .prepare(
            "SELECT i.id FROM interaction_instructions i
             JOIN interaction_sources s ON s.id=i.input_id AND s.human_id=?2
             WHERE i.session_id=?1 AND i.id<>?3 AND i.instance_id=?5
               AND json_extract(i.doc,'$.local_turn')=?4
             ORDER BY i.sequence",
        )?
        .query_map(
            params![root.target_session, human, root.id, local, instance],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let anchor = format!("gateway:claude:{turn}");
    let mut inputs = vec![root.clone()];
    for id in ids {
        let Some(input) = super::interaction::instruction_on(conn, &id, human)? else {
            continue;
        };
        let same_execution = input.human_id == human
            && input.target == root.target
            && input.local_turn == Some(local)
            && input.native_thread == root.native_thread
            && input.target_execution == root.target_execution;
        let steer =
            input.phase == Phase::Accepted && input.native_turn.as_deref() == Some(anchor.as_str());
        let joined = input
            .target_execution
            .as_ref()
            .is_some_and(|binding| binding.harness == Harness::Antigravity)
            && input.phase == Phase::Submitting
            && input.native_input_accepted
            && input.admission_epoch.is_some()
            && input.admission_epoch == root.admission_epoch;
        if same_execution
            && (steer || (joined && agy_batch_member_on(conn, &input)?))
            && controller_parent_eligible_steer_on(conn, &input, instance)?
        {
            inputs.push(input);
        }
    }
    Ok(inputs)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn controller_parent_on(
    conn: &Connection,
    parent: &Instruction,
    caller: SessionKey,
    human: i64,
    native: &str,
    turn: &str,
    local: i64,
    instance: &str,
) -> Result<bool> {
    let Some(harness) = parent.target_execution.as_ref().map(|value| value.harness) else {
        return Ok(false);
    };
    if parent.id != turn
        || parent.target != caller
        || parent.human_id != human
        || parent.phase != Phase::Submitting
        || parent.local_turn != Some(local)
        || parent.native_thread.as_deref() != Some(native)
        || !matches!(
            harness,
            Harness::Claude | Harness::Antigravity | Harness::Qwen | Harness::MiniMax
        )
        || (harness != Harness::Claude
            && (!parent.native_input_accepted || !paired_host_access_on(conn, parent)?))
        || !super::session_requests::controller_parent_eligible_on(conn, human, parent)?
        || !current_on(conn, parent, instance)?
    {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id
         JOIN users u ON u.tg_user_id=s.creator_user_id
         JOIN conversation_entry_generations g ON g.session_id=s.id
         JOIN interaction_instructions i ON i.session_id=s.id
         WHERE t.id=?1 AND t.session_id=?2 AND t.from_user_id=?3 AND s.creator_user_id=?3
           AND u.allowed=1 AND t.native_thread_id=?4 AND t.execution_harness=?7
           AND (?7='claude' OR (?7='antigravity' AND t.execution_native_scope LIKE 'agy-cli/%')
                OR (?7 IN ('qwen','minimax') AND t.execution_native_scope LIKE (?7||'-acp/%')))
           AND t.execution_generation=g.generation AND t.status='running'
           AND i.id=?5 AND i.instance_id=?6 AND i.phase='submitting')",
        params![
            local,
            parent.target_session,
            human,
            native,
            turn,
            instance,
            harness.name()
        ],
        |row| row.get(0),
    )?)
}

pub(super) fn recover_on(conn: &Connection, writer: &str) -> Result<()> {
    conn.execute(
        "UPDATE turns SET status='failed',completed_at=?2 WHERE status='running'
        AND execution_harness<>'codex' AND id IN (SELECT json_extract(doc,'$.local_turn')
        FROM interaction_instructions WHERE instance_id<>?1 AND phase IN ('queued','submitting','cancelled'))",
        params![writer, now_string()],
    )?;
    conn.execute("UPDATE sessions SET busy=0 WHERE busy=1 AND id IN (
        SELECT i.session_id FROM interaction_instructions i JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
        WHERE i.instance_id<>?1 AND i.phase IN ('queued','submitting','cancelled') AND t.execution_harness<>'codex')
        AND NOT EXISTS(SELECT 1 FROM turns WHERE session_id=sessions.id AND status='running')",[writer])?;
    Ok(())
}

impl Store {
    pub(crate) fn routed_portable_status(
        &self,
        session: i64,
        human: i64,
        engine: &str,
    ) -> Result<(Option<String>, i64)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT (SELECT t.started_at FROM turns t WHERE t.session_id=s.id AND t.from_user_id=?2
                AND t.execution_harness=?3 AND t.status='running' ORDER BY t.id DESC LIMIT 1),
                (SELECT count(*) FROM interaction_instructions i
                 WHERE i.session_id=s.id AND i.instance_id=?4 AND i.phase='queued'
                 AND json_extract(i.doc,'$.target_execution.harness')=?3
                 AND json_extract(i.doc,'$.local_turn') IS NULL)
             FROM sessions s WHERE s.id=?1 AND s.creator_user_id=?2",
            params![session, human, engine, self.instance_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    // Activity publishes only for an open, routed native turn. Cleanup of an
    // existing card also needs its exact Telegram receipt in the caller.
    pub(crate) fn validate_portable_activity(
        &self,
        key: SessionKey,
        human: i64,
        native: &str,
        retiring: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let owned: bool = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sessions s
                JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
                JOIN turns t ON t.session_id=s.id AND t.from_user_id=s.creator_user_id
                JOIN conversation_entry_generations g ON g.session_id=s.id
                WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
                  AND t.native_thread_id=?4 AND t.execution_harness<>'codex'
                  AND (?5 OR (t.status='running' AND t.completed_at IS NULL
                      AND t.execution_generation=g.generation
                      AND NOT EXISTS(SELECT 1 FROM bot_state b WHERE b.key='stopped_turn:'||t.id)))
                  AND (EXISTS(SELECT 1 FROM interaction_instructions i
                      JOIN interaction_sources src ON src.id=i.input_id AND src.human_id=t.from_user_id
                      WHERE i.session_id=s.id AND json_extract(i.doc,'$.local_turn')=t.id
                        AND json_extract(i.doc,'$.target_execution.harness')=t.execution_harness
                        AND json_extract(i.doc,'$.native_input_accepted')=1
                        AND (?5 OR (i.instance_id=?6 AND i.phase='submitting')))
                    -- A human original of the general conversation is a
                    -- conversation input; its native thread is the acceptance.
                    OR EXISTS(SELECT 1 FROM conversation_inputs c
                      WHERE c.local_turn=t.id AND c.session_id=s.id AND c.human_id=t.from_user_id
                        AND json_extract(c.doc,'$.portable.harness')=t.execution_harness
                        AND (?5 OR (c.instance_id=?6 AND c.phase='sending' AND c.retired=0)))))",
            params![key.chat_id, key.thread_id, human, native, retiring, self.instance_id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(owned, "Selected Activity turn or native binding changed");
        Ok(())
    }

    /// A card about a resident Claude console's background work names the
    /// topic's current Claude native session: the latest owned turn that
    /// observed a native thread. Retiring a card accepts any earlier owned one.
    pub(crate) fn validate_portable_background_activity(
        &self,
        key: SessionKey,
        human: i64,
        native: &str,
        retiring: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let owned: bool = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sessions s
                JOIN users u ON u.tg_user_id=s.creator_user_id AND u.allowed=1
                JOIN turns t ON t.session_id=s.id AND t.from_user_id=s.creator_user_id
                WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
                  AND t.execution_harness='claude' AND t.native_thread_id=?4
                  AND (?5 OR t.id=(SELECT MAX(latest.id) FROM turns latest
                      WHERE latest.session_id=s.id AND latest.native_thread_id IS NOT NULL)))",
            params![key.chat_id, key.thread_id, human, native, retiring],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            owned,
            "Selected background card no longer names the topic's native session"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn portable_activity_requires_native_acceptance_and_can_retire_after_completion() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: "Prepare a design.".into(),
            review_mode: None,
        };
        let local = store.record_turn_started(session.id, &request).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET native_thread_id='agy-native',execution_harness='antigravity',
                    execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=?2)
                 WHERE id=?1",
                params![local, session.id],
            ).unwrap();
            conn.execute(
                "INSERT INTO interaction_sources VALUES('source',100,NULL,'conversation','test',100,7,NULL,'{}',?1)",
                [now_string()],
            ).unwrap();
            conn.execute(
                "INSERT INTO interaction_instructions VALUES('instruction','source',?1,1,'submitting',?2,?3)",
                params![session.id, json!({
                    "local_turn":local, "target_execution":{"harness":"antigravity"},
                }).to_string(), store.instance_id],
            ).unwrap();
        }
        assert!(
            store
                .validate_owned_binding(key, 100, "agy-native")
                .is_err()
        );
        assert!(
            store
                .validate_portable_activity(key, 100, "agy-native", false)
                .is_err()
        );
        store.conn.lock().unwrap().execute(
            "UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true'))",
            [],
        ).unwrap();
        assert!(
            store
                .validate_portable_activity(key, 100, "agy-native", false)
                .is_ok()
        );
        for (target, human, native) in [
            (SessionKey::new(100, Some(8)), 100, "agy-native"),
            (key, 101, "agy-native"),
            (key, 100, "other-native"),
        ] {
            assert!(
                store
                    .validate_portable_activity(target, human, native, false)
                    .is_err()
            );
            assert!(
                store
                    .validate_portable_activity(target, human, native, true)
                    .is_err()
            );
        }
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET status='completed',completed_at=?1 WHERE id=?2",
                params![now_string(), local],
            )
            .unwrap();
        assert!(
            store
                .validate_portable_activity(key, 100, "agy-native", false)
                .is_err()
        );
        assert!(
            store
                .validate_portable_activity(key, 100, "agy-native", true)
                .is_ok()
        );
    }

    #[test]
    fn general_claude_original_and_its_console_background_authorize_activity() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::defaults();
        let store = Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let key = SessionKey::new(100, Some(7));
        let session = store.ensure_session(key, 100, &defaults).unwrap();
        let request = TurnRequest {
            session_key: key,
            from_user_id: 100,
            prompt: "Continue the review.".into(),
            review_mode: None,
        };
        let local = store.record_turn_started(session.id, &request).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE turns SET native_thread_id='claude-native',execution_harness='claude',
                    execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=?2)
                 WHERE id=?1",
                params![local, session.id],
            ).unwrap();
            // The general conversation's human original, as run_portable_turn records it.
            conn.execute(
                "INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,local_turn,retired,doc,instance_id,created_at)
                 VALUES('original',100,?1,'codex-anchor','sending',?2,0,?3,?4,?5)",
                params![session.id, local, json!({"portable":{"harness":"claude"}}).to_string(),
                    store.instance_id, now_string()],
            ).unwrap();
        }
        assert!(
            store
                .validate_portable_activity(key, 100, "claude-native", false)
                .is_ok()
        );
        assert!(
            store
                .validate_portable_activity(key, 101, "claude-native", false)
                .is_err()
        );
        assert!(
            store
                .validate_portable_activity(key, 100, "other-native", false)
                .is_err()
        );
        store
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE conversation_inputs SET phase='claude_replied'", [])
            .unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE turns SET status='completed',completed_at=?1 WHERE id=?2",
                params![now_string(), local],
            )
            .unwrap();
        assert!(
            store
                .validate_portable_activity(key, 100, "claude-native", false)
                .is_err()
        );
        assert!(
            store
                .validate_portable_activity(key, 100, "claude-native", true)
                .is_ok()
        );
        // After the turn, the console's background card names the same native session.
        assert!(
            store
                .validate_portable_background_activity(key, 100, "claude-native", false)
                .is_ok()
        );
        for (target, human, native) in [
            (SessionKey::new(100, Some(8)), 100, "claude-native"),
            (key, 101, "claude-native"),
            (key, 100, "other-native"),
        ] {
            assert!(
                store
                    .validate_portable_background_activity(target, human, native, false)
                    .is_err()
            );
        }
        // A later native session supersedes the old card, which may still be retired.
        let later = store.record_turn_started(session.id, &request).unwrap();
        store.conn.lock().unwrap().execute(
            "UPDATE turns SET native_thread_id='claude-successor',execution_harness='claude' WHERE id=?1",
            [later]).unwrap();
        assert!(
            store
                .validate_portable_background_activity(key, 100, "claude-native", false)
                .is_err()
        );
        assert!(
            store
                .validate_portable_background_activity(key, 100, "claude-native", true)
                .is_ok()
        );
        assert!(
            store
                .validate_portable_background_activity(key, 100, "claude-successor", false)
                .is_ok()
        );
    }

    #[test]
    fn settled_telegram_input_is_valid_only_for_its_exact_native_parent() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let store = Store::open(file.path(), &[100], &super::super::tests::defaults()).unwrap();
        let key = SessionKey::new(100, Some(7));
        let source = SourceInput {
            channel: "telegram:123".into(),
            event_id: "41".into(),
            update_id: Some(41),
            human_id: 100,
            target_sessions: vec![],
            origin: crate::interaction::ReturnRoute {
                chat_id: 100,
                thread_id: 7,
                message_id: Some(42),
            },
            text: "Coordinate the design.".into(),
            telegram_files: vec![],
            telegram_album_members: Vec::new(),
            tribu_source: None,
            transcription: None,
        };
        let conn = store.conn.lock().unwrap();
        let raw = json!({"update_id":41,"direct_human_text":true,"message":{
            "date":0,"message_id":42,"message_thread_id":7,
            "from":{"id":100,"is_bot":false,"first_name":"Human"},
            "chat":{"id":100,"type":"supergroup"},"text":source.text}});
        conn.execute(
            "INSERT INTO bot_state(key,value) VALUES('telegram_identity',?1),
            ('stop_input_epoch:41','initial')",
            [json!({"id":123}).to_string()],
        )
        .unwrap();
        conn.execute("INSERT INTO incoming_updates(update_id,payload_json,status,instance_id,turn_id,updated_at)
            VALUES(41,?1,'settled','fixture',46,'2026-11-28')", [raw.to_string()]).unwrap();
        assert_eq!(telegram_original_epoch(&conn, &source, key).unwrap(), None);
        assert_eq!(
            telegram_original_epoch_on(&conn, &source, key, Some((45, "native", "turn")), false)
                .unwrap(),
            None
        );
        assert_eq!(
            telegram_original_epoch_on(&conn, &source, key, Some((46, "native", "turn")), false)
                .unwrap()
                .as_deref(),
            Some("initial")
        );
        conn.execute(
            "UPDATE incoming_updates SET status='undetermined' WHERE update_id=41",
            [],
        )
        .unwrap();
        assert_eq!(
            telegram_original_epoch_on(&conn, &source, key, Some((46, "native", "turn")), false)
                .unwrap(),
            None
        );
        conn.execute(
            "INSERT INTO native_input_receipts VALUES(41,'native','turn','2026-11-28')",
            [],
        )
        .unwrap();
        assert_eq!(telegram_original_epoch(&conn, &source, key).unwrap(), None);
        for parent in [
            (45, "native", "turn"),
            (46, "other", "turn"),
            (46, "native", "other"),
        ] {
            assert_eq!(
                telegram_original_epoch_on(&conn, &source, key, Some(parent), false).unwrap(),
                None
            );
        }
        assert_eq!(
            telegram_original_epoch_on(&conn, &source, key, Some((46, "native", "turn")), false)
                .unwrap()
                .as_deref(),
            Some("initial")
        );
    }
}
