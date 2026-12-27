//! Selected native workers use the existing original and turn journal.
use super::*;
use crate::{
    execution::Harness,
    interaction::MatrixDestination,
    store::{ClaudeContinuation, valid_claude_scope},
};
use serde_json::{Value, json};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Selection {
    pub harness: Harness,
    pub body: MatrixDestination,
    binding: String,
}

/// A due general quota continuation: (original, window, resets_at, native
/// session of the refused attempt).
pub(crate) type DueGeneralQuota = (String, String, i64, Option<String>);

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OriginalObservationTarget {
    pub session: i64,
    pub local: i64,
    pub native: String,
    pub scope: String,
    pub workspace: String,
    pub text: String,
    pub finished_unix: i64,
}

fn unconfirmed_original_target(
    conn: &rusqlite::Connection,
    owner: i64,
    entry: crate::models::SessionKey,
    input: &str,
) -> Result<OriginalObservationTarget> {
    conn.query_row(
        "SELECT s.id,t.id,t.native_thread_id,t.execution_native_scope,s.cwd,
                json_extract(c.doc,'$.text'),unixepoch(t.completed_at)
         FROM conversation_inputs c
         JOIN sessions s ON s.id=c.session_id
         JOIN users u ON u.tg_user_id=c.human_id AND u.allowed=1
         JOIN turns t ON t.id=c.local_turn AND t.session_id=s.id
         JOIN conversation_entry_generations g ON g.session_id=s.id AND g.generation=t.execution_generation
         JOIN general_telegram_originals o ON o.input_id=c.id
         JOIN incoming_updates i ON i.update_id=o.update_id AND json_valid(i.payload_json)
         WHERE c.id=?1 AND c.human_id=?2 AND s.creator_user_id=?2 AND t.from_user_id=?2
           AND s.chat_id=?3 AND s.thread_id=?4 AND s.busy=0
           AND c.phase='claude_unconfirmed' AND c.retired=0
           AND json_extract(c.doc,'$.portable.harness')='claude'
           AND json_extract(c.doc,'$.native_input_accepted') IS NOT 1
           AND json_type(c.doc,'$.voice') IS NULL AND json_type(c.doc,'$.files') IS NULL
           AND t.status='failed' AND t.execution_harness='claude' AND t.native_thread_id IS NOT NULL
           AND t.execution_native_scope IS NOT NULL
           AND json_extract(i.payload_json,'$.message.from.id')=?2
           AND json_extract(i.payload_json,'$.message.chat.id')=?3
           AND json_extract(i.payload_json,'$.message.message_thread_id')=?4
           AND NOT EXISTS(SELECT 1 FROM native_input_receipts r WHERE r.update_id=o.update_id)
           AND NOT EXISTS(SELECT 1 FROM telegram_acceptance_reactions r
             WHERE r.chat_id=?3 AND r.message_id=json_extract(i.payload_json,'$.message.message_id'))
           AND NOT EXISTS(SELECT 1 FROM turns live WHERE live.session_id=s.id AND live.status IN ('running','queued'))
           AND NOT EXISTS(SELECT 1 FROM bot_state WHERE key='claude_console_unreleased:'||t.id)
           AND EXISTS(SELECT 1 FROM turns prior WHERE prior.session_id=s.id AND prior.id<t.id
             AND prior.status='completed' AND prior.execution_harness='claude'
             AND prior.execution_generation=t.execution_generation AND prior.native_thread_id=t.native_thread_id
             AND prior.execution_native_scope=t.execution_native_scope AND prior.execution_body=t.execution_body)
           AND NOT EXISTS(SELECT 1 FROM turns later WHERE later.session_id=s.id AND later.id>t.id
             AND later.execution_generation=t.execution_generation AND later.native_thread_id IS NOT NULL)",
        params![input, owner, entry.chat_id, entry.thread_id],
        |row| {
            Ok(OriginalObservationTarget {
                session: row.get(0)?,
                local: row.get(1)?,
                native: row.get(2)?,
                scope: row.get(3)?,
                workspace: row.get(4)?,
                text: row.get(5)?,
                finished_unix: row.get(6)?,
            })
        },
    )
    .optional()?
    .context("No exact unconfirmed text original in this idle owned Claude general")
}

struct PreviousExecution {
    input_row: i64,
    status: String,
    native_session: Option<String>,
    scope: Option<String>,
    body: Option<String>,
    /// A console loop-guard stop left this session at a confirmed interrupt.
    loop_guard_stop: bool,
}

impl Selection {
    /// The Claude route of an authenticated body for this exact binding.
    pub(super) fn claude(body: &MatrixDestination, binding: &str) -> Result<Self> {
        body.validate()?;
        anyhow::ensure!(
            matches!(body, MatrixDestination::Body { .. }),
            "Invalid selected portable destination"
        );
        Ok(Self {
            harness: Harness::Claude,
            body: body.clone(),
            binding: binding.into(),
        })
    }
}

impl ConversationInput {
    pub(crate) fn targets_claude(&self) -> bool {
        self.private_matrix.is_some()
            || self
                .portable
                .as_ref()
                .is_some_and(|target| target.harness == Harness::Claude)
    }

    pub(super) fn same_selected_route(
        &self,
        signed: Option<&PrivateMatrixSelection>,
        host: bool,
        portable: Option<&Selection>,
    ) -> bool {
        self.private_matrix.as_ref() == signed
            && self.private_matrix_host_access == host
            && self.portable.as_ref() == portable
            || portable.is_some_and(|target| {
                self.private_matrix_host_access
                    && self
                        .private_matrix
                        .as_ref()
                        .is_some_and(|prior| prior.recipient == target.body)
            })
    }

    pub(super) fn portable_reply(&self, conn: &Connection) -> Result<Option<String>> {
        if self.phase != "claude_replied" {
            return Ok(None);
        }
        let (Some(target), Some(local)) = (&self.portable, self.local_turn) else {
            return Ok(None);
        };
        // A steer the worker answered separately keeps its own reply.
        let separate: Option<String> = conn
            .query_row(
                "SELECT json_extract(doc,'$.general_steer_reply') FROM conversation_inputs
                 WHERE id=?1 AND human_id=?2 AND local_turn=?3",
                params![self.id, self.human, local],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if separate.is_some() {
            return Ok(separate);
        }
        Ok(conn
            .query_row(
                "SELECT assistant_text FROM turns WHERE id=?1 AND session_id=?2 AND from_user_id=?3
               AND execution_harness=?4 AND status='completed' AND assistant_text IS NOT NULL",
                params![local, self.session, self.human, target.harness.name()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub(super) fn reply_view(&self, conn: &Connection) -> Result<Option<Value>> {
        if let Some(reply) = self.portable_reply(conn)? {
            let text: String = reply.chars().take(2048).collect();
            let next = (text.len() < reply.len()).then_some(2048);
            return Ok(Some(
                json!({"text":text,"message_id":self.id,"next_offset":next}),
            ));
        }
        Ok(self
            .private_matrix_reply
            .as_ref()
            .map(|reply| json!({"text":reply.text,"message_id":reply.event_id})))
    }
}

/// How a fresh original of the Claude-served general met its running turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PortableSteerBegin {
    /// Entered the running turn as a steer.
    Begun,
    /// Held behind an earlier unresolved steer; released after it.
    Held,
    /// Takes its own turn through the queue.
    Declined,
}

/// Whether a steer of the general in `session` is still unresolved, or an
/// original already waits held behind one.
fn unresolved_steer_on(conn: &Connection, session: i64, except: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversation_inputs WHERE session_id=?1 AND id<>?2
           AND retired=0 AND json_type(doc,'$.portable')='object'
           AND (phase='steering'
             OR (phase='retained' AND json_extract(doc,'$.general_steer_held')=1)))",
        params![session, except],
        |r| r.get(0),
    )?)
}

pub(super) fn current_on(conn: &Connection, input: &ConversationInput) -> Result<bool> {
    let Some(target) = &input.portable else {
        return Ok(false);
    };
    let Ok((session, _)) = crate::store::presentation::entry_on(conn, input.human, input.entry)
    else {
        return Ok(false);
    };
    Ok(session == input.session
        && crate::store::presentation::entry_binding(conn, input.human, input.entry, session)?
            == target.binding)
}

pub(in crate::store) fn admitted_on(
    conn: &Connection,
    input: &ConversationInput,
    writer: &str,
) -> Result<bool> {
    Ok(!input.retired
        && current_on(conn, input)?
        && crate::store::stopping::admission_epoch_on(conn, input.entry)? == input.epoch
        && !crate::store::stopping::fenced_on(conn, input.entry)?
        && !crate::store::maintenance_writer_held_on(conn, input.entry)?
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?1)",
            [writer],
            |row| row.get::<_, bool>(0),
        )?)
}

pub(in crate::store) fn portable_controller_input_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
) -> Result<ConversationInput> {
    let id: String = conn
        .query_row(
            "SELECT c.id FROM conversation_inputs c
             JOIN turns t ON t.id=c.local_turn AND t.session_id=c.session_id AND t.from_user_id=c.human_id
             JOIN conversation_entry_generations g ON g.session_id=t.session_id
             WHERE t.id=?1 AND c.human_id=?2 AND c.instance_id=?3
               AND c.phase='sending' AND c.retired=0 AND t.status='running'
               AND t.completed_at IS NULL AND t.execution_generation=g.generation
               AND t.native_thread_id IS NOT NULL
               AND t.execution_harness=json_extract(c.doc,'$.portable.harness')",
            params![local, human, writer],
            |row| row.get(0),
        )
        .optional()?
        .context("Controller original is unavailable for this attempt")?;
    let input = read_on(conn, &id, human)?;
    anyhow::ensure!(
        input.entry == key && admitted_on(conn, &input, writer)?,
        "Controller original or admission changed"
    );
    Ok(input)
}

/// An original of the Claude-served general that an earlier (or the current)
/// turn of the same entry already delivered to its native session, selected
/// by a later running Claude turn of that general. As on Codex, the general
/// routes or attaches any retained original of its own entry binding and
/// admission generation, not only the one that opened the current turn.
/// The caller's turn must be a running Claude turn of the entry's current
/// generation; the original must be the paired human's own, delivered to the
/// general (never a Tribu, signed Matrix or undelegated foreground source)
/// and still admitted.
pub(in crate::store) fn general_earlier_original_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
    id: &str,
) -> Result<ConversationInput> {
    let caller: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id
           JOIN conversation_entry_generations g ON g.session_id=t.session_id
           WHERE t.id=?1 AND t.from_user_id=?2 AND s.chat_id=?3 AND s.thread_id=?4
             AND s.creator_user_id=?2 AND t.status='running' AND t.completed_at IS NULL
             AND t.execution_harness='claude' AND t.execution_generation=g.generation
             AND t.native_thread_id IS NOT NULL)",
        params![local, human, key.chat_id, key.thread_id],
        |row| row.get(0),
    )?;
    anyhow::ensure!(
        caller,
        "Controller turn is not a running turn of the Claude-served general"
    );
    let input = read_on(conn, id, human)?;
    let delivered: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND session_id=?2 AND from_user_id=?3
           AND execution_harness='claude' AND native_thread_id IS NOT NULL)",
        params![input.local_turn, input.session, human],
        |row| row.get(0),
    )?;
    anyhow::ensure!(
        input.entry == key
            && input
                .portable
                .as_ref()
                .is_some_and(|selection| selection.harness == Harness::Claude)
            && input.paired_actor
            && input.private_matrix.is_none()
            && input.tribu_source.is_none()
            && (input.foreground_dialogue.is_none() || input.foreground_delegation.is_some())
            && !input.text.trim().is_empty()
            && matches!(
                input.phase.as_str(),
                "sending" | "steering" | "accepted" | "claude_replied"
            )
            && delivered
            && admitted_on(conn, &input, writer)?,
        "Original is not a delivered original of this general's current generation"
    );
    crate::store::matrix::unclaimed_on(conn, human, "conversation", &input.id, None)?;
    Ok(input)
}

/// The recent originals of the Claude-served general a running turn may
/// still route (see `general_earlier_original_on`), newest first.
pub(in crate::store) fn general_earlier_originals_on(
    conn: &Connection,
    local: i64,
    key: SessionKey,
    human: i64,
    writer: &str,
    limit: usize,
) -> Result<Vec<ConversationInput>> {
    let mut query = conn.prepare(
        "SELECT c.id FROM conversation_inputs c JOIN sessions s ON s.id=c.session_id
         WHERE c.human_id=?1 AND s.chat_id=?2 AND s.thread_id=?3 AND c.retired=0
           AND c.phase IN ('sending','steering','accepted','claude_replied')
         ORDER BY c.created_at DESC LIMIT 32",
    )?;
    let ids = query
        .query_map(params![human, key.chat_id, key.thread_id], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids
        .iter()
        .filter_map(|id| general_earlier_original_on(conn, local, key, human, writer, id).ok())
        .take(limit)
        .collect())
}

/// An original `c` of a Claude-served general that Claude refused for its usage
/// limit before any work and that Gateway may still take up again once. Only the
/// writer that captured it does, which each reader asks besides.
const QUOTA_CONTINUATION_OPEN: &str = "c.retired=0 AND c.phase='claude_rejected'
    AND json_type(c.doc,'$.portable')='object'
    AND json_extract(c.doc,'$.subscription_limit.window') IN ('five_hour','seven_day')
    AND json_type(c.doc,'$.quota_continuation') IS NULL
    AND NOT EXISTS(SELECT 1 FROM conversation_inputs later
      WHERE later.session_id=c.session_id AND later.rowid>c.rowid
        AND json_type(later.doc,'$.portable')='object')";
/// How long after and before the reset it is looked for, in seconds, and how
/// many times its capacity is read after it.
const QUOTA_PAST: i64 = 86_400;
const QUOTA_AHEAD: i64 = 691_200;
const QUOTA_OBSERVATIONS: i64 = 4;

/// Whether this writer may still take up the original by itself.
pub(in crate::store) fn quota_continuation_open_on(
    conn: &Connection,
    id: &str,
    writer: &str,
    now: i64,
) -> Result<bool> {
    Ok(conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.id=?1 AND c.instance_id=?2
               AND {QUOTA_CONTINUATION_OPEN}
               AND json_extract(c.doc,'$.subscription_limit.resets_at')
                   BETWEEN ?3-{QUOTA_PAST} AND ?3+{QUOTA_AHEAD}
               AND COALESCE(json_extract(c.doc,'$.quota_observations.count'),0) < {QUOTA_OBSERVATIONS})"
        ),
        params![id, writer, now],
        |row| row.get(0),
    )?)
}

pub(super) fn recover_retired_writer(conn: &Connection, writer: &str) -> Result<()> {
    conn.execute(
        "UPDATE turns SET status='failed',completed_at=?2
        WHERE status='running' AND execution_harness<>'codex' AND id IN (
            SELECT local_turn FROM conversation_inputs WHERE instance_id<>?1
             AND phase IN ('queued','sending') AND json_type(doc,'$.portable')='object')",
        params![writer, now_string()],
    )?;
    conn.execute("UPDATE sessions SET busy=0 WHERE id IN (
        SELECT session_id FROM conversation_inputs WHERE instance_id<>?1
          AND local_turn IS NOT NULL AND phase IN ('queued','sending') AND json_type(doc,'$.portable')='object')
        AND NOT EXISTS (SELECT 1 FROM turns WHERE session_id=sessions.id AND status='running')",[writer])?;
    Ok(())
}

fn signed_predecessor(
    conn: &Connection,
    input: &ConversationInput,
    target: &Selection,
    body: &Value,
    after: i64,
) -> Result<Option<Option<ClaudeContinuation>>> {
    let row: Option<(String,String,String,Option<String>)> = conn.query_row(
        "SELECT c.doc,m.doc,m.phase,m.submission FROM conversation_inputs c
         JOIN interaction_matrix_requests m ON m.claude_input=c.id AND m.human_id=c.human_id AND m.entry_session=c.session_id
         WHERE c.session_id=?1 AND c.human_id=?2 AND m.source_channel='/we'
           AND json_extract(c.doc,'$.private_matrix_host_access')=1
           AND json_extract(m.doc,'$.entry_generation')=?3 AND c.rowid>?4
           AND (m.phase NOT IN ('starting','rejected') OR json_extract(m.submission,'$.reason')='claude_resume_session_missing')
         ORDER BY c.rowid DESC LIMIT 1", params![input.session,input.human,target.binding,after],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((original, request, phase, outcome)) = row else {
        return Ok(None);
    };
    let Some(outcome) = outcome.filter(|_| phase == "delivered") else {
        return Ok(Some(None));
    };
    let original: ConversationInput = serde_json::from_str(&original)?;
    let request: Value = serde_json::from_str(&request)?;
    let outcome: Value = serde_json::from_str(&outcome)?;
    if original
        .private_matrix
        .as_ref()
        .is_none_or(|selected| selected.recipient != target.body)
        || original
            .private_matrix_origin
            .as_ref()
            .is_none_or(|origin| {
                request["original"]["event_id"] != origin.message_id
                    || request["original"]["receipt_event_id"] != origin.receipt_event_id
            })
        || original.private_matrix_reply.as_ref().is_none_or(|reply| {
            outcome["delivery"]["message_id"] != reply.event_id
                || outcome["delivery"]["receipt_event_id"] != reply.receipt_event_id
        })
        || request["body"]["manifest_hash"] != body["manifestHash"]
        || request["body"]["local_origin"]["incarnation_id"] != body["incarnationId"]
        || request["body"]["local_origin"]["embodiment_id"] != body["embodimentId"]
    {
        return Ok(Some(None));
    };
    Ok(Some(
        outcome["native_session_id"]
            .as_str()
            .filter(|value| Uuid::parse_str(value).is_ok_and(|u| u.to_string() == *value))
            .zip(
                outcome["native_session_scope"]
                    .as_str()
                    .filter(|scope| valid_claude_scope(scope)),
            )
            .map(|(session_id, scope)| ClaudeContinuation {
                session_id: session_id.into(),
                scope: scope.into(),
                quota_boundary: false,
            }),
    ))
}

impl Store {
    pub(crate) fn general_unconfirmed_original(
        &self,
        owner: i64,
        entry: crate::models::SessionKey,
        input: &str,
    ) -> Result<OriginalObservationTarget> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        unconfirmed_original_target(&conn, owner, entry, input)
    }

    pub(crate) fn reconcile_general_original_unsent(
        &self,
        owner: i64,
        entry: crate::models::SessionKey,
        input: &str,
        expected: &OriginalObservationTarget,
        proof: &Value,
    ) -> Result<Value> {
        use sha2::{Digest, Sha256};

        let digest = format!("{:x}", Sha256::digest(expected.text.as_bytes()));
        anyhow::ensure!(
            proof["state"] == "original_not_observed"
                && proof["action"] == "observe_original"
                && (proof["composer"] == "empty"
                    || (proof["composer"] == "absent_after_reboot"
                        && proof["bootUnix"]
                            .as_i64()
                            .is_some_and(|boot| boot > expected.finished_unix)))
                && proof["inputId"] == input
                && proof["sessionId"] == expected.native
                && proof["originalSha256"] == digest
                && proof["transcriptSha256"]
                    .as_str()
                    .is_some_and(valid_claude_scope)
                && proof["transcriptBytes"]
                    .as_u64()
                    .is_some_and(|size| (1..=16 * 1024 * 1024).contains(&size))
                && proof["nativeRows"].as_u64().is_some_and(|count| count > 0),
            "The console did not prove that this original was absent from an idle session"
        );
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            unconfirmed_original_target(&tx, owner, entry, input)? == *expected,
            "Original or native boundary changed during inspection"
        );
        let receipt = json!({
            "input": input, "local_turn": expected.local, "native_session": expected.native,
            "state": "known_unsent", "replayed": false, "observed_at": now_string(),
            "original_sha256": digest, "transcript_sha256": proof["transcriptSha256"],
            "transcript_bytes": proof["transcriptBytes"], "native_rows": proof["nativeRows"],
            "composer": proof["composer"], "boot_unix": proof["bootUnix"]
        });
        anyhow::ensure!(
            tx.execute(
                "UPDATE conversation_inputs SET phase='claude_rejected',
                    doc=json_set(doc,'$.native_submission_proven_unsent',json('true'),
                                     '$.native_unsent_reconciliation',json(?2))
                 WHERE id=?1 AND phase='claude_unconfirmed'
                   AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?3)",
                params![input, receipt.to_string(), self.instance_id],
            )? == 1,
            "Original settlement writer changed"
        );
        crate::store::turn_failure_guard::retain_failure_reason_on(
            &tx,
            expected.local,
            &json!({"reason": "native_original_proven_unsent"}),
        )?;
        tx.commit()?;
        Ok(receipt)
    }

    /// Capture one original for the selected Claude route. Files and a visual
    /// selection follow the attachments contract of routed Claude topics. A
    /// voice original arrives already transcribed (a Telegram clip committed
    /// by its own journal), so it never prepares recognition again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn capture_portable_turn(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        body: &MatrixDestination,
        visual: Option<crate::visual::VisualSelection>,
        files: Vec<crate::files::FileReference>,
        voice: Option<ConversationVoice>,
    ) -> Result<(ConversationInput, bool)> {
        self.capture_portable_turn_with_context(
            human, entry, binding, id, text, body, visual, files, voice, None, None,
        )
    }

    /// A portable original with the device-reported context (a context-only
    /// reply reference or playback progress) the app captured with it. The
    /// context is retained on the original and rendered for the worker at
    /// turn start; it never selects a destination by itself.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn capture_portable_turn_with_context(
        &self,
        human: i64,
        entry: SessionKey,
        binding: &str,
        id: &str,
        text: &str,
        body: &MatrixDestination,
        visual: Option<crate::visual::VisualSelection>,
        files: Vec<crate::files::FileReference>,
        voice: Option<ConversationVoice>,
        reply: Option<super::ConversationReply>,
        playback: Option<ConversationPlayback>,
    ) -> Result<(ConversationInput, bool)> {
        body.validate()?;
        if let Some(reply) = &reply {
            anyhow::ensure!(
                !reply.routes_by_gateway(),
                "A routing selection is not context of a portable original"
            );
            reply.validate_context()?;
        }
        if let Some(playback) = &playback {
            playback.validate()?;
        }
        anyhow::ensure!(
            matches!(body, MatrixDestination::Body { .. }) && text.len() <= 16384,
            "Invalid selected portable destination"
        );
        if let Some(voice) = &voice {
            voice.validate()?;
            // A committed Telegram clip may also carry its own retained
            // original bytes, the exact audio its transcript proof names.
            anyhow::ensure!(
                voice
                    .transcription
                    .as_ref()
                    .is_some_and(|proof| files.is_empty()
                        || (proof.telegram_file_id.is_some()
                            && crate::voice::original_clip_matches(&files, &voice.audio_sha256)))
                    && !text.trim().is_empty()
                    && visual.is_none(),
                "A portable voice original carries only its committed transcript and clip"
            );
        }
        self.capture_original_mode(
            human,
            entry,
            binding,
            id,
            text,
            voice,
            true,
            reply,
            visual,
            playback,
            None,
            files,
            None,
            None,
            Some(SelectedRoute::Portable(Selection::claude(body, binding)?)),
        )
    }

    /// The newest original of a Claude-served general that Claude refused for
    /// a subscription window before any work, whose reset has passed within
    /// the last day, that was not continued yet and that no later original
    /// followed: (id, window, resets_at, native session of the refused try).
    pub(crate) fn due_general_claude_quota(
        &self,
        entry: SessionKey,
        human: i64,
        now: i64,
    ) -> Result<Option<DueGeneralQuota>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                &format!(
                "SELECT c.id,json_extract(c.doc,'$.subscription_limit.window'),
                        json_extract(c.doc,'$.subscription_limit.resets_at'),t.native_thread_id
                 FROM conversation_inputs c JOIN sessions s ON s.id=c.session_id
                 LEFT JOIN turns t ON t.id=c.local_turn
                 WHERE s.chat_id=?1 AND s.thread_id=?2 AND c.human_id=?3 AND c.instance_id=?5
                   AND {QUOTA_CONTINUATION_OPEN}
                   AND json_extract(c.doc,'$.subscription_limit.resets_at') BETWEEN ?4-{QUOTA_PAST} AND ?4
                   AND COALESCE(json_extract(c.doc,'$.quota_observations.count'),0) < {QUOTA_OBSERVATIONS}
                   AND COALESCE(json_extract(c.doc,'$.quota_observations.last'),0) <= ?4-300
                 ORDER BY c.rowid DESC LIMIT 1"
                ),
                params![entry.chat_id, entry.thread_id, human, now, self.instance_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?)
    }

    /// The newest original of a Claude-served general refused before any
    /// work whose reset is still ahead (within eight days), for a pool
    /// failover probe: the broker's claude-pool-decision/v1 may move the
    /// session to another slot before the reset. Probed at most every five
    /// minutes until the reset; the same single continuation as after it.
    pub(crate) fn due_general_claude_quota_failover(
        &self,
        entry: SessionKey,
        human: i64,
        now: i64,
    ) -> Result<Option<DueGeneralQuota>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn
            .query_row(
                &format!(
                "SELECT c.id,json_extract(c.doc,'$.subscription_limit.window'),
                        json_extract(c.doc,'$.subscription_limit.resets_at'),t.native_thread_id
                 FROM conversation_inputs c JOIN sessions s ON s.id=c.session_id
                 JOIN turns t ON t.id=c.local_turn AND t.native_thread_id IS NOT NULL
                 WHERE s.chat_id=?1 AND s.thread_id=?2 AND c.human_id=?3 AND c.instance_id=?5
                   AND {QUOTA_CONTINUATION_OPEN}
                   AND json_extract(c.doc,'$.subscription_limit.resets_at') BETWEEN ?4+1 AND ?4+{QUOTA_AHEAD}
                   AND COALESCE(json_extract(c.doc,'$.quota_failover_probe'),0) <= ?4-300
                 ORDER BY c.rowid DESC LIMIT 1"
                ),
                params![entry.chat_id, entry.thread_id, human, now, self.instance_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?)
    }

    /// Count one failover probe of a due general original (five minutes apart).
    pub(crate) fn note_general_failover_probe(&self, id: &str, now: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.quota_failover_probe',?2)
             WHERE id=?1 AND phase='claude_rejected'
               AND COALESCE(json_extract(doc,'$.quota_failover_probe'),0) <= ?2-300",
            params![id, now],
        )? == 1)
    }

    /// Count one model-free capacity observation for a due general original:
    /// at most four, five minutes apart, as for other Claude topics.
    pub(crate) fn note_general_quota_observation(&self, id: &str, now: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.quota_observations',
                json_object('count',COALESCE(json_extract(doc,'$.quota_observations.count'),0)+1,'last',?2))
             WHERE id=?1 AND phase='claude_rejected'
               AND COALESCE(json_extract(doc,'$.quota_observations.count'),0) < 4
               AND COALESCE(json_extract(doc,'$.quota_observations.last'),0) <= ?2-300",
            params![id, now],
        )? == 1)
    }

    /// Readmit a refused-before-work general original once after its quota
    /// window reset. The refused attempt did no work, so the same original
    /// goes back to retained; its failed turn stays in the journal and is
    /// recorded in `quota_continuation`. A second refusal is not continued.
    pub(crate) fn requeue_general_claude_quota(
        &self,
        id: &str,
        human: i64,
        resets_at: i64,
        now: i64,
    ) -> Result<Option<ConversationInput>> {
        self.requeue_general_claude(id, human, resets_at, now, false)
    }

    /// The same single continuation before the reset, because the pool
    /// broker's decision verified capacity on another slot; the worker moves
    /// the session there when it resumes it.
    pub(crate) fn requeue_general_claude_failover(
        &self,
        id: &str,
        human: i64,
        resets_at: i64,
        now: i64,
    ) -> Result<Option<ConversationInput>> {
        self.requeue_general_claude(id, human, resets_at, now, true)
    }

    fn requeue_general_claude(
        &self,
        id: &str,
        human: i64,
        resets_at: i64,
        now: i64,
        failover: bool,
    ) -> Result<Option<ConversationInput>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE conversation_inputs SET phase='retained',local_turn=NULL,
                doc=json_remove(json_set(doc,'$.quota_continuation',
                    json_object('refused_turn',local_turn,'resets_at',?4,'at',?5,
                        'failover',json(CASE WHEN ?6 THEN 'true' ELSE 'false' END))),
                    '$.queue_start_claimed','$.general_steer_held')
             WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND retired=0
               AND phase='claude_rejected'
               AND json_extract(doc,'$.subscription_limit.resets_at')=?4
               AND json_type(doc,'$.quota_continuation') IS NULL",
            params![id, human, self.instance_id, resets_at, now, failover],
        )?;
        if changed != 1 {
            return Ok(None);
        }
        let input = read_on(&tx, id, human)?;
        tx.commit()?;
        Ok(Some(input))
    }

    pub(crate) fn queue_portable_turn(&self, input: &ConversationInput) -> Result<bool> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_on(&tx, &input.id, input.human)?;
        let pending: i64 = tx.query_row(
            "SELECT count(*) FROM conversation_inputs WHERE session_id=?1 AND phase='queued'
               AND instance_id=?2 AND json_type(doc,'$.portable')='object'",
            params![input.session, self.instance_id],
            |row| row.get(0),
        )?;
        let ready = current.phase == "retained"
            && admitted_on(&tx, &current, &self.instance_id)?
            && pending < 4;
        let phase = if ready { "queued" } else { "retained_unsent" };
        // Admitted or declined, the original no longer waits behind a steer:
        // a stale hold would otherwise hold every later original of the
        // session once this one is retained again (a quota continuation).
        let changed = tx.execute(
            "UPDATE conversation_inputs SET phase=?1,doc=json_remove(doc,'$.general_steer_held')
            WHERE id=?2 AND instance_id=?3 AND phase='retained'",
            params![phase, input.id, self.instance_id],
        )?;
        tx.commit()?;
        Ok(ready && changed == 1)
    }

    /// Enter a fresh portable original of the Claude-served general into its
    /// running turn `local`. Declined when an earlier original is still
    /// waiting for its own turn, so ingress order is kept. Held when an
    /// earlier steer is unresolved (or an original is already held behind
    /// it): the worker may still refuse that steer and requeue it, so this
    /// original waits and is released after it, never ahead of it.
    pub(crate) fn portable_steer_begin(
        &self,
        input: &ConversationInput,
        local: i64,
    ) -> Result<PortableSteerBegin> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_on(&tx, &input.id, input.human)?;
        if current.phase != "retained"
            || current.local_turn.is_some()
            || current.portable.is_none()
            || !admitted_on(&tx, &current, &self.instance_id)?
        {
            return Ok(PortableSteerBegin::Declined);
        }
        if unresolved_steer_on(&tx, current.session, &current.id)? {
            tx.execute(
                "UPDATE conversation_inputs SET doc=json_set(doc,'$.general_steer_held',json('true'))
                 WHERE id=?1 AND phase='retained' AND instance_id=?2",
                params![current.id, self.instance_id],
            )?;
            tx.commit()?;
            return Ok(PortableSteerBegin::Held);
        }
        let waiting: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_inputs WHERE session_id=?1 AND id<>?2
               AND phase IN ('retained','queued') AND retired=0
               AND json_type(doc,'$.portable')='object')",
            params![current.session, current.id],
            |r| r.get(0),
        )?;
        if waiting
            || !crate::store::general_deliveries::general_turn_running_on(
                &tx,
                current.session,
                current.human,
                local,
            )?
        {
            return Ok(PortableSteerBegin::Declined);
        }
        tx.execute(
            "UPDATE conversation_inputs SET phase='steering',local_turn=?1,
               doc=json_set(doc,'$.general_steer',json('true'))
             WHERE id=?2 AND phase='retained' AND instance_id=?3",
            params![local, current.id, self.instance_id],
        )?;
        tx.commit()?;
        Ok(PortableSteerBegin::Begun)
    }

    /// Once no steer of the general is unresolved, take the originals held
    /// behind it (and a steer the worker proved unsent) back for admission,
    /// in ingress order. Nothing is taken while another steer is unresolved;
    /// that steer's own resolution releases them.
    pub(crate) fn portable_steer_release(
        &self,
        input: &ConversationInput,
    ) -> Result<Vec<ConversationInput>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let steering: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_inputs WHERE session_id=?1
               AND phase='steering' AND retired=0 AND json_type(doc,'$.portable')='object')",
            [input.session],
            |r| r.get(0),
        )?;
        if steering {
            return Ok(Vec::new());
        }
        let ids: Vec<(String, i64)> = {
            let mut statement = tx.prepare(
                "SELECT id,human_id FROM conversation_inputs WHERE session_id=?1 AND instance_id=?2
                   AND phase='retained' AND local_turn IS NULL
                   AND json_extract(doc,'$.general_steer_held')=1 ORDER BY rowid",
            )?;
            statement
                .query_map(params![input.session, self.instance_id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut released = Vec::with_capacity(ids.len());
        for (id, human) in ids {
            tx.execute(
                "UPDATE conversation_inputs SET doc=json_remove(doc,'$.general_steer_held') WHERE id=?1",
                [&id],
            )?;
            released.push(read_on(&tx, &id, human)?);
        }
        tx.commit()?;
        Ok(released)
    }

    /// Admission of a general steer at the moment the worker would take it.
    pub(crate) fn portable_steer_validate(&self, human: i64, id: &str, local: i64) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let current = read_on(&conn, id, human)?;
        anyhow::ensure!(
            current.phase == "steering"
                && current.local_turn == Some(local)
                && admitted_on(&conn, &current, &self.instance_id)?
                && crate::store::general_deliveries::general_turn_running_on(
                    &conn,
                    current.session,
                    human,
                    local,
                )?,
            "General steering admission changed"
        );
        Ok(())
    }

    /// The worker proved the steer never reached the native session: the
    /// original is retained again for its own turn.
    pub(crate) fn portable_steer_known_unsent(
        &self,
        input: &ConversationInput,
        local: i64,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        // Released with the originals held behind it, in ingress order.
        Ok(conn.execute(
            "UPDATE conversation_inputs SET phase='retained',local_turn=NULL,
               doc=json_set(json_remove(doc,'$.general_steer'),'$.general_steer_held',json('true'))
             WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND phase='steering' AND local_turn=?4",
            params![input.id, input.human, self.instance_id, local],
        )? == 1)
    }

    /// The steer may have reached the native session; it is never resent.
    pub(crate) fn portable_steer_unconfirmed(
        &self,
        input: &ConversationInput,
        local: i64,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE conversation_inputs SET phase='claude_unconfirmed'
             WHERE id=?1 AND human_id=?2 AND phase='steering' AND local_turn=?3",
            params![input.id, input.human, local],
        )?;
        Ok(())
    }

    /// A typed stop order that interrupted the general's running turn is
    /// consumed as a control: it never takes a turn of its own.
    pub(crate) fn portable_input_interruption(&self, input: &ConversationInput) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE conversation_inputs SET phase='interruption'
             WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND phase='retained'",
            params![input.id, input.human, self.instance_id],
        )?;
        Ok(())
    }

    /// The worker's native receipt for the original of a running general
    /// turn. Observation only: the reply and its echo settle with the turn.
    pub(crate) fn record_portable_input_acceptance(
        &self,
        input: &ConversationInput,
        local: i64,
        native: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute(
            "UPDATE conversation_inputs SET doc=json_set(doc,'$.native_input_accepted',json('true'))
             WHERE id=?1 AND human_id=?2 AND instance_id=?3 AND phase='sending' AND local_turn=?4
               AND coalesce(json_extract(doc,'$.native_input_accepted'),0)=0
               AND EXISTS(SELECT 1 FROM turns WHERE id=?4 AND status='running' AND native_thread_id=?5)",
            params![input.id, input.human, self.instance_id, local, native],
        )? == 1)
    }

    pub(crate) fn begin_portable_turn(
        &self,
        input: &ConversationInput,
        request: &TurnRequest,
    ) -> Result<i64> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_on(&tx, &input.id, input.human)?;
        let target = current
            .portable
            .as_ref()
            .context("Portable target missing")?;
        anyhow::ensure!(
            current.phase == "queued"
                && current.local_turn.is_none()
                && request.session_key == current.entry
                && request.from_user_id == current.human
                && request.prompt == current.portable_prompt()
                && admitted_on(&tx, &current, &self.instance_id)?,
            "Portable original cannot begin"
        );
        let local = crate::store::record_turn_started_on(&tx, current.session, request, None)?;
        tx.execute(
            "UPDATE turns SET execution_harness=?1 WHERE id=?2",
            params![target.harness.name(), local],
        )?;
        anyhow::ensure!(tx.execute("UPDATE conversation_inputs SET local_turn=?1
            WHERE id=?2 AND phase='queued' AND instance_id=?3 AND json_extract(doc,'$.queue_start_claimed')=1",
            params![local,input.id,self.instance_id])?==1, "Portable original was not claimed by this worker");
        tx.execute("UPDATE sessions SET busy=1 WHERE id=?1", [current.session])?;
        tx.commit()?;
        Ok(local)
    }

    pub(crate) fn prior_portable_session(
        &self,
        input: &ConversationInput,
        local: i64,
        body: &Value,
    ) -> Result<Option<ClaudeContinuation>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let target = input.portable.as_ref().context("Portable target missing")?;
        let cutoff = crate::store::claude_renewal_cutoff_on(&conn, local)?;
        let prior: Option<PreviousExecution>=conn.query_row(
            "SELECT p.rowid,t.status,t.native_thread_id,t.execution_native_scope,t.execution_body,
               EXISTS(SELECT 1 FROM bot_state guard WHERE guard.key='claude_loop_guard_stop:'||t.id
                 AND guard.value=json_quote(t.native_thread_id)) FROM turns t
             JOIN conversation_inputs p ON p.local_turn=t.id
             JOIN turns current ON current.id=?1 AND current.session_id=t.session_id
             WHERE t.id<current.id AND t.id>?4 AND t.from_user_id=?2 AND t.execution_harness=?3
               AND t.execution_generation=current.execution_generation AND t.native_thread_id IS NOT NULL
               AND NOT (p.phase='claude_rejected' AND json_type(p.doc,'$.subscription_limit') IS 'object')
               AND NOT (t.status='failed' AND p.phase='claude_rejected'
                        AND json_extract(p.doc,'$.native_submission_proven_unsent') IS 1)
             ORDER BY t.id DESC LIMIT 1",params![local,input.human,target.harness.name(),cutoff],
            |r| Ok(PreviousExecution{input_row:r.get(0)?,status:r.get(1)?,native_session:r.get(2)?,
                scope:r.get(3)?,body:r.get(4)?,loop_guard_stop:r.get(5)?})).optional()?;
        // A quota continuation resumes the exact native session its refused
        // attempt exposed, at the quota boundary, like other Claude topics.
        let refused: Option<(String, String, String)> = conn
            .query_row(
                "SELECT t.native_thread_id,t.execution_native_scope,t.execution_body
                 FROM conversation_inputs c
                 JOIN turns t ON t.id=json_extract(c.doc,'$.quota_continuation.refused_turn')
                 WHERE c.id=?1 AND t.session_id=c.session_id AND t.execution_harness=?2
                   AND t.native_thread_id IS NOT NULL AND t.execution_native_scope IS NOT NULL
                   AND t.execution_body IS NOT NULL",
                params![input.id, target.harness.name()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((session_id, scope, identity)) = refused {
            return Ok((valid_claude_scope(&scope)
                && serde_json::from_str::<Value>(&identity)? == *body)
                .then_some(ClaudeContinuation {
                    session_id,
                    scope,
                    quota_boundary: true,
                }));
        }
        let after = prior.as_ref().map_or(0, |prior| prior.input_row);
        // A Claude-served general also carries attributed deliveries in the
        // same native session. Resume the newest of either, never fork it.
        let prior_turn: Option<i64> = conn.query_row(
            "SELECT max(t.id) FROM turns t JOIN conversation_inputs p ON p.local_turn=t.id
                 WHERE t.session_id=?1 AND t.id<?2 AND t.execution_harness=?3
                   AND t.native_thread_id IS NOT NULL
                   AND NOT (t.status='failed' AND p.phase='claude_rejected'
                            AND json_extract(p.doc,'$.native_submission_proven_unsent') IS 1)",
            params![input.session, local, target.harness.name()],
            |r| r.get(0),
        )?;
        if crate::store::general_deliveries::newer_delivery_turn_on(
            &conn,
            input.session,
            prior_turn.unwrap_or(0),
            local,
        )? {
            return crate::store::general_deliveries::general_continuation_on(
                &conn,
                input.session,
                local,
                input.human,
                body,
            );
        }
        if cutoff == 0
            && let Some(signed) = signed_predecessor(&conn, input, target, body, after)?
        {
            return Ok(signed);
        }
        if let Some(PreviousExecution {
            status,
            native_session: Some(session_id),
            scope: Some(scope),
            body: Some(identity),
            loop_guard_stop,
            ..
        }) = prior
        {
            return Ok(((status == "completed" || loop_guard_stop)
                && valid_claude_scope(&scope)
                && serde_json::from_str::<Value>(&identity)? == *body)
                .then_some(ClaudeContinuation {
                    session_id,
                    scope,
                    quota_boundary: false,
                }));
        }
        Ok(None)
    }

    pub(crate) fn expose_portable_turn(
        &self,
        input: &ConversationInput,
        local: i64,
        body: &Value,
        prepared: &Value,
        activation: Option<(&crate::store::model_activation::ModelLaunch, bool)>,
    ) -> Result<bool> {
        let session = prepared["native_session_id"]
            .as_str()
            .filter(|id| Uuid::parse_str(id).is_ok_and(|x| x.to_string() == *id))
            .context("Native session required")?;
        let scope = prepared["native_session_scope"]
            .as_str()
            .filter(|x| valid_claude_scope(x))
            .context("Native session scope required")?;
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_on(&tx, &input.id, input.human)?;
        if current.phase != "queued"
            || current.local_turn != Some(local)
            || !admitted_on(&tx, &current, &self.instance_id)?
        {
            return Ok(false);
        }
        if crate::store::topic_native_predecessor_on(&tx, local)?
            .is_some_and(|previous| previous != session)
        {
            return Ok(false);
        }
        let changed=tx.execute("UPDATE turns SET native_thread_id=?1,execution_native_scope=?2,execution_body=?3
            WHERE id=?4 AND status='running' AND native_thread_id IS NULL
             AND execution_generation=(SELECT generation FROM conversation_entry_generations WHERE session_id=turns.session_id)",
            params![session,scope,body.to_string(),local])?;
        if changed != 1 {
            return Ok(false);
        }
        if let Some((expected, charge)) = activation
            && !super::super::model_activation::reserve_on(
                &tx,
                current.session,
                local,
                expected,
                charge,
            )?
        {
            return Ok(false);
        }
        tx.execute(
            "UPDATE conversation_inputs SET phase='sending' WHERE id=?1",
            [&input.id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn finish_portable_turn(
        &self,
        input: &ConversationInput,
        local: i64,
        outcome: &Value,
    ) -> Result<Vec<crate::interaction::Delivery>> {
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_on(&tx, &input.id, input.human)?;
        anyhow::ensure!(
            current.local_turn == Some(local) && current.portable.is_some(),
            "Portable result belongs to another attempt"
        );
        let reply = outcome["text"]
            .as_str()
            .filter(|_| outcome["phase"] == "completed");
        let target = current
            .portable
            .as_ref()
            .context("Portable target missing")?;
        let limit = crate::interaction::SubscriptionLimit::from_worker(outcome)
            .filter(|_| current.phase == "sending");
        let refused =
            limit.is_some() && crate::interaction::SubscriptionLimit::refused_before_work(outcome);
        let resume_unavailable = outcome["phase"] == "not_submitted"
            && outcome["reason"] == "claude_resume_session_missing";
        let proven_unsent = target.harness == Harness::Claude
            && current.phase == "sending"
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversation_inputs p WHERE p.id=?1
                    AND json_extract(p.doc,'$.native_input_accepted') IS NOT 1
                    AND NOT EXISTS(SELECT 1 FROM native_input_receipts r
                      JOIN general_telegram_originals o ON o.update_id=r.update_id WHERE o.input_id=p.id))",
                [&input.id],
                |row| row.get::<_, bool>(0),
            )?
            && crate::store::retain_unsubmitted_general_turn_on(&tx, local, outcome)?;
        let (status, phase) = match (current.phase.as_str(), reply) {
            ("sending", Some(_)) => ("completed", "claude_replied"),
            ("sending", None) if refused || proven_unsent => ("failed", "claude_rejected"),
            ("sending", None) => ("failed", "claude_unconfirmed"),
            ("queued", None) => ("failed", "claude_rejected"),
            _ => bail!("Portable turn is already settled or unexposed"),
        };
        if current.phase == "sending" && (refused || outcome["phase"] == "not_submitted") {
            super::super::model_activation::refund_on(&tx, local)?;
        }
        let visible = reply.map(crate::interaction::visible_answer);
        if current.phase == "sending" {
            super::super::retain_claude_session_usage_on(&tx, local, outcome)?;
        }
        anyhow::ensure!(tx.execute("UPDATE turns SET status=?1,assistant_text=?2,completed_at=?3
            WHERE id=?4 AND status='running' AND EXISTS(SELECT 1 FROM app_instance_lock WHERE key='main' AND instance_id=?5)",
            params![status,visible,now_string(),local,self.instance_id])?==1,"Portable result owner changed");
        if reply.is_none() {
            crate::store::turn_failure_guard::retain_failure_reason_on(&tx, local, outcome)?;
            if current.phase == "sending" {
                crate::store::retain_claude_loop_guard_stop_on(&tx, local, outcome)?;
            }
        }
        if resume_unavailable && current.phase == "queued" {
            tx.execute(
                "UPDATE turns SET execution_native_scope='resume_unavailable' WHERE id=?1",
                [local],
            )?;
        }
        tx.execute(
            "UPDATE conversation_inputs SET phase=?1 WHERE id=?2",
            params![phase, input.id],
        )?;
        if proven_unsent {
            tx.execute(
                "UPDATE conversation_inputs SET doc=json_set(doc,'$.native_submission_proven_unsent',json('true'))
                 WHERE id=?1",
                [&input.id],
            )?;
        }
        // The worker confirmed a native interruption of this exact session
        // (a stop order or /interrupt): the evidence a stop confirmation reads.
        if current.phase == "sending" && outcome["phase"] == "interrupted" {
            tx.execute(
                "UPDATE conversation_inputs SET doc=json_set(doc,'$.native_interrupt_confirmed',json('true'))
                 WHERE id=?1 AND EXISTS(SELECT 1 FROM turns WHERE id=?2 AND native_thread_id IS NOT NULL
                   AND native_thread_id=?3)",
                params![input.id, local, outcome["sessionId"].as_str()],
            )?;
        }
        if let Some(failure) = outcome.get(crate::interaction::delivery_failure::OUTCOME_KEY) {
            let exposure = if current.phase == "sending" {
                crate::interaction::TransportPhase::Submitting
            } else {
                crate::interaction::TransportPhase::Queued
            };
            let record = crate::interaction::delivery_failure::record(
                if current.phase == "sending" {
                    "native_turn"
                } else {
                    "preparation"
                },
                failure["cause"].as_str(),
                failure["detail"].as_str().unwrap_or_default(),
                // This settles the input: its one record, from the phase it had.
                &crate::interaction::delivery_failure::Exposure {
                    phase: exposure,
                    accepted: false,
                    never_exposed: false,
                    settled: None,
                },
                Some(local),
            );
            tx.execute(
                "UPDATE conversation_inputs SET doc=json_set(doc,'$.gateway_failure',json(?2)) WHERE id=?1",
                params![input.id, record.to_string()],
            )?;
        }
        let steered = crate::store::general_deliveries::settle_general_steers_on(
            &tx,
            current.session,
            current.human,
            local,
            outcome,
            phase == "claude_replied",
        )?;
        if phase == "claude_replied"
            && !crate::client_surface::ClientSurface::is_deploy_canary(current.client)
        {
            let author = if current.voice.is_some() {
                "Your voice transcript"
            } else {
                "You · app"
            };
            crate::store::topic_publications::portable_general_exchange_on(
                &tx,
                current.human,
                current.entry,
                current.session,
                local,
                &current.id,
                author,
                &current.text,
                &steered,
            )?;
        }
        if let Some(limit) = limit {
            tx.execute("UPDATE conversation_inputs SET doc=json_set(doc,'$.subscription_limit',json(?2)) WHERE id=?1",
                params![input.id, serde_json::to_string(&limit)?])?;
        }
        tx.execute("UPDATE sessions SET busy=0 WHERE id=?1", [current.session])?;
        let mut deliveries = Vec::new();
        if let Some(text) = reply
            && crate::interaction::worker_result(text).1.is_some()
            && admitted_on(&tx, &current, &self.instance_id)?
        {
            let native: Option<String> = tx.query_row(
                "SELECT native_thread_id FROM turns WHERE id=?1",
                [local],
                |row| row.get(0),
            )?;
            if let Some(native) = native {
                deliveries = crate::store::routing::later_dependency_result_on(
                    &tx,
                    &self.instance_id,
                    current.human,
                    local,
                    &native,
                    &format!("gateway:{}:{}", target.harness.name(), current.id),
                    "final",
                    text,
                    false,
                )?;
            }
        }
        tx.commit()?;
        Ok(deliveries)
    }

    pub(crate) fn portable_turn_running(&self, key: SessionKey, human: i64) -> Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns t JOIN sessions s ON s.id=t.session_id
             WHERE s.chat_id=?1 AND s.thread_id=?2 AND s.creator_user_id=?3
               AND t.from_user_id=?3 AND t.execution_harness<>'codex' AND t.status='running'
               AND (EXISTS(SELECT 1 FROM conversation_inputs c WHERE c.local_turn=t.id AND c.session_id=s.id
                         AND c.instance_id=?4 AND json_type(c.doc,'$.portable')='object')
                 OR EXISTS(SELECT 1 FROM general_deliveries d WHERE d.local_turn=t.id AND d.session_id=s.id
                         AND d.instance_id=?4)
                 OR EXISTS(SELECT 1 FROM interaction_instructions i WHERE i.session_id=s.id
                         AND i.instance_id=?4 AND json_extract(i.doc,'$.local_turn')=t.id
                         AND json_extract(i.doc,'$.target_execution.harness')=t.execution_harness)))",
            params![key.chat_id, key.thread_id, human, self.instance_id],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn conversation_claude_reply(
        &self,
        input: &ConversationInput,
    ) -> Result<Option<Value>> {
        input.reply_view(&self.conn.lock().expect("store mutex poisoned"))
    }
}
